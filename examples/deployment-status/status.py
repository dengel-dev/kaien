#!/usr/bin/env python3
"""Read a trusted Kaien publication and deliver an allowlisted local observation."""
import argparse
import json
import re
import sqlite3
import subprocess
import sys
import uuid
from pathlib import Path


class Unavailable(Exception):
    pass


def require(condition):
    if not condition:
        raise Unavailable("deployment evidence incomplete or inconsistent")


def full_id(value):
    return isinstance(value, str) and str(uuid.UUID(value)) == value


def commit(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{40}", value) is not None


def publication_snapshot(read, alias):
    control = read("publication", alias, "status")
    sources = read("deploy", "--list-sources", "--view", "developer")
    matching = [item for item in sources.get("sources", []) if item.get("name") == alias]
    require(len(matching) == 1)
    publication = matching[0].get("publication", {})
    allowed = {"watching", "unchanged", "review_required"}
    require(control.get("state") in allowed and control.get("drained") is True)
    require(control["state"] == publication.get("state"))
    require(full_id(control.get("deployment_id")))
    require(control["deployment_id"] == publication.get("receipt_id"))
    require(commit(publication.get("serving_commit")))
    return publication


def collect(read, alias):
    publication = publication_snapshot(read, alias)
    before = read("apps", "status", alias)
    app_id = before.get("id")
    receipt_id = publication.get("receipt_id")
    serving = publication.get("serving_commit")
    require(full_id(app_id) and full_id(receipt_id) and commit(serving))
    running = before.get("status", {})
    containers = running.get("container_ids")
    require(running.get("state") == "Running" and running.get("health") == "Healthy")
    require(isinstance(containers, list) and bool(containers))
    deployments = read("apps", "deployments", alias)
    matching = [item for item in deployments if item.get("id") == receipt_id]
    require(len(matching) == 1)
    deployment = matching[0]
    require(deployment.get("app_id") == app_id and deployment.get("status") == "Success")
    require(sorted(deployment.get("new_containers", [])) == sorted(containers))
    receipts = read("apps", "receipts", alias)
    matching = [item for item in receipts if item.get("id") == receipt_id]
    require(len(matching) == 1)
    receipt = matching[0]
    require(receipt.get("app_id") == app_id and receipt.get("commit") == serving)
    digest = receipt.get("image_digest")
    require(isinstance(digest, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", digest))
    proof = read("apps", "verify-receipt", alias, receipt_id)
    require(proof.get("receipt_id") == receipt_id and proof.get("verified") is True)
    # Recheck both identities after verifying; a transition can invalidate the snapshot.
    after = read("apps", "status", alias)
    current = publication_snapshot(read, alias)
    require(after.get("id") == app_id and after.get("status") == running)
    require(current == publication)
    return {
        "schema": "kaien.deployment-status.v1",
        "app_id": app_id,
        "receipt_id": receipt_id,
        "serving_commit": serving,
        "image_digest": digest,
        "verification": "verified",
    }


def receive(database, event):
    """Persist an immutable observation keyed by app and receipt; duplicates are safe."""
    require(set(event) == {"schema", "app_id", "receipt_id", "serving_commit",
                           "image_digest", "verification"})
    require(event["schema"] == "kaien.deployment-status.v1")
    require(full_id(event["app_id"]) and full_id(event["receipt_id"]))
    require(commit(event["serving_commit"]) and event["verification"] == "verified")
    require(isinstance(event["image_digest"], str)
            and re.fullmatch(r"sha256:[0-9a-f]{64}", event["image_digest"]))
    payload = json.dumps(event, sort_keys=True)
    with sqlite3.connect(database) as db:
        db.execute("CREATE TABLE IF NOT EXISTS observations "
                   "(app_id TEXT, receipt_id TEXT, event TEXT, PRIMARY KEY(app_id, receipt_id))")
        cursor = db.execute("INSERT OR IGNORE INTO observations VALUES (?, ?, ?)",
                            (event["app_id"], event["receipt_id"], payload))
        prior = db.execute("SELECT event FROM observations WHERE app_id=? AND receipt_id=?",
                           (event["app_id"], event["receipt_id"])).fetchone()
        require(prior[0] == payload)
        return cursor.rowcount == 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("alias", help="trusted publication alias and app name")
    parser.add_argument("--operator-dir", type=Path, required=True,
                        help="trusted directory containing kaien.toml")
    parser.add_argument("--database", type=Path, required=True)
    args = parser.parse_args()
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", args.alias))
    directory = args.operator_dir.resolve(strict=True)
    config = directory / "kaien.toml"
    require(config.is_file())

    def read(*command):
        arguments = ["kaien", *command]
        if command[0] in {"publication", "deploy"}:
            arguments.extend(["--config", str(config)])
        process = subprocess.run(arguments, cwd=directory, capture_output=True,
                                 timeout=30, check=True)
        return json.loads(process.stdout)

    event = collect(read, args.alias)
    inserted = receive(args.database, event)
    print(json.dumps({"result": "recorded" if inserted else "duplicate", **event}))


if __name__ == "__main__":
    try:
        main()
    except (Unavailable, ValueError, TypeError, KeyError, AttributeError,
            OSError, subprocess.SubprocessError, sqlite3.Error):
        print("Deployment status unavailable; no verified observation reported.", file=sys.stderr)
        sys.exit(1)
