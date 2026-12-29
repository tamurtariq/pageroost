"""Independent checks for the M9 scheduler and counterbalanced rounds."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m9.analyze import ARMS, LEVELS, aggregate, block, check_masks, paired, plan, replay


def event(i, us, was, wide, reason, wait=0):
    t = i * 100
    return dict(event="command", action=dict(tool="build", id=i), ns=t+4, dispatch_ns=t,
                cpu=dict(start_ns=t+1, end_ns=t+3, was_wide=was, wide=wide, reason=reason,
                         runtime_ns=us*1000, elapsed_us=us, wait_ns=wait))


class FeedbackTests(unittest.TestCase):
    def test_warmup_changes_carry_into_the_measured_window(self):
        events = [event(2,70000,False,True,"acute"),
                  event(5,48000,True,True,"hold"),
                  event(6,48000,True,True,"hold"),
                  event(7,48000,True,False,"recovered"),
                  event(8,48000,False,False,"hold")]
        counts, changes = replay(events,{i:48000 for i in range(5,9)})
        self.assertEqual(counts["wide_builds"],3)
        self.assertEqual(counts["warm_widen"],1)
        self.assertEqual(changes,[(201,203,True),(701,703,False)])

    def test_sustained_wait_and_recovery_deadband(self):
        events = [event(2,40000,False,False,"hold"),
                  event(5,40000,False,False,"hold",1000000),
                  event(6,40000,False,True,"sustained",1000000),
                  event(7,40000,True,True,"hold"),
                  event(8,40000,True,True,"hold",500001),
                  event(9,40000,True,True,"hold")]
        measured = {i:40000 for i in range(5,10)}
        self.assertEqual(replay(events, measured)[0]["sustained"],1)
        events[-1]["cpu"].update(wide=False,reason="recovered")
        with self.assertRaises(ValueError):
            replay(events,measured)

    def test_forged_transition_or_result_fails(self):
        rows = [event(2,40000,False,False,"hold"),event(6,40000,False,True,"acute",4000000)]
        for key, value in (("wait_ns",3999999), ("elapsed_us",41000), ("wide",False),
                           ("end_ns",800), ("was_wide",True), ("runtime_ns",-1)):
            old = rows[1]["cpu"][key]
            rows[1]["cpu"][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                replay(rows,{6:40000})
            rows[1]["cpu"][key] = old
        with self.assertRaises(ValueError):
            replay(rows,{6:40000,7:1})

    def test_affinity_is_verified_even_around_overlaps(self):
        home, full = [0,1], [0,1,2,3]
        def sample(t,mask):
            return dict(before_ns=t,after_ns=t+2,allowed=mask,tid=42)
        snaps = [sample(1,home),sample(9,full),sample(17,full),sample(22,home)]
        changes = [(10,12,True),(20,21,False)]
        check_masks(snaps,42,home,full,changes)
        for i, mask in ((0,full),(1,[0]),(2,home),(3,full)):
            invalid = snaps.copy()
            invalid[i] = dict(snaps[i],allowed=mask)
            with self.assertRaises(ValueError):
                check_masks(invalid,42,home,full,changes)


class ExperimentTests(unittest.TestCase):
    def test_replacement_keeps_interruption_and_replays_all_arms(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            expected = plan(8)[3:6]
            interrupted, repeat = root/"n8-r2-a1", root/"n8-r2-a2"
            first = interrupted/expected[0]["name"]
            first.mkdir(parents=True)
            (interrupted/"order.jsonl").write_text(json.dumps(expected[0])+"\n")
            (interrupted/"failed").write_text(first.name)
            (first/"failure.json").write_text('{"error":"timeout"}')
            with self.assertRaises(ValueError):
                block(root,8,2,[])
            repeat.mkdir()
            (repeat/"complete").touch()
            journal = repeat/"order.jsonl"
            for wrong in (expected[1:],expected[::-1]):
                journal.write_text("\n".join(map(json.dumps,wrong)))
                with self.assertRaises(ValueError):
                    block(root,8,2,[])
            journal.write_text("\n".join(map(json.dumps,expected)))
            failures = []
            self.assertEqual(block(root,8,2,failures),repeat)
            self.assertEqual([f["error"] for f in failures],["timeout"])
            (first/"complete").touch()
            with self.assertRaises(ValueError):
                block(root,8,2,[])

    def test_each_arm_occurs_once_per_round_and_position(self):
        for n in LEVELS:
            specs = plan(n)
            self.assertEqual(len({r["name"] for r in specs}),9)
            for key in ("round","position"):
                for i in range(1,4):
                    self.assertCountEqual([r["label"] for r in specs if r[key] == i],ARMS.keys())

    def test_median_pass_is_not_consistent_density(self):
        rows = [dict(round=i,position=i,builds=1,p99_ms=t,mean_mib=1000,migrations=0,
                     runnable_wait_ms=0) for i,t in enumerate([40,50,200],1)]
        summary = aggregate(8,"native",rows,[40,50,200])
        self.assertEqual(summary["median_p99_ms"],50)
        self.assertEqual(summary["pooled_p99_ms"],200)
        self.assertEqual(summary["passes"],2)
        self.assertFalse(summary["consistent"])
        rows[1]["position"] = 1
        with self.assertRaises(ValueError):
            aggregate(8,"native",rows,[40,50,200])

    def test_matched_comparison(self):
        row = dict(mean_mib=900, p99_ms=66, builds=512)
        group = dict(m9=row,m8=dict(row,p99_ms=65),native=dict(row,mean_mib=1000,p99_ms=60))
        result = paired(8,1,group)
        self.assertAlmostEqual(result["saved_pct"],10)
        self.assertTrue(result["latency_ok"])
        self.assertFalse(result["faster_than_m8"])
        group["m8"]["builds"] -= 1
        with self.assertRaises(ValueError):
            paired(8,1,group)
        del group["m8"]
        with self.assertRaises(ValueError):
            paired(8,1,group)
