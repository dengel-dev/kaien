import unittest

from main import run


class ExampleTest(unittest.TestCase):
    def test_repeat(self):
        value = {"text": "  Login ERROR  "}
        expected = {"text": "login error", "category": "bug"}
        self.assertEqual(run(value), expected)
        self.assertEqual(run(value), expected)

    def test_idea(self):
        self.assertEqual(run({"text": "Dark mode"})["category"], "idea")

    def test_invalid(self):
        for value in [None, {}, {"text": 1}, {"text": " "}]:
            with self.assertRaises(ValueError):
                run(value)


if __name__ == "__main__":
    unittest.main()
