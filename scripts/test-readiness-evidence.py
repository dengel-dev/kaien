#!/usr/bin/env python3
"""Offline synthetic tests; these never count as operator recovery evidence."""
import copy
import hashlib
import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("readiness_evidence", Path(__file__).with_name("check-readiness-evidence.py"))
evidence = importlib.util.module_from_spec(spec)
spec.loader.exec_module(evidence)


class LedgerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "proof.txt").write_text("synthetic fixture only\n")
        self.ref = {"path": "proof.txt", "sha256": hashlib.sha256((self.root / "proof.txt").read_bytes()).hexdigest()}
        checks = {name: {"status": "pass", "evidence": [self.ref]} for name in evidence.RECOVERY_CHECKS}
        self.ledger = {
            "schema_version": 1, "proposal": "0.22", "previous_version": "0.21.0", "candidate_version": "0.22.0",
            "support_window": ["0.21", "0.22"], "deprecations": [],
            "candidate_sha256": "a" * 64, "reviewed_at": "2026-12-26T00:00:00Z",
            "audits": [{"id": name, "owner": "owner", "status": "pass", "evidence": [self.ref]} for name in evidence.AUDITS],
            "operators": [{"id": f"operator-{n}", "kind": "human", "independent": True,
                           "source_host": f"source-{n}", "restore_host": f"restore-{n}",
                           "candidate_sha256": "a" * 64, "checks": copy.deepcopy(checks)} for n in (1, 2)]}

        for operator in self.ledger["operators"]:
            report = self.root / (operator["id"] + ".txt")
            report.write_text("synthetic run for " + operator["id"])
            operator["checks"]["downtime"]["evidence"] = [
                {"path": report.name, "sha256": hashlib.sha256(report.read_bytes()).hexdigest()}]

    def test_shared_report_cannot_count_twice(self):
        first, second = self.ledger["operators"]
        second["checks"] = copy.deepcopy(first["checks"])
        self.assertFalse(evidence.validate(self.ledger, self.root))

    def test_invalid_host_alias(self):
        for alias in (True, " ", " host "):
            self.ledger["operators"][1]["restore_host"] = alias
            with self.assertRaises(ValueError):
                evidence.validate(self.ledger, self.root)

    def test_symlink_parent_is_rejected(self):
        (self.root / "artifacts").symlink_to(self.root, target_is_directory=True)
        self.ref["path"] = "artifacts/proof.txt"
        with self.assertRaises(ValueError):
            evidence.validate(self.ledger, self.root)

    def test_complete_structure(self):
        self.assertTrue(evidence.validate(self.ledger, self.root))

    def test_automation_and_unrun_checks_do_not_supply_human_proof(self):
        self.ledger["operators"][0]["kind"] = "automation"
        self.assertFalse(evidence.validate(self.ledger, self.root))
        self.ledger["operators"][0]["kind"] = "human"
        self.ledger["operators"][1]["checks"]["write_then_read"] = {"status": "not_run"}
        self.assertFalse(evidence.validate(self.ledger, self.root))

    def test_shared_hosts_are_not_independent(self):
        self.ledger["operators"][1]["restore_host"] = "source-1"
        self.assertFalse(evidence.validate(self.ledger, self.root))

    def test_unresolved_audit_blocks(self):
        self.ledger["audits"][0]["status"] = "fail"
        self.assertFalse(evidence.validate(self.ledger, self.root))

    def test_deferral_requires_independent_review_expiry_and_no_blocker(self):
        audit = self.ledger["audits"][0]
        audit.update(status="deferred", reviewer="reviewer", reason="bounded remaining work",
                     expires_at="2027-01-01T00:00:00Z", release_blocker=False)
        self.assertTrue(evidence.validate(self.ledger, self.root))
        for change in ({"expires_at": "2026-01-01T00:00:00Z"}, {"release_blocker": True}, {"reviewer": "owner"}):
            bad = copy.deepcopy(self.ledger)
            bad["audits"][0].update(change)
            with self.assertRaises(ValueError):
                evidence.validate(bad, self.root)

    def test_missing_duplicate_issue_and_candidate_mismatch_rejected(self):
        for mutate in (lambda d: d["audits"].pop(),
                       lambda d: d["audits"][0].update(id=evidence.AUDITS[1]),
                       lambda d: d["operators"][0].update(candidate_sha256="b" * 64)):
            bad = copy.deepcopy(self.ledger)
            mutate(bad)
            with self.assertRaises(ValueError):
                evidence.validate(bad, self.root)

    def test_support_window_and_deprecation_boundary(self):
        self.ledger["deprecations"] = [{"surface": "synthetic", "replacement": "replacement",
            "announced_minor": "0.22", "removal_minor": "0.24", "evidence": [self.ref]}]
        self.assertTrue(evidence.validate(self.ledger, self.root))
        self.ledger["deprecations"][0]["removal_minor"] = "0.23"
        with self.assertRaises(ValueError):
            evidence.validate(self.ledger, self.root)
        self.ledger["deprecations"] = []
        self.ledger["support_window"] = ["0.20", "0.22"]
        with self.assertRaises(ValueError):
            evidence.validate(self.ledger, self.root)

    def test_artifact_tampering_and_path_escape_rejected(self):
        for ref in ({"path": "proof.txt", "sha256": "b" * 64},
                    {"path": "../proof.txt", "sha256": self.ref["sha256"]}):
            with self.assertRaises(ValueError):
                evidence.evidence(self.root, [ref])
        (self.root / "link.txt").symlink_to(self.root / "proof.txt")
        with self.assertRaises(ValueError):
            evidence.evidence(self.root, [{**self.ref, "path": "link.txt"}])


if __name__ == "__main__":
    unittest.main()
