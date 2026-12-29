"""Offline tests, no KVM or delegated controllers needed."""
from pathlib import Path
import json
import sys
import tempfile
import unittest
from collections import deque
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import analyze, run


def trial(n, seed, arm, p99, mib=100):
    builds = [dict(latency_ms=p99, after_wait=i == 0, wake_ms=0,
                   result=dict(elapsed_us=p99*1000)) for i in range(8)]
    row = dict(sessions=n, arm=arm, seed=seed, mean_mib=mib, peak_mib=mib,
               idle_mib=mib, anon_mib=mib, file_mib=0, cpu_s=1,
               cap_events=0, pss_per_vm_mib=mib/n, **analyze.latency(builds))
    return row, builds


class FleetTests(unittest.TestCase):
    def test_schedule(self):
        for seed in run.SEEDS:
            for n in run.LEVELS:
                plans = [run.schedule(i, seed, 2) for i in range(n)]
                self.assertEqual(sum(p[1]["tool"] == "verify" for p in plans), n//2)
                for p in plans:
                    self.assertEqual(len(p), 50)
                    self.assertTrue(all(x["at_ms"] < y["at_ms"] for x,y in zip(p,p[1:])))
                    self.assertLess(p[-1]["at_ms"], 40000)
                    self.assertEqual(len({s["value"] for s in p if s["tool"] == "build"}), 16)
                    self.assertEqual(sum(s["wait"] for s in p), 2)
                    for i, step in enumerate(p):
                        if step["wait"]:
                            self.assertEqual(p[i+1]["tool"], "build")
                            self.assertGreater(p[i+1]["at_ms"]-step["at_ms"], 5000)
                        if step["tool"] == "build":
                            self.assertEqual(p[i+1]["tool"], "test")
                            self.assertEqual(p[i+1]["value"], step["value"])
        for i in range(0,8,2):
            self.assertNotEqual(run.schedule(i,5,1)[1]["tool"],run.schedule(i,17,1)[1]["tool"])

    def test_order(self):
        for n in run.LEVELS:
            arms = [a for _,_,_,a in run.matrix([n], run.SEEDS)]
            self.assertEqual(sorted(arms[:3]), list("ABF"))
            self.assertEqual(arms[:3], arms[3:][::-1])

    def test_nearest_rank_and_small_samples(self):
        values = [dict(latency_ms=i, after_wait=i%8 == 0, wake_ms=0,
                       result=dict(elapsed_us=i*1000)) for i in range(1,129)]
        self.assertEqual(analyze.latency(values)["p99_ms"], 127)
        self.assertEqual(analyze.latency(values[:64])["p99_ms"], 64)
        self.assertEqual(analyze.latency(values)["wake_p99_ms"], 128)

    def test_common_budget_uses_all_seeds(self):
        trials = [trial(n, s, a, 100, 80 if a=="F" else 100)
                  for _,n,s,a in run.matrix(run.LEVELS, run.SEEDS)]
        trials[-1] = trial(8,17,"A",111)
        result = analyze.summarize(trials)
        self.assertAlmostEqual(result["budget_ms"], 110)
        self.assertEqual(result["passing"]["A"], [4,6])
        self.assertEqual(result["passing"]["F"], [4,6,8])
        self.assertAlmostEqual(result["rows"][-1]["saved_vs_reporting_pct"], 20)
        for invalid in (trials[:-1], trials+[trials[0]]):
            with self.assertRaises(ValueError):
                analyze.summarize(invalid)
        self.assertIsNone(analyze.summarize([t for t in trials if t[0]["sessions"]<8])["passing"])

    def test_missing_and_failed_trials(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            with self.assertRaisesRegex(ValueError, "failed or missing"):
                analyze.inspect(path,4,5,"A",2,set())
            (path/"complete").touch()
            (path/"failure.json").touch()
            with self.assertRaisesRegex(ValueError, "failed or missing"):
                analyze.inspect(path,4,5,"A",2,set())

    def test_host_watchdog(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(run, "CLOCK") as clock, \
                patch.object(run.host, "available") as free, patch.object(run.host, "pressure") as psi:
            path = Path(tmp)
            (path/"memory.swap.current").write_text("0")
            (path/"memory.events").write_text("oom 0\noom_kill 0\n")
            health = {"low": None, "history": deque()}
            free.return_value = run.RESERVE - 1
            clock.return_value = 10**9
            psi.return_value = 0
            run.guard(path, health)
            clock.return_value = 4*10**9
            with self.assertRaisesRegex(RuntimeError, "reserve"):
                run.guard(path, health)
            free.return_value = run.RESERVE + 1
            clock.return_value = 11*10**9
            psi.return_value = 1_050_000
            with self.assertRaisesRegex(RuntimeError, "pressure"):
                run.guard(path, health)

    def test_failure_cannot_improve_density_or_produce_savings(self):
        trials = [trial(n, s, a, 100) for _,n,s,a in run.matrix(run.LEVELS, [5])]
        trials[5] = (dict(sessions=6, seed=5, arm="B", failed="timeout"), [])
        result = analyze.summarize(trials)
        self.assertEqual(result["passing"]["B"], [4,8])
        self.assertNotIn("saved_vs_reporting_pct", result["rows"][5])
        self.assertNotIn("p99_ms", result["rows"][4])
        trials[7] = (dict(sessions=8, seed=5, arm="B", failed="timeout"), [])
        self.assertIsNone(analyze.summarize(trials)["budget_ms"])

    def test_sample_integrity(self):
        rows = [dict(slot=i, t_ns=i*run.STEP, swap=0, events={"oom":0,"oom_kill":0},
                     free=1, charge=1, vms={"m1": {} if i%4 else {"pss":1}})
                for i in range(5)]
        analyze.validate_samples(rows, 1, {"m1"})
        for changes in (dict(slot=3), dict(swap=1), dict(vms={}), dict(t_ns=run.STEP),
                        dict(events={"oom":1,"oom_kill":0})):
            bad = rows[:]
            bad[2] = dict(rows[2], **changes)
            with self.assertRaises(ValueError):
                analyze.validate_samples(bad, 1, {"m1"})

    def test_audit_retains_unstarted_trials(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            names = [name for name, *_ in run.matrix([4], [5])]
            sources = {p: run.digest(run.BENCH/p) for p in
                       ("m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")}
            meta = dict(schema=3, levels=[4], seeds=[5], trials=names, cycles=2,
                        limit_mib=run.LIMIT, sources=sources, interval_ms=250,
                        adaptive=run.settings("F"))
            (root/"manifest.json").write_text(json.dumps(meta))
            (root/names[0]).mkdir()
            (root/names[0]/"failure.json").write_text(json.dumps(dict(error="timeout")))
            with self.assertRaisesRegex(ValueError, "unstarted trial"):
                analyze.read([root], include_failures=True)
            audit = analyze.read([root], audit=True)
            self.assertEqual(audit[0][0]["failed"], "timeout")
            self.assertEqual(sum(r.get("unstarted", False) for r,_ in audit), 2)
