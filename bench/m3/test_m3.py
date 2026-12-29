"""Offline checks for paired schedules, command evidence and safety accounting."""
from copy import deepcopy
import json
from pathlib import Path
import tempfile
import unittest

from analyze import actions, check_limits, verify_commands
from m3.arms import settings
from run import plan
from report import comparisons


class PolicyReportTests(unittest.TestCase):
    def test_crossover_pools_builds_and_keeps_opponents_separate(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            jobs = {}
            for pair, times in (("EF",[5,6,90]),("FE",[3,10,12]),("BF",[1,1,1])):
                root = base/pair
                root.mkdir()
                rows = []
                for i,arm in enumerate(pair,1):
                    slot = f"m{i}"
                    rows.append(dict(arm=arm,slot=slot,mean_mib=1000,idle_mib=900,
                                     peak_mib=1100,cpu_s=3,inflations=0,refaults=0))
                    commands = [dict(step=dict(tool="build"),latency_ms=t,
                                     wake_ms=0,result=dict(elapsed_us=500)) for t in times]
                    (root/f"{slot}.jsonl").write_text("\n".join(map(json.dumps,commands)))
                    (root/f"{slot}-policy.jsonl").touch()
                jobs[pair] = dict(summary=rows,source=base.name,trace="cache",duration=48)
            rows = comparisons([base],jobs)
            values = {r["pair"]:r for r in rows if r["arm"]=="F"}
            self.assertEqual(values["EF"]["build_ms"],8)
            self.assertEqual(values["EF"]["slots"],"12")
            self.assertEqual(values["BF"]["builds"],3)

    def test_adaptive_limit_evidence(self):
        info = {"adaptive":settings("F")}
        begin = dict(event="command",action={"kind":"wait_begin"},state="ok",ns=0)
        action = dict(event="inflate",amount=832,ns=5_000_000_000)
        check_limits("F",info,[begin,action])
        for events in ([action], [begin,dict(action,amount=896)],
                       [begin,dict(action,ns=4_900_000_000)], [begin,action,action]):
            self.assertRaises(ValueError,check_limits,"F",info,events)
        self.assertRaises(ValueError,check_limits,"G",info,[begin,action])
        self.assertRaises(ValueError,check_limits,"F",{},[begin,action])
        check_limits("E",{},[begin,dict(action,amount=1024)])
    def test_first_build_follows_wait(self):
        for trace in ("wake","cache"):
            steps, seconds = plan(trace,0,3,5)
            self.assertEqual(steps,plan(trace,0,3,5)[0])
            self.assertEqual(len([s for s in steps if s["tool"]=="build"]),3)
            for i,s in enumerate(steps):
                if s["tool"]=="build":
                    self.assertTrue(steps[i-1]["wait"])
                    self.assertGreaterEqual(s["at_ms"]-steps[i-1]["at_ms"],3000)
            self.assertLess(steps[-1]["at_ms"],seconds*1000)

    def test_negative_control_only_removes_labels(self):
        original, _ = plan("mixed",0,1,5)
        stripped, _ = plan("unlabelled",0,1,5)
        self.assertEqual(stripped,[dict(s,wait=False) for s in original])
        self.assertEqual([s["at_ms"] for s in plan("natural",1,1,17)[0]],
                         [s["at_ms"] for s in plan("mixed",1,1,17)[0] if s["tool"]!="burst"])

    def test_unverified_returns(self):
        probe = dict(event="probe",boot="a",activity=dict(refaults=2,oom=0,tool_oom=0))
        inflate = dict(event="inflate",boot="a",amount=1024,ns=1)
        zero = dict(event="zero",boot="a",actual=0,elapsed_ns=30000,reason="arrival")
        dispatch = dict(event="command",boot="a",action=dict(kind="exec"),actual=0)
        log = [probe,inflate,zero,dispatch]
        self.assertEqual(actions(log,"a","E","cache")["inflations"],1)
        for events in (log[:2],log+[zero],[probe,inflate,dispatch,zero],
                       [probe,inflate,dict(zero,actual=17)], [probe,inflate,inflate,zero]):
            self.assertRaises(ValueError,actions,events,"a","E","cache")
        for arm in ("A","B","S"):
            self.assertRaises(ValueError,actions,log,"a",arm,"cache")
        self.assertRaises(ValueError,actions,log,"a","C","unlabelled")

    def test_reject_bad_state_and_timing(self):
        step = dict(tool="test",value=10,at_ms=30)
        c = dict(step=step,start_ns=30000000,end_ns=40000000,latency_ms=10,
                 arm="B",result=dict(id=6,state="exited",boot_id="a",exit=0,
                                     stdout="PASS 10",stderr="",truncated=False))
        verify_commands("a","B",[step],[c])
        for key,bad in (("boot_id","b"),("id",7),("stdout","PASS 11"),("exit",1)):
            invalid = deepcopy(c)
            invalid["result"][key]=bad
            self.assertRaises(ValueError,verify_commands,"a","B",[step],[invalid])
        self.assertRaises(ValueError,verify_commands,"a","B",[step],[dict(c,latency_ms=6)])

    def test_interrupted_inflation_does_not_borrow_next_settlement(self):
        probe = dict(event="probe",boot="a",activity=dict(refaults=0,oom=0,tool_oom=0))
        inflate = dict(event="inflate",boot="a",amount=1024,ns=1)
        zero = dict(event="zero",boot="a",actual=0,elapsed_ns=30000,reason="arrival")
        reduced = dict(event="tick",boot="a",target=1024,actual=1024,ns=4,decision="reduced")
        log = [probe,inflate,zero,dict(inflate,ns=3),reduced,dict(reduced,ns=5),zero]
        counts = actions(log,"a","E","cache")
        self.assertEqual((counts["inflations"],counts["settled"]),(2,1))
