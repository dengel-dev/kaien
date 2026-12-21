import unittest
from main import run

FIXTURE = {'runs': [{'id': 'run-1', 'status': 'succeeded'}, {'id': 'run-2', 'status': 'failed'}, {'id': 'run-3', 'status': 'pending'}]}
EXPECTED = {'failed': 1, 'pending': 1, 'succeeded': 1, 'total': 3}


class WorkloadTest(unittest.TestCase):
    def test_fixture(self):
        self.assertEqual(run(FIXTURE), EXPECTED)
        self.assertEqual(run(FIXTURE), EXPECTED)

    def test_invalid_input(self):
        with self.assertRaises(ValueError):
            run({})

    def test_duplicate_run(self):
        with self.assertRaises(ValueError):
            run({"runs": [FIXTURE["runs"][0], FIXTURE["runs"][0]]})

    def test_unknown_status(self):
        with self.assertRaises(ValueError):
            run({"runs": [{"id": "run-4", "status": "unknown"}]})


if __name__ == "__main__":
    unittest.main()
