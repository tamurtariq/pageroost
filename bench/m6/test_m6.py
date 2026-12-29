"""Offline validation of the M6 gates and early release evidence."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m3.analyze import actions
from m6.analyze import baseline, compare, report_attempt


class PulseTests(unittest.TestCase):
    def setUp(self):
        self.old = {(8,"B"): dict(mean_mib=1000, p99_ms=50),
                    (8,"F"): dict(mean_mib=900, p99_ms=200)}
        self.native = dict(mean_mib=1000, p99_ms=60)
        self.pulse = dict(mean_mib=900, p99_ms=66, builds=128)

    def test_fresh_limit_is_separate_from_density(self):
        r = compare(8, self.native, self.pulse, self.old)
        self.assertTrue(r["memory_ok"] and r["latency_ok"])
        self.assertFalse(r["pulse_pass"])
        self.assertFalse(r["m5_pass"])
        self.pulse["p99_ms"] += .001
        self.assertFalse(compare(8,self.native,self.pulse,self.old)["latency_ok"])

    def test_savings_must_hold_in_bytes_and_percent(self):
        for charge, reference in [(901,1100), (890,950)]:
            r = compare(8, dict(self.native,mean_mib=reference),
                        dict(self.pulse,mean_mib=charge), self.old)
            self.assertFalse(r["memory_ok"])

    def test_frozen_reference(self):
        old = baseline()
        self.assertEqual(old[8,"B"]["p99_ms"], 56.601)
        self.assertEqual(old[8,"F"]["mean_mib"], 6966.2054)

    def test_native_replacement_keeps_failure_visible(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            old = root/"n8-s5-B"
            repeat = root/"repeat"
            self.assertIsNone(report_attempt(root, repeat, 8, 5))
            old.mkdir()
            (old/"failure.json").write_text('{"error":"connection closed"}')
            self.assertEqual(report_attempt(root, repeat, 8, 5)["error"], "connection closed")
            (old/"complete").touch()
            with self.assertRaises(ValueError):
                report_attempt(root, repeat, 8, 5)

    def test_pulse_must_settle_before_early_zero(self):
        records = [
            dict(event="probe", activity=dict(oom=0,tool_oom=0,refaults=0)),
            dict(event="inflate", ns=0, amount=896),
            dict(event="tick", ns=1000000000, target=896, actual=880,
                 decision='Restore("settled")'),
            dict(event="zero", reason="settled", elapsed_ns=100000000, actual=16)]
        log = [dict(e,boot="id") for e in records]
        result = actions(log,"id","P","mixed")
        self.assertEqual((result["settled"],result["aborts"]), (1,0))
        for bad in (log[:2]+log[3:], log[:-1], log[:2]+[dict(log[2],actual=879)]+log[3:],
                    log[:-1]+[dict(log[-1],actual=17)], log[:-1]+[dict(log[-1],reason="arrival")]):
            with self.assertRaises(ValueError):
                actions(bad,"id","P","mixed")
        with self.assertRaises(ValueError):
            actions(log,"id","F","mixed")
