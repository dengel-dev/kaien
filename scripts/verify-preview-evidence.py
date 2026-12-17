"""Check the two archived private preview runs offline. Requires cryptography."""
import json
from pathlib import Path
import unittest

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

ROOT = Path(__file__).resolve().parents[1]
EVIDENCE = ROOT / "docs/media/agent-preview"
COMMIT = "1488aea3b35c6ba3f6d35236a067f6faae5a3805"
PUBLIC_KEY = "24185b8ff72baad263322d77ec1dac3e88d03d070861a6366a945692cbf66417"


class SessionEvidence(unittest.TestCase):
    def test_sessions(self):
        requests = []
        guide = (ROOT / "docs/agent-example.md").read_text()
        for client in ("claude", "codex"):
            data = json.loads((EVIDENCE / f"{client}.json").read_text())
            receipt = data["receipt"]
            payload = receipt["payload"]
            self.assertEqual(receipt["signing_key_id"], PUBLIC_KEY)
            # Kaien signs the compact, sorted JSON payload (all ASCII here).
            message = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
            Ed25519PublicKey.from_public_bytes(bytes.fromhex(PUBLIC_KEY)).verify(
                bytes.fromhex(receipt["signature"]), message
            )
            self.check_session(client, data, payload)
            for key in ("commit", "image_digest", "id"):
                self.assertIn(payload[key], guide)
            requests.append(payload)
        for key in ("requester", "id", "verified_job", "approval_id"):
            self.assertNotEqual(requests[0][key], requests[1][key], key)
        self.assertEqual(requests[0]["image_digest"], requests[1]["image_digest"])

    def check_session(self, client, data, payload):
        session = data["session"]
        call = session["tool_use"]
        self.assertEqual(session["exit"], 0)
        if client == "claude":
            self.assertEqual(call["name"], "mcp__kaien__kaien_preview_prepare")
            args = call["input"]
        else:
            self.assertEqual(call["server"], "kaien")
            self.assertEqual(call["tool"], "kaien_preview_prepare")
            self.assertEqual(call["status"], "completed")
            args = call["arguments"]
        self.assertEqual(args, {"source": "garden", "expected_commit": COMMIT})
        self.assertEqual(payload["source"], args["source"])
        self.assertEqual(payload["commit"], COMMIT)
        self.assertEqual(payload["action"], "request")
        self.assertEqual(payload["environment"], "staging")
        self.assertIsNone(payload["reviewer"])
        self.assertIsNone(payload["previous_live_id"])
        self.assertEqual(payload["checks"], dict(runtime="passed", route="passed", worker="passed"))

        observed = data["inspect"]
        self.assertEqual(observed["status"], "requested")
        self.assertIsNone(observed["live_id"])
        self.assertIsNone(observed["live_commit"])
        self.assertEqual([e["action"] for e in observed["events"]],
                         ["building", "staged", "verified", "requested"])
        for event in observed["events"]:
            self.assertEqual(event["actor"], payload["requester"])
        report = "\n".join(session["report_excerpts"])
        self.assertIn(observed["status"], report)
        for label in ("Runtime match", "API revision", "Worker job"):
            self.assertTrue(any(label in line and "passed" in line
                                for line in session["report_excerpts"]), label)
        self.assertEqual(observed["checks"], payload["checks"])
        for key in ("commit", "id", "image_digest", "verified_job"):
            self.assertEqual(observed[key], payload[key])
            self.assertIn(payload[key], report)
        for role in ("api", "worker"):
            self.assertEqual(data["containers"][role], dict(
                image=payload["image_digest"], running=True, port_bindings=None))
        self.assertEqual(data["api_version"], {"revision": COMMIT})
        self.assertEqual(data["worker_result"], dict(
            revision=COMMIT, job=payload["verified_job"], processed=True))
        cleanup = data["cleanup"]
        self.assertEqual(cleanup["event"]["action"], "destroyed")
        self.assertEqual(cleanup["event"]["actor"], "operator")
        self.assertEqual(cleanup["previews"], [])
        self.assertIsNone(cleanup["live_id"])
        self.assertEqual(cleanup["revoked_token_http_status"], 401)


if __name__ == "__main__":
    unittest.main()
