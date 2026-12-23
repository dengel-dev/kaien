"""Check the two archived private preview runs offline. Requires cryptography."""
import json
import re
from pathlib import Path
import unittest

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

ROOT = Path(__file__).resolve().parents[1]
EVIDENCE = ROOT / "docs/media/agent-preview"
VERSION = "0.10.0"
COMMIT = "928903cfb08be6e9a17cbb3c6fc0e1bcd947a021"
PUBLIC_KEY = "e316919419cd7ca7ca788716709010d72e0ba2fa28538e170c87dda7240d6d36"


class SessionEvidence(unittest.TestCase):
    def test_walkthrough(self):
        guide = (ROOT / "docs/agent-example.md").read_text()
        self.assertIn(f"--branch v{VERSION} https://github.com/dengel-dev/kaien.git", guide)
        self.assertIn(f"Expect `{COMMIT}`", guide)
        blocks = re.findall(r"```json\n(.*?)\n```", guide, re.DOTALL)
        self.assertEqual(len(blocks), 1)
        self.assertEqual(json.loads(blocks[0]), {"source": "garden", "expected_commit": COMMIT})

    def test_sessions(self):
        requests = []
        guide = (ROOT / "docs/agent-example.md").read_text()
        for client in ("claude", "codex"):
            data = json.loads((EVIDENCE / f"{client}.json").read_text())
            self.assertEqual(data["controller_version"], f"kaien {VERSION}")
            receipt = data["receipt"]
            payload = receipt["payload"]
            self.assertEqual(receipt["signing_key_id"], PUBLIC_KEY)
            # Kaien signs the compact, sorted JSON payload (all ASCII here).
            message = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
            Ed25519PublicKey.from_public_bytes(bytes.fromhex(PUBLIC_KEY)).verify(
                bytes.fromhex(receipt["signature"]), message
            )
            self.check_session(client, data, payload)
            session = data["session"]
            self.assertIn(f"[{session['client']} {session['version']}](media/agent-preview/{client}.json)", guide)
            for key in ("commit", "image_digest", "id"):
                self.assertIn(payload[key], guide)
            requests.append(payload)
        for key in ("requester", "id", "verified_job", "approval_id"):
            self.assertNotEqual(requests[0][key], requests[1][key], key)
        self.assertEqual(requests[0]["image_digest"], requests[1]["image_digest"])

    def test_first_preview_015(self):
        evidence = ROOT / "docs/media/first-preview-015"
        commit = "1aacda7b8f7c2c62a9e0121834e94a3dab850e85"
        guide = (ROOT / "docs/first-preview.md").read_text()
        helper = (ROOT / "scripts/first-preview.sh").read_text()
        self.assertIn(commit, guide)
        self.assertIn(f"revision={commit}", helper)
        requests = []
        for name in ("checks", "claude", "codex"):
            record = json.loads((evidence / f"{name}.json").read_text())
            self.assertEqual(record["controller_version"], "0.15.0")
            observed = record["inspect"]
            receipt = observed["receipt"]
            payload = receipt["payload"]
            Ed25519PublicKey.from_public_bytes(bytes.fromhex(receipt["signing_key_id"])).verify(
                bytes.fromhex(receipt["signature"]),
                json.dumps(payload, sort_keys=True, separators=(",", ":")).encode(),
            )
            self.assertEqual(observed["status"], "requested")
            self.assertEqual(observed["commit"], commit)
            self.assertEqual(observed["checks"], dict(runtime="passed", route="passed", worker="passed"))
            for key in ("commit", "image_digest", "id", "checks", "approval_id", "verified_job"):
                self.assertEqual(observed[key], payload[key])
            self.assertEqual(payload["action"], "request")
            self.assertEqual(payload["source"], "garden")
            self.assertIsNone(payload["reviewer"])
            self.assertIsNone(observed["live_id"])
            if name == "checks":
                self.assertEqual(record["private_response"], {"revision": commit})
                self.assertGreater(record["timing_seconds"], 0)
                for role in ("api", "worker"):
                    self.assertEqual(record["container_observations"][role], dict(
                        image_id=payload["image_digest"], running=True, port_bindings=None))
            else:
                call = record["tool_call"]
                self.assertTrue(call["name"].endswith("kaien_preview_prepare"))
                self.assertEqual(call["arguments"], {"source": "garden", "expected_commit": commit})
                for key in ("id", "commit", "image_digest", "verified_job"):
                    self.assertIn(payload[key], record["client_report"])
            requests.append(payload)
        for key in ("requester", "id", "verified_job", "approval_id"):
            self.assertEqual(len({record[key] for record in requests}), 3, key)
        self.assertEqual(len({record["image_digest"] for record in requests}), 1)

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
