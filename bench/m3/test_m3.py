"""Offline checks for paired schedules, command evidence and safety accounting."""
from copy import deepcopy
import unittest

from analyze import actions, verify_commands
from run import plan


class PolicyReportTests(unittest.TestCase):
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
