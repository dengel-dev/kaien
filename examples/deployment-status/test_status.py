import copy
import tempfile
import unittest
from pathlib import Path
from status import collect, receive, Unavailable

APP = "11111111-1111-4111-8111-111111111111"
RECEIPT = "22222222-2222-4222-8222-222222222222"
SHA = "a" * 40
DIGEST = "sha256:" + "b" * 64


class ExampleTest(unittest.TestCase):
    def setUp(self):
        self.data = {
            ("publication", "demo", "status"): {
                "state": "unchanged", "deployment_id": RECEIPT, "drained": True},
            ("deploy", "--list-sources", "--view", "developer"): {
                "sources": [{"name": "demo", "publication": {
                    "state": "unchanged", "commit": "c" * 40,
                    "serving_commit": SHA, "receipt_id": RECEIPT}}]},
            ("apps", "status", "demo"): {
                "id": APP, "status": {"state": "Running", "health": "Healthy",
                                     "container_ids": ["one"]},
                "source": {"url": "https://secret@example.invalid"}},
            ("apps", "deployments", "demo"): [
                {"id": RECEIPT, "app_id": APP, "status": "Success",
                 "new_containers": ["one"], "log": "secret"}],
            ("apps", "receipts", "demo"): [
                {"id": RECEIPT, "app_id": APP, "commit": SHA,
                 "image_digest": DIGEST, "source": "secret"}],
            ("apps", "verify-receipt", "demo", RECEIPT): {
                "receipt_id": RECEIPT, "verified": True},
        }

    def read(self, *args):
        return copy.deepcopy(self.data[args])

    def test_exact_serving_commit_and_duplicate(self):
        event = collect(self.read, "demo")
        self.assertEqual(event["serving_commit"], SHA)
        self.assertNotIn("secret", str(event))
        with tempfile.TemporaryDirectory() as directory:
            database = Path(directory) / "observations.db"
            self.assertTrue(receive(database, event))
            self.assertFalse(receive(database, event))
            with self.assertRaises(Unavailable):
                receive(database, {**event, "serving_commit": "f" * 40})

    def test_missing_receipt(self):
        self.data[("apps", "receipts", "demo")] = []
        with self.assertRaises(Unavailable):
            collect(self.read, "demo")

    def test_invalid_signature(self):
        self.data[("apps", "verify-receipt", "demo", RECEIPT)]["verified"] = False
        with self.assertRaises(Unavailable):
            collect(self.read, "demo")

    def test_mismatched_runtime(self):
        self.data[("apps", "deployments", "demo")][0]["new_containers"] = ["other"]
        with self.assertRaises(Unavailable):
            collect(self.read, "demo")

    def test_publication_control_must_match_detailed_receipt(self):
        self.data[("publication", "demo", "status")]["deployment_id"] = APP
        with self.assertRaises(Unavailable):
            collect(self.read, "demo")

    def test_undrained_publication(self):
        self.data[("publication", "demo", "status")]["drained"] = False
        with self.assertRaises(Unavailable):
            collect(self.read, "demo")

    def test_racing_publication(self):
        def read(*args):
            result = self.read(*args)
            if args[0] == "deploy":
                self.data[args]["sources"][0]["publication"]["serving_commit"] = "d" * 40
            return result
        with self.assertRaises(Unavailable):
            collect(read, "demo")


if __name__ == "__main__":
    unittest.main()
