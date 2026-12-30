"""M11 counterbalancing, host telemetry and scheduler evidence."""
import itertools
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m9.analyze import replay
from m9.test_analysis import event
from m11.analyze import (ARMS, LEVELS, ROUNDS, aggregate, block, classify, compare,
                         host_rows, plan, power, windows, windows_overlap)


class Design(unittest.TestCase):
    def test_balances_positions_and_carryover(self):
        for n in LEVELS:
            order = [[s["label"] for s in plan(n,r)] for r in ROUNDS]
            for group in [*order, *zip(*order)]:
                self.assertEqual(set(group),set(ARMS))
            self.assertCountEqual([pair for row in order for pair in zip(row,row[1:])],
                                  itertools.permutations(ARMS,2))

    def test_no_partial_or_reordered_blocks(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            folder = path/"n4-r1-a1"
            folder.mkdir()
            (folder/"order.jsonl").write_text("\n".join(map(json.dumps,plan(4,1))))
            (folder/"finished").touch()
            with self.assertRaises(ValueError):
                block(path,4,1,[])
            (folder/"complete").touch()
            self.assertEqual(block(path,4,1,[]),folder)
            (folder/"failed").touch()
            with self.assertRaises(ValueError):
                block(path,4,1,[])

    def test_paired_differences(self):
        rows = [dict(round=i,position=i,builds=32,label="m11",mean_mib=80,p99_ms=t)
                for i,t in enumerate([30,50,60,65],1)]
        rows += [dict(r,label="m10",mean_mib=100,p99_ms=50) for r in rows]
        result = compare(4,"m10",rows)
        self.assertAlmostEqual(result["saved_pct"],20)
        self.assertEqual(result["faster_rounds"],1)
        self.assertEqual(result["within_10pct_rounds"],2)
        self.assertAlmostEqual(result["median_paired_p99_delta_pct"],10)
        with self.assertRaises(ValueError):
            compare(4,"m10",rows[1:])
        with self.assertRaises(ValueError):
            aggregate(4,"m11",[rows[0]]*4,[])


class HostEvidence(unittest.TestCase):
    def test_windows_counters_describe_preceding_interval(self):
        trace = [dict(epoch_ms=t, busy_pct=v, performance_pct=v*2)
                 for t,v in [(0,0),(500,40),(1000,80)]]
        out = windows_overlap(dict(wall_ns=400000000),dict(wall_ns=800000000),trace)
        self.assertEqual(out,dict(win_samples=2,win_busy_pct=70,win_performance_pct=140))

    def test_power_and_gaps(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)/"block"
            for ac,end in [(0,1000),(255,1000),(1,0)]:
                folder.with_suffix(".csv").write_text(f"epoch_ms,ac\n0,1\n{end},{ac}\n")
                with self.assertRaises(ValueError):
                    power(folder)
            folder.with_suffix(".csv").write_text("epoch_ms,ac\n0,1\n500,1\n")
            trace = power(folder)
            with self.assertRaises(ValueError):
                windows([dict(vms=dict(m1=dict(wall_ns=600000000)))],trace)

    def test_ac_gap_crossing_window_boundary(self):
        trace = [dict(epoch_ms=t,performance_pct=150,frequency_mhz=1706,busy_pct=20)
                 for t in (0,4000,4500,5000,5500)]
        def sample(ms):
            return dict(vms=dict(m1=dict(wall_ns=ms*1000000)))
        with self.assertRaises(ValueError):
            windows([sample(3900),sample(5100)],trace)
        metrics = windows([sample(4100),sample(5100)],trace)
        self.assertEqual(metrics["block_max_gap_ms"],4000)
        self.assertEqual(metrics["max_gap_ms"],500)

    def test_scheduler_ignores_slow_wall_time(self):
        cold = event(2,500000,False,False,"cold_start",9000000)
        events = [cold,event(5,200000,False,False,"hold"),
                  event(8,200000,False,False,"hold"),
                  event(11,200000,False,True,"sustained")]
        for e in events:
            e["cpu"]["load"] = dict(home_permille=750,other_permille=450,interval_ns=201000000)
        events[1]["cpu"]["load"]["other_permille"] = 451
        args = (events,{5:200000,8:200000,11:200000})
        counts,_ = replay(*args,isolate=True,classify=classify)
        self.assertEqual(counts["sustained"],1)
        events[-1]["cpu"]["wide"] = False
        with self.assertRaises(ValueError):
            replay(*args,isolate=True,classify=classify)

    def test_wait_ratio_and_invalid_load(self):
        cpu = dict(load=dict(home_permille=700,other_permille=100,interval_ns=100000000),
                   wait_ns=1000000,runtime_ns=20000000)
        self.assertEqual(classify(cpu),(False,True,False))
        cpu["runtime_ns"] += 1
        self.assertEqual(classify(cpu),(False,False,False))
        cpu["wait_ns"] = 4000000
        self.assertTrue(classify(cpu)[0])
        cpu["load"]["home_permille"] = 1001
        with self.assertRaises(ValueError):
            classify(cpu)

    @patch("m11.analyze.join",return_value=[dict(id=2)])
    def test_host_join(self, _):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            event = dict(event="command",action=dict(tool="build",id=2),dispatch_ns=2,ns=3)
            (path/"m1-policy.jsonl").write_text(json.dumps(event))
            a = dict(tid=1,ns=1,wall_ns=1,allowed=[0],runtime_ns=2,wait_ns=0,
                     slices=1,migrations=0,psi_us=3,runnable=1)
            for change in ({},{"tid":2},{"ns":2},{"runtime_ns":1},{"allowed":[1]}):
                b = dict(a,ns=4,wall_ns=4)
                b.update(change)
                host = dict(boot_id="boot",builds=[dict(id=2,before=a,after=b)])
                (path/"m1-host.json").write_text(json.dumps(host))
                args = (path,"m1",dict(guest=dict(boot_id="boot")),"m8",a,
                        [{"epoch_ms":0},{"epoch_ms":1,"busy_pct":2,"performance_pct":5}])
                if change:
                    with self.assertRaises(ValueError):
                        host_rows(*args)
                else:
                    self.assertEqual(host_rows(*args)[0]["queue_ms"],0)
