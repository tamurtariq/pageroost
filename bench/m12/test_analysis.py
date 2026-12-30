"""M12 admission and matched round evidence."""
import itertools
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from m12.analyze import (ARMS, LEVELS, ROUNDS, admission_metrics, available_rounds,
                         concurrency, failed_attempt, permits, plan)


def event(ms, lane, prior, wait=8):
    grant = ms * 10**6
    queued = grant - wait*10**6
    return dict(received_ns=queued-1,dispatch_ns=grant+1,ns=grant+30_000_001,
                action=dict(timeout_ms=10000),
                admission=dict(queued_ns=queued,admitted_ns=grant,prior_ns=prior*10**6,
                               stagger_ns=wait*10**6,lane=lane,finished_ns=grant+30_000_000,
                               retries=int(wait>0),capacity_wait=False))


class Admission(unittest.TestCase):
    def test_partial_requires_two_consecutive_blocks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for i in [1,2]:
                block = root/f"n8-r{i}-a1"
                block.mkdir()
                (block/"complete").touch()
                if i == 1:
                    with self.assertRaises(ValueError):
                        available_rounds(root,8,[])
            self.assertEqual(available_rounds(root,8,[]),(1,2))
            fourth = root/"n8-r4-a1"
            fourth.mkdir()
            (fourth/"complete").touch()
            with self.assertRaises(ValueError):
                available_rounds(root,8,[])

    def test_power_interruptions_are_distinct_from_gate_rejections(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            block = root/"n8-r3-a1"
            spec = plan(8,3)[0]
            arm = block/spec["name"]
            arm.mkdir(parents=True)
            (block/"order.jsonl").write_text(json.dumps(spec))
            (arm/"m1-policy.jsonl").write_text(json.dumps(dict(event="admission_timeout")))
            self.assertEqual(failed_attempt(block)["admission_timeouts"],1)
            self.assertEqual(failed_attempt(block)["failed_arm"],"m12")
            block.with_suffix(".offline").touch()
            self.assertEqual(failed_attempt(block)["failed_arm"],"power")

    def test_positions_and_predecessors(self):
        for n in LEVELS:
            orders = [[s["label"] for s in plan(n,r)] for r in ROUNDS]
            for group in [*orders,*zip(*orders)]:
                self.assertEqual(set(group),set(ARMS))
            self.assertCountEqual([pair for row in orders for pair in zip(row,row[1:])],
                                  itertools.permutations(ARMS,2))

    def test_replay_across_slots_and_at_exact_release(self):
        permits([event(130,0,117),event(100,0,0,0),event(109,1,100),event(117,2,109)])
        with self.assertRaises(ValueError):
            permits([event(100,0,0,0),event(129,0,100)])
        with self.assertRaises(ValueError):
            permits([event(100,0,0,0),event(120,1,99)])

    def test_bounded_spacing_and_backpressure(self):
        for change in [dict(stagger_ns=8_000_001),dict(lane=3),dict(queued_ns=99_000_000),
                       dict(finished_ns=100_000_000),dict(retries=0),dict(prior_ns=101_000_000)]:
            bad = event(100,0,99)
            bad["admission"].update(change)
            with self.subTest(change=change),self.assertRaises(ValueError):
                permits([bad])
        late = event(5000,0,0)
        late["received_ns"] = 0
        late["admission"].update(queued_ns=1_000_000_000,capacity_wait=True)
        with self.assertRaises(ValueError):
            permits([late])
        # A capacity wait can exceed 8 ms without violating the stagger bound.
        late["admission"]["queued_ns"] += 1
        permits([late])

    def test_count_concurrent_intervals_and_independent_delays(self):
        rows = [dict(dispatch_ns=t,done_ns=t+10,admit_ms=t,stagger_ms=min(8,t),capacity_wait=t>8)
                for t in (0,1,2,10)]
        self.assertEqual(concurrency(rows),3)
        result = admission_metrics(rows)
        self.assertEqual((result["staggered"], result["capacity_waits"]),(3,1))
        self.assertEqual(result["max_stagger_ms"],8)
        self.assertEqual(result["p99_admit_ms"],10)
