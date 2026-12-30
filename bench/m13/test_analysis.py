"""Admission cost, independent replay, controls and order balancing."""
import argparse
import itertools
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m13 import run
from m13.analyze import BUDGET, qualification, replay, relaxation

MS = 1_000_000


def fixture():
    events, rows = {}, []
    # Three slots hold permits from t=100 to t=140. A fourth waits 4 ms.
    for i, (slot, at, peers, cost, after, duration) in enumerate([
        ("m1", 10, 0, 4, 4, 600), ("m1", 60, 0, 4, 4, 100),
        ("m2", 100, 0, 4, 4, 100), ("m3", 108, 1, 4, 4, 100),
        ("m4", 116, 2, 4, 4, 100), ("m1", 124, 3, 4, 13, 160),
        ("m1", 200, 0, 13, 9.75, 200)
    ], 1):
        first = (at-4)*MS if peers == 3 else None
        e = dict(checked_ns=at*MS, scan_ns=at*MS-1, full_since_ns=first,
                 peers=peers, cost_ns=cost*MS, limit=4 if first else 3)
        events[slot,i] = dict(admission=dict(elastic=e, capacity_wait=bool(first),
            admitted_ns=at*MS, queued_ns=(at-8)*MS, finished_ns=(at+40)*MS,
            next_cost_ns=int(after*MS)))
        rows.append(dict(slot=slot, id=i, cold=i in (1,3,4,5), guest_ms=duration))
    return events, rows


class Adaptive(unittest.TestCase):
    def test_density_requires_all_rounds_and_uses_unrounded_threshold(self):
        rows = [dict(round=i, p99_ms=BUDGET) for i in run.ROUNDS]
        native = {r["round"]: 60 for r in rows}
        self.assertTrue(qualification(rows, native)["density_qualified"])
        self.assertFalse(qualification(rows[:2], native)["density_qualified"])
        rows[0]["p99_ms"] += .00001
        result = qualification(rows, native)
        self.assertEqual(result["density_passes"], 3)
        self.assertFalse(result["density_qualified"])
        self.assertEqual(result["within_native_10pct"], 4)

    def test_relative_target_uses_matched_rounds(self):
        rows = [dict(round=2, p99_ms=110), dict(round=1, p99_ms=56)]
        self.assertEqual(qualification(rows, {1:50, 2:100})["within_native_10pct"], 1)

    def test_estimator_is_boot_local_and_decays_without_peers(self):
        events, rows = fixture()
        replay(events, rows[::-1])
        summary = relaxation(rows)
        self.assertEqual((summary["relaxed"], summary["max_allowed"]), (1, 4))
        self.assertEqual(rows[-1]["cost_ms"], 13)

    def test_reject_false_releases_early_grants_and_wrong_cost(self):
        for change in [dict(full_since_ns=120*MS+1), dict(peers=2), dict(peers=4),
                       dict(limit=5), dict(cost_ns=5*MS), dict(scan_ns=125*MS),
                       dict(full_since_ns=None)]:
            events, rows = fixture()
            events["m1",6]["admission"]["elastic"].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                replay(events, rows)
        events, rows = fixture()
        events["m1",6]["admission"]["next_cost_ns"] = 4*MS
        with self.assertRaises(ValueError):
            replay(events, rows)

    def test_balanced_positions_and_predecessors(self):
        for n in run.LEVELS:
            orders = [[s["label"] for s in run.plan(n,r)] for r in run.ROUNDS]
            for group in [*orders, *zip(*orders)]:
                self.assertEqual(set(group), set(run.ARMS))
            self.assertCountEqual([pair for row in orders for pair in zip(row,row[1:])],
                                  itertools.permutations(run.ARMS,2))

    def test_environment_does_not_leak_between_arms(self):
        args = argparse.Namespace(**{label: label for label in run.ARMS})
        limits = "PAGEROOST_LIMIT_BUILDS"
        adaptive = "PAGEROOST_ADAPTIVE_ADMISSION"
        for arm in run.ARMS:
            def inspect(local, spec):
                self.assertEqual(getattr(local,spec["label"]), arm)
                self.assertEqual(os.getenv(limits), "true" if arm in ("m12","m13") else None)
                self.assertEqual(os.getenv(adaptive), "true" if arm == "m13" else None)
                raise RuntimeError("stop trial")
            with patch.dict(os.environ, {limits:"true", adaptive:"true"}), \
                    patch.object(run.prior, "trial", inspect):
                with self.assertRaises(RuntimeError):
                    run.trial(args, dict(label=arm))
                self.assertNotIn(limits, os.environ)
                self.assertNotIn(adaptive, os.environ)
