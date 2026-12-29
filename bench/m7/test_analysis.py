"""Recovery and density accounting must fail closed on inconsistent evidence."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m7.analyze import compare, transport


class TransportTests(unittest.TestCase):
    def test_separate_legacy_bridges_and_reused_stream(self):
        events = [{"event": kind} for kind in ("probe", "command", "probe", "command")]
        self.assertEqual(transport(events, False)["streams"], 4)
        persistent = [dict(e, session=1) for e in events]
        self.assertEqual(transport(persistent, True)["streams"], 1)
        with self.assertRaises(ValueError):
            transport(persistent, False)
        with self.assertRaises(ValueError):
            transport(events, True)

    def test_retry_requires_new_generation_and_probe(self):
        probe = dict(event="probe", session=1)
        retry = dict(event="retry", source="probe")
        command = dict(event="command", session=2)
        log = [probe, retry, retry, dict(probe, session=2), command]
        counts = transport(log, True)
        self.assertEqual((counts["reconnects"], counts["probe_retries"]), (1, 2))
        for broken in ([probe, retry, command], [probe, command], [probe, retry, probe, command],
                       [probe, dict(retry, source="connect"), command],
                       log+[dict(event="quarantine")], log+[retry]):
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                transport(broken, True)

    def test_no_partial_credit_or_unmatched_comparisons(self):
        trial = dict(p99_ms=60, mean_mib=900, builds=512)
        row = compare(8, {"m7": trial}, 61)
        self.assertTrue(row["m7_density_pass"])
        self.assertFalse(row["native_complete"] or row["m6_density_pass"])
        self.assertNotIn("latency_ok", row)
        self.assertNotIn("m6_saved_pct", row)
        with self.assertRaises(ValueError):
            compare(8, {"m7": trial, "native": dict(trial, builds=511)}, 61)

    def test_absolute_and_relative_gates_are_independent(self):
        trial = dict(p99_ms=66, mean_mib=900, builds=512)
        group = dict(m7=trial, m6=dict(trial, mean_mib=890),
                     native=dict(trial, mean_mib=1000, p99_ms=60))
        row = compare(8, group, 62.2611)
        self.assertTrue(row["latency_ok"] and row["native_density_pass"])
        self.assertFalse(row["m7_density_pass"] or row["memory_at_or_below_m6"])
        self.assertEqual(row["native_saved_pct"], 10)
        trial["p99_ms"] += .001
        self.assertFalse(compare(8, group, 62.2611)["latency_ok"])
