"""Offline checks for placement evidence and independent M8 performance gates."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m8.analyze import compare, historical, placement, scheduling, validate, BENCH


class PlacementTests(unittest.TestCase):
    def setUp(self):
        self.topology = {"0": "0-1", "1": "0-1", "2": "2-3"}
        self.boots = {"m1": {"placement": {"tid": 77, "cpu": 0, "allowed": [0,1,2]}}}
        self.samples = [
            {"vms": {"m1": {"vcpu": dict(tid=77, allowed=[0], migrations=5, slices=3+i,
                                           runtime_ns=2_000_000*i, wait_ns=500_000*i)}}}
            for i in range(1, 4)
        ]

    def test_sibling_rank_is_independent_of_cpu_numbering(self):
        self.assertEqual(placement(self.topology), [0,2,1])
        self.assertEqual(placement({"6":"2,6","7":"3,7","2":"2,6","4":"0,4"}), [2,4,7,6])

    def test_measure_only_the_observation_window(self):
        result = scheduling(self.topology, "m8", self.boots, self.samples)
        self.assertEqual(result, dict(migrations=0, vcpu_s=.004, runnable_wait_ms=1, slices=2))

    def test_intermediate_affinity_and_identity_changes_are_rejected(self):
        middle = self.samples[1]["vms"]["m1"]["vcpu"]
        for key, bad in [("allowed", [1]), ("tid", 78), ("migrations", 4), ("wait_ns", 0)]:
            original = middle[key]
            middle[key] = bad
            with self.subTest(key=key), self.assertRaises(ValueError):
                scheduling(self.topology, "m8", self.boots, self.samples)
            middle[key] = original

    def test_control_cannot_be_pinned(self):
        with self.assertRaises(ValueError):
            scheduling(self.topology, "m7", {"m1": {}}, self.samples)
        for sample in self.samples:
            sample["vms"]["m1"]["vcpu"]["allowed"] = [0,1,2]
        scheduling(self.topology, "native", {"m1": {}}, self.samples)
        with self.assertRaises(ValueError):
            scheduling(self.topology, "m8", self.boots, self.samples)

    def test_wrong_initial_cpu(self):
        self.boots["m1"]["placement"]["cpu"] = 1
        with self.assertRaises(ValueError):
            scheduling(self.topology, "m8", self.boots, self.samples)

    def test_sibling_mode_requires_the_exact_core(self):
        self.boots["m1"]["placement"]["siblings"] = [0,1]
        for sample in self.samples:
            sample["vms"]["m1"]["vcpu"]["allowed"] = [0,1]
        scheduling(self.topology, "m8", self.boots, self.samples, siblings=True)
        with self.assertRaises(ValueError):
            scheduling(self.topology, "m8", self.boots, self.samples)
        self.samples[1]["vms"]["m1"]["vcpu"]["allowed"] = [0,2]
        with self.assertRaises(ValueError):
            scheduling(self.topology, "m8", self.boots, self.samples, siblings=True)


class DecisionTests(unittest.TestCase):
    def test_retention_and_latency_are_distinct_from_density(self):
        candidate = dict(mean_mib=940, p99_ms=66, builds=512)
        group = dict(m8=candidate, m7=dict(candidate, mean_mib=941, p99_ms=70),
                     native=dict(candidate, mean_mib=1000, p99_ms=60))
        row = compare(8, group, 62.2611, historical()[8])
        self.assertTrue(row["memory_at_or_below_m7"] and row["faster_than_m7"])
        self.assertTrue(row["latency_ok"] and row["native_density_pass"])
        self.assertEqual(row["native_saved_pct"], 6)
        self.assertFalse(row["m8_density_pass"] or row["historical_savings_met"])
        candidate["p99_ms"] += .001
        self.assertFalse(compare(8, group, 62.2611, 6)["latency_ok"])

    def test_partial_or_mismatched_comparison(self):
        trial = dict(mean_mib=930, p99_ms=60, builds=512)
        row = compare(8, dict(m8=trial), 62.2611, 6)
        self.assertNotIn("latency_ok", row)
        self.assertNotIn("m7_saved_mib", row)
        self.assertFalse(row["m7_density_pass"])
        with self.assertRaises(ValueError):
            compare(8, dict(m7=trial, m8=dict(trial, builds=511)), 62.2611, 6)

    def test_earlier_manifests_cannot_be_relabelled(self):
        meta = json.loads((BENCH/"results/m7-manifest.json").read_text())
        with self.assertRaises(ValueError):
            validate(dict(meta, schema=8))
