#!/usr/bin/env python3
"""Validate a private 0.22 review ledger; never execute or certify recovery.

Evidence paths are relative to the ledger. Checks establish ledger completeness
and artifact integrity only. Humans still review authenticity and independence.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re

AUDITS = tuple(f"NMA-{n}" for n in (1235, 1236, 1237, 1238, 1239, 1240, 1242, 1243, 1244))
RECOVERY_CHECKS = (
    "release_identity", "fresh_install", "baseline_upgrade", "encrypted_controller_restore",
    "separate_workload_restore", "both_https_names", "receipt_signatures", "data_checksum",
    "write_then_read", "controller_downgrade_snapshot", "scheduler_isolation", "downtime",
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def evidence(root, refs):
    require(isinstance(refs, list) and bool(refs), "missing evidence")
    for ref in refs:
        require(isinstance(ref, dict), "invalid evidence reference")
        name, digest = ref.get("path"), ref.get("sha256")
        require(isinstance(name, str) and name and not Path(name).is_absolute(), "relative artifact path required")
        relative = Path(name)
        require(".." not in relative.parts and not any((root / parent).is_symlink() for parent in relative.parents),
                "artifact must not traverse symlinks or parent directories")
        path = root / relative
        require(not path.is_symlink() and path.resolve().is_relative_to(root.resolve()) and path.is_file(),
                "artifact must be a regular file inside the ledger directory")
        require(isinstance(digest, str) and re.fullmatch(r"[a-f0-9]{64}", digest), "invalid artifact digest")
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, "artifact digest mismatch")


def timestamp(value):
    from datetime import datetime
    require(isinstance(value, str) and value.endswith("Z"), "UTC timestamp required")
    return datetime.fromisoformat(value[:-1] + "+00:00")


def validate(ledger, root):
    require(ledger.get("schema_version") == 1, "unsupported ledger schema")
    require(ledger.get("proposal") == "0.22", "expected 0.22 proposal")
    require(ledger.get("previous_version") == "0.21.0" and ledger.get("candidate_version") == "0.22.0",
            "expected 0.21.0 -> 0.22.0")
    require(isinstance(ledger.get("candidate_sha256"), str) and
            re.fullmatch(r"[a-f0-9]{64}", ledger["candidate_sha256"]), "candidate digest required")
    require(ledger.get("support_window") == ["0.21", "0.22"], "expected proposed current and previous minor window")
    deprecations = ledger.get("deprecations")
    require(isinstance(deprecations, list), "explicit deprecation inventory required (empty if none)")
    for change in deprecations:
        require(bool(change.get("surface")) and bool(change.get("replacement")), "deprecation replacement required")
        versions = []
        for field in ("announced_minor", "removal_minor"):
            version = change.get(field)
            require(isinstance(version, str) and re.fullmatch(r"0\.[0-9]+", version), "expected 0.N minor")
            versions.append(int(version.split(".")[1]))
        require(versions[1] >= versions[0] + 2, "old interface must remain through subsequent minor")
        evidence(root, change.get("evidence"))
    reviewed = timestamp(ledger.get("reviewed_at"))
    audits = ledger.get("audits", [])
    require(isinstance(audits, list) and len(audits) == len(AUDITS) and
            {item.get("id") for item in audits} == set(AUDITS), "all audit issues required exactly once")
    for audit in audits:
        require(audit.get("status") in ("pass", "fail", "not_run", "deferred"), "invalid audit status")
        require(bool(audit.get("owner")), "audit owner required")
        if audit["status"] == "deferred":
            require(audit.get("reviewer") and audit["reviewer"] != audit["owner"], "independent deferral reviewer required")
            require(bool(audit.get("reason")) and audit.get("release_blocker") is False,
                    "blockers cannot be deferred")
            require(timestamp(audit.get("expires_at")) > reviewed, "deferral expired at review")
            evidence(root, audit.get("evidence"))
        elif audit["status"] == "pass":
            evidence(root, audit.get("evidence"))
    operators = ledger.get("operators", [])
    require(isinstance(operators, list), "operators must be a list")
    complete = []
    for operator in operators:
        require(isinstance(operator.get("id"), str) and bool(operator["id"]), "operator alias required")
        require(operator.get("kind") in ("human", "automation"), "operator kind required")
        checks = operator.get("checks", {})
        require(set(checks) == set(RECOVERY_CHECKS), "all recovery checks required")
        for check in checks.values():
            require(check.get("status") in ("pass", "fail", "not_run"), "invalid recovery status")
            if check["status"] == "pass":
                evidence(root, check.get("evidence"))
        if operator["kind"] == "human" and all(c["status"] == "pass" for c in checks.values()):
            require(operator.get("independent") is True, "human independence declaration required")
            for field in ("source_host", "restore_host"):
                alias = operator.get(field)
                require(isinstance(alias, str) and alias and alias == alias.strip(), "host alias required")
            require(operator["source_host"] != operator["restore_host"], "separate restore host required")
            require(operator.get("candidate_sha256") == ledger["candidate_sha256"], "operator candidate mismatch")
            # Shared baseline files are fine. Each run also needs its own report.
            digests = {ref["sha256"] for check in checks.values() for ref in check["evidence"]}
            complete.append((operator, digests))
    require(len({o["id"] for o in operators}) == len(operators), "duplicate operator alias")
    # Hosts must also be disjoint across the two runs, not merely within each.
    independent_pair = any(
        {a["source_host"], a["restore_host"]}.isdisjoint({b["source_host"], b["restore_host"]})
        and bool(left - right) and bool(right - left)
        for i, (a, left) in enumerate(complete) for b, right in complete[i + 1:]
    )
    blockers = sum(a["status"] in ("fail", "not_run") for a in audits)
    return independent_pair and blockers == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ledger", type=Path)
    parser.add_argument("--require-complete", action="store_true", help="fail if audit or human recovery evidence is incomplete")
    args = parser.parse_args()
    try:
        complete = validate(json.loads(args.ledger.read_text()), args.ledger.parent)
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as error:
        # Do not print private ledger contents or paths from exception messages.
        parser.exit(1, f"FAIL readiness evidence ledger ({type(error).__name__})\n")
    print(("COMPLETE" if complete else "INCOMPLETE") +
          " ledger structure and artifact hashes; independent review of live evidence still required")
    if args.require_complete and not complete:
        parser.exit(1)


if __name__ == "__main__":
    main()
