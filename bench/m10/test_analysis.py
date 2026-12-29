"""Check cold isolation, profile integrity and matched comparisons."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m10.analyze import ARMS, block, compare, decode, join, plan
from m9.analyze import replay
from m9.test_analysis import event


def profile(cold):
    def phase(name):
        return dict(phase=name, elapsed_us=1000, user_us=400, system_us=200, minor=123, major=1)
    disk = dict(reads=2, writes=1, sectors_read=16, sectors_written=8)
    return dict(id=2 if cold else 8, cold=cold, elapsed_us=3500, root=disk, work=disk.copy(),
                phases=[phase("Gcc") for _ in range(2 if cold else 1)] + [phase("Link")])


COMMAND = dict(result=dict(id=8, elapsed_us=3500), step=dict(tool="build",at_ms=12000),
               latency_ms=5, wake_ms=.3, after_wait=True)


class Isolation(unittest.TestCase):
    def test_no_cold_training_or_recovery_credit(self):
        events = [event(2,400000,False,False,"cold_start",9000000),
                  event(8,55000,False,False,"hold"),
                  event(11,55000,False,True,"sustained")]
        counts, switches = replay(events, {8:55000,11:55000}, isolate=True)
        self.assertEqual(counts["warm_widen"],0)
        self.assertEqual(len(switches),1)
        with self.assertRaises(ValueError):
            replay(events, {8:55000,11:55000})
        events[0]["cpu"].update(wide=True,reason="acute")
        with self.assertRaises(ValueError):
            replay(events, {8:55000,11:55000}, isolate=True)

    def test_units_and_clock_boundaries(self):
        cold = decode(profile(True), None)
        self.assertEqual((cold["gcc_ms"], cold["link_ms"], cold["major"]),(2,1,3))
        self.assertNotIn("latency_ms",cold)
        inc = decode(profile(False), COMMAND)
        self.assertEqual((inc["guest_other_ms"], inc["outside_ms"]),(1.5,1.5))
        self.assertEqual((inc["root_read_kib"], inc["work_write_kib"]),(8,4))

    def test_reject_bad_evidence(self):
        for change in (dict(id=7),dict(elapsed_us=3501),dict(cold=True),dict(root=None),
                       dict(work={}),dict(phases=[]),dict(phases=profile(True)["phases"])):
            with self.subTest(change=change), self.assertRaises(ValueError):
                decode(dict(profile(False), **change), COMMAND)
        for key,value in (("major",-1),("minor",True),("elapsed_us",3000),("phase","as")):
            bad = profile(False)
            bad["phases"][0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                decode(bad, COMMAND)

    def test_reject_wrong_boot_and_missing_or_duplicate_builds(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path/"m1.jsonl").write_text(json.dumps(COMMAND))
            for boot, count in (("old",1),("new",0),("new",2)):
                data = dict(boot_id=boot, builds=[profile(True)] + [profile(False)]*count)
                (path/"m1-profiles.json").write_text(json.dumps(data))
                with self.assertRaises(ValueError):
                    join(path,"m1",dict(guest=dict(boot_id="new")),"m8")

    def test_only_whole_four_way_blocks(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            folder = path/"n8-a1"
            folder.mkdir()
            (folder/"order.jsonl").write_text("\n".join(map(json.dumps,plan(8))))
            with self.assertRaises(ValueError):
                block(path,8,[])
            (folder/"complete").touch()
            self.assertEqual(block(path,8,[]),folder)
            (folder/"order.jsonl").write_text("\n".join(map(json.dumps,reversed(plan(8)))))
            with self.assertRaises(ValueError):
                block(path,8,[])

    def test_comparison_signs_and_matching(self):
        group = {k:dict(builds=32, mean_mib=100, p99_ms=50) for k in ARMS}
        group["m10"].update(mean_mib=90, p99_ms=55)
        pairs = list(compare(4,group))
        self.assertEqual(len(pairs),3)
        self.assertAlmostEqual(pairs[0]["saved_pct"],10)
        self.assertAlmostEqual(pairs[0]["p99_delta_pct"],10)
        group["native"]["builds"] -= 1
        with self.assertRaises(ValueError):
            list(compare(4,group))
