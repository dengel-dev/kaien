import unittest
from main import run

FIXTURE = {'allowed_actions': ['read', 'summarize'], 'proposed_actions': ['read', 'publish', 'summarize']}
EXPECTED = {'allowed': False, 'denied_actions': ['publish']}


class WorkloadTest(unittest.TestCase):
    def test_fixture(self):
        self.assertEqual(run(FIXTURE), EXPECTED)
        self.assertEqual(run(FIXTURE), EXPECTED)

    def test_invalid_input(self):
        with self.assertRaises(ValueError):
            run({})

    def test_all_allowed(self):
        self.assertEqual(run({"allowed_actions": ["read"], "proposed_actions": ["read"]}),
                         {"allowed": True, "denied_actions": []})

    def test_malformed_action(self):
        with self.assertRaises(ValueError):
            run({"allowed_actions": ["read"], "proposed_actions": ["read; publish"]})


if __name__ == "__main__":
    unittest.main()
