"""Deterministic schedule and arithmetic checks. No root or KVM needed."""
import tomllib
import unittest
from analyze import weighted, quantile
from run import CONFIG, schedule


class ScheduleTests(unittest.TestCase):
    def test_open_loop(self):
        trace = tomllib.loads(CONFIG.read_text())["trace"]
        plan = schedule(trace, 5, 0, 2)
        self.assertEqual(plan, schedule(trace, 5, 0, 2))
        self.assertEqual(len(plan), 20)
        self.assertEqual([p["tool"] for p in plan[:10]], trace["tools"])
        self.assertEqual([p["at_ms"]-plan[0]["at_ms"] for p in plan[:10]],
                         [1000*x for x in trace["offset_s"]])
        self.assertEqual(plan[10]["at_ms"] - plan[0]["at_ms"], 60000)
        self.assertEqual(plan[0]["value"], plan[3]["value"])
        self.assertNotEqual(plan[0]["value"],plan[9]["value"])
        self.assertNotEqual(plan[0]["value"],schedule(trace,5,1,1)[0]["value"])

    def test_clipped_interval(self):
        rows = [dict(t_ns=n*1000000, amount=k) for n,k in
                [(1,200),(250,100),(800,400),(1000,0)]]
        self.assertAlmostEqual(weighted(rows,"amount",0,1),185)
        self.assertAlmostEqual(weighted(rows,"amount",.2,.4),125)
        self.assertRaises(ValueError, weighted, rows, "amount",0,2)
        self.assertRaises(ValueError, weighted, rows+rows, "amount",0,1)
        self.assertEqual(quantile(list(range(1,41)),.95),38)

    def test_missing_observations(self):
        rows = [dict(t_ns=n*1000000, amount=1) for n in (0,1000,1250)]
        self.assertRaises(ValueError, weighted, rows, "amount",0,1)


if __name__ == "__main__":
    unittest.main()
