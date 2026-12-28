import unittest

from audit_live import check_ticks


class StreamTests(unittest.TestCase):
    def test_progress_with_repeated_block(self):
        self.assertEqual(check_ticks([{"block": n, "lag_secs": 5} for n in (1, 1, 2)]), [])

    def test_missing_stalled_and_regressing_streams(self):
        for blocks in ([], [1], [1, None], [1, 1], [1, 3, 2]):
            with self.subTest(blocks=blocks):
                self.assertTrue(check_ticks([{"block": n, "lag_secs": 5} for n in blocks]))

    def test_missing_or_stale_lag_even_if_recovered(self):
        for lag in (None, 30, 60):
            with self.subTest(lag=lag):
                self.assertTrue(check_ticks([{"block": 1, "lag_secs": lag}, {"block": 2, "lag_secs": 2}]))
