import unittest

from workflow_report import STAGES, trial


class Verification(unittest.TestCase):
    def setUp(self):
        self.rows = []
        for name, version in zip(STAGES, "01223324422", strict=True):
            self.rows.append(
                {
                    "stage": name,
                    "platform": "kaien",
                    "image": "sha256:" + version * 64,
                    "commit": version * 40,
                    "config_writes": 1,
                    "elapsed_s": 2,
                    "push_s": 1,
                    "clock": 3,
                    "health": 200,
                    "work": 503 if name == "diagnose" else 200,
                }
            )

    def test_times(self):
        data = trial("kaien", self.rows)
        self.assertEqual(data["first_s"], 5)
        self.assertEqual(data["undo_verify_s"], 4)
        self.assertEqual(data["config_writes"], 10)

    def test_reject(self):
        for index, field, value in (
            (9, "image", "sha256:" + "4" * 64),
            (10, "work", 503),
            (5, "work", 200),
            (1, "elapsed_s", 0),
            (4, "failure", "error"),
            (2, "push_s", 3),
            (6, "commit", "3" * 40),
        ):
            rows = [row.copy() for row in self.rows]
            rows[index][field] = value
            with self.assertRaises(ValueError):
                trial("kaien", rows)
        with self.assertRaises(ValueError):
            trial("kaien", self.rows[:-1])
