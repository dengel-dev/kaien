import unittest
from main import run

FIXTURE = {'text': 'abc', 'expected_sha256': 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'}
EXPECTED = {'matches': True, 'observed_sha256': 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'}


class WorkloadTest(unittest.TestCase):
    def test_fixture(self):
        self.assertEqual(run(FIXTURE), EXPECTED)
        self.assertEqual(run(FIXTURE), EXPECTED)

    def test_invalid_input(self):
        with self.assertRaises(ValueError):
            run({})

    def test_digest_mismatch(self):
        actual = run({"text": "changed", "expected_sha256": FIXTURE["expected_sha256"]})
        self.assertFalse(actual["matches"])

    def test_limit(self):
        with self.assertRaises(ValueError):
            run({"text": "a" * 32769, "expected_sha256": FIXTURE["expected_sha256"]})


if __name__ == "__main__":
    unittest.main()
