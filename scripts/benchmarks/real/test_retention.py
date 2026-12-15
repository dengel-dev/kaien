"""Offline regression tests for the image-only dry run."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import retention


def image(i):
    return f"sha256:{i:064x}"


def entry(i):
    return {
        "Id": image(i),
        "ParentId": image(1) if i > 1 else "",
        "Containers": 0,
        "Size": 100,
        "SharedSize": 90,
        "Labels": {"secret": "never-display"},
        "RepoTags": [],
        "RepoDigests": [],
    }


def docker():
    images = [entry(i) for i in range(1, 13)]
    images[1]["Containers"] = 1
    images[8]["Containers"] = 1
    images[9]["RepoTags"] = ["never-display:latest"]
    images[10]["RepoDigests"] = ["repo@digest"]
    containers = [
        {"Id": str(i), "ImageID": image(i), "State": state}
        for i, state in ((2, "running"), (9, "exited"))
    ]
    return {
        retention.ALL: images,
        retention.CONTAINERS: containers,
        retention.DANGLING: [r for r in images if not r["RepoTags"]],
        retention.USAGE: {"Images": images, "LayersSize": 200},
    }


def snapshot(data):
    with patch.object(retention, "_get", side_effect=data.__getitem__):
        return retention.inventory()


def evidence():
    return {
        "owned": [image(i) for i in range(1, 13) if i != 8],
        "current": [image(2)],
        "rollback": [image(3)],
        "in_flight": [image(4)],
        "preview": [image(5)],
        "pinned": [image(6)],
        "shared": [image(7)],
    }


class DryRun(unittest.TestCase):
    def test_only_owned_dangling_leaf_outputs(self):
        snap = snapshot(docker())
        original = json.dumps(snap)
        result = retention.plan(snap, **evidence())
        self.assertTrue(result["dry_run"])
        self.assertEqual(result["candidates"], [image(11), image(12)])
        self.assertEqual(result["candidate_unique_bytes"], 20)
        reasons = [
            "parent",
            "current",
            "rollback",
            "in_flight",
            "preview",
            "pinned",
            "shared",
            "unknown_owner",
            "container",
            "tagged",
        ]
        for i, reason in enumerate(reasons, 1):
            self.assertIn(reason, result["protected"][image(i)])
        self.assertEqual(original, json.dumps(snap))
        self.assertNotIn("never-display", original + json.dumps(result))

    def test_unknown_layer_sizes_never_guessed(self):
        data = docker()
        data[retention.USAGE]["Images"][-1]["SharedSize"] = -1
        snap = snapshot(data)
        self.assertIsNone(snap["images"][image(12)]["unique_bytes"])
        self.assertIsNone(retention.plan(snap, **evidence())["candidate_unique_bytes"])

    def test_multiple_digests_and_non_dangling_images_retained(self):
        data = docker()
        data[retention.DANGLING].pop()
        data[retention.ALL][-2]["RepoDigests"].append("other@digest")
        self.assertEqual(retention.plan(snapshot(data), **evidence())["candidates"], [])

    def test_missing_or_unresolved_protection(self):
        snap = snapshot(docker())
        for field in evidence():
            for value in (None, {}, "", "a", [image(30)], ["latest"]):
                with (
                    self.subTest(field=field, value=value),
                    self.assertRaises(ValueError),
                ):
                    retention.plan(snap, **{**evidence(), field: value})
        for field in ("current", "rollback"):
            with self.assertRaises(ValueError):
                retention.plan(snap, **{**evidence(), field: []})

    def test_incomplete_or_impossible_inventory(self):
        for bad in (
            {"containers": -1},
            {"parent": image(55)},
            {"dangling": 1},
            {"tags": False},
            {"unique_bytes": 500},
            {"size_bytes": -1},
        ):
            snap = snapshot(docker())
            snap["images"][image(11)].update(bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                retention.plan(snap, **evidence())

    def test_docker_read_failure_and_inconsistent_identity(self):
        for key in (retention.CONTAINERS, retention.ALL, retention.DANGLING):
            data = docker()
            if key == retention.CONTAINERS:
                data[key][0]["ImageID"] = "missing"
            elif key == retention.ALL:
                data[key].append(entry(1))
            else:
                data[key].append(entry(90))
            with self.subTest(key=key), self.assertRaises(ValueError):
                snapshot(data)
        with (
            patch.object(retention, "_get", side_effect=OSError),
            self.assertRaises(OSError),
        ):
            retention.inventory()

    def test_strict_offline_cli(self):
        with tempfile.TemporaryDirectory() as work:
            snapshot_file = Path(work) / "inventory.json"
            ledger = Path(work) / "ledger.json"
            snap = snapshot(docker())
            snapshot_file.write_text(json.dumps(snap))
            ledger.write_text(json.dumps(evidence()))
            cmd = [
                sys.executable,
                "-B",
                retention.__file__,
                "--snapshot",
                snapshot_file,
            ]
            dry = [*cmd, "--ledger", ledger]
            self.assertEqual(
                json.loads(subprocess.check_output(dry)),
                retention.plan(snap, **evidence()),
            )
            ledger.write_text(
                '{"pinned":["never-display"],' + json.dumps(evidence())[1:]
            )
            snap["images"][image(1)]["secret"] = "never-display"
            for args in (dry, cmd):
                if args is cmd:
                    snapshot_file.write_text(json.dumps(snap))
                r = subprocess.run(args, capture_output=True, check=False)
                self.assertNotEqual(r.returncode, 0)
                self.assertEqual(r.stdout, b"")
                self.assertNotIn(b"never-display", r.stderr)

    def test_only_read_only_local_socket(self):
        with (
            patch.object(retention.socket, "socket") as socket,
            patch.object(retention.http.client, "HTTPConnection") as client,
        ):
            response = client.return_value.getresponse.return_value
            response.status = 200
            response.read.return_value = b'{"LayersSize":1024}'
            self.assertEqual(retention._get(retention.USAGE), {"LayersSize": 1024})
            socket.return_value.__enter__.return_value.connect.assert_called_once_with(
                "/var/run/docker.sock"
            )
            client.return_value.request.assert_called_once_with("GET", retention.USAGE)
            response.status = 500
            with self.assertRaises(ValueError):
                retention._get(retention.USAGE)

    def test_omitted_summary_fields_require_verified_detail(self):
        data = docker()
        del data[retention.ALL][-1]["RepoTags"]
        detail = {
            "Id": image(12),
            "Parent": image(1),
            "RepoTags": ["private:latest"],
            "RepoDigests": None,
        }
        data[f"/images/{image(12)}/json"] = detail
        self.assertIn(
            "tagged",
            retention.plan(snapshot(data), **evidence())["protected"][image(12)],
        )
        detail["Id"] = image(11)
        with self.assertRaises(ValueError):
            snapshot(data)

    def test_missing_stable_identity(self):
        for field in ("RepoTags", "ParentId", "Id"):
            data = docker()
            del data[retention.ALL][-1][field]
            with self.assertRaises((KeyError, ValueError)):
                snapshot(data)
        snap = snapshot(docker())
        with self.assertRaises(ValueError):
            retention.plan(snap, **{**evidence(), "rollback": evidence()["current"]})

    def test_snapshot_changes_mid_scan(self):
        for key in (retention.ALL, retention.CONTAINERS):
            data = docker()
            visits = 0

            def changing(path, key=key, data=data):
                nonlocal visits
                if path == key:
                    visits += 1
                    if visits == 2:
                        return data[path][1:]
                return data[path]

            with (
                patch.object(retention, "_get", side_effect=changing),
                self.assertRaises(ValueError),
            ):
                retention.inventory()


if __name__ == "__main__":
    unittest.main()
