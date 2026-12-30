import math
import unittest

from totals import total


class Totals(unittest.TestCase):
    def test_ignores_negative_values(self):
        self.assertEqual(total([40, -1, math.isqrt(4)]), 42)
