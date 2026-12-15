"""Regression cases for the disposable retention drill. No Docker required."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.request import urlopen

import churn


def image(i):
    return f"sha256:{i:064x}"


class Churn(unittest.TestCase):
    def test_api_executes_vendored_price_and_edited_catalog(self):
        for trial in (0, 4, 5, 29):
            with self.subTest(trial=trial), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                churn.sources(root, trial, b"demo", churn.PYTHON)
                (root / "app" / "revision").write_text("a" * 40)
                (root / "dep").rename(root / "app" / "pricing")
                server = (root / "app" / "server.py").read_text()
                # Run the actual handler on an ephemeral loopback port.
                server = server.replace('("0.0.0.0", 80)', '("127.0.0.1", 0)').replace(
                    "server.serve_forever",
                    "print(server.server_port, flush=True)\n    server.serve_forever",
                )
                with subprocess.Popen(
                    [sys.executable, "-B", "-c", server],
                    cwd=root / "app",
                    text=True,
                    stdout=subprocess.PIPE,
                ) as child:
                    try:
                        base = "http://127.0.0.1:" + child.stdout.readline().strip()
                        with urlopen(base + "/", timeout=3) as reply:
                            self.assertEqual(reply.read(), b"demo")
                        with urlopen(base + "/quote", timeout=3) as reply:
                            self.assertEqual(
                                json.load(reply), churn.expected(trial, "a" * 40)
                            )
                        child.terminate()
                        self.assertEqual(child.wait(timeout=3), 0)
                    finally:
                        if child.poll() is None:
                            child.kill()

    def test_dependency_changes_only_every_fifth_commit(self):
        rows = [churn.expected(i, "a" * 40) for i in range(30)]
        self.assertEqual(len({r["catalog"] for r in rows}), 30)
        self.assertEqual(len({r["rates"] for r in rows}), 6)
        for i, r in enumerate(rows):
            self.assertEqual(r["package"], 1 + i // 5)
            self.assertEqual(r["rates"], rows[5 * (i // 5)]["rates"])

    def test_missing_ownership_is_not_permission(self):
        inputs = churn.protections([image(i) for i in range(30)])
        self.assertEqual(inputs["current"], [image(29)])
        self.assertEqual(inputs["rollback"], [image(churn.ROLLBACK)])
        self.assertNotIn(image(churn.UNATTRIBUTED), inputs["owned"])
        with self.assertRaises(RuntimeError):
            churn.protections([image(1)] * 30)

    def test_deletion_must_be_guarded_and_exact(self):
        with (
            patch.object(churn, "guard", side_effect=RuntimeError),
            patch.object(churn.g, "docker") as docker,
        ):
            with self.assertRaises(RuntimeError):
                churn.discard(image(1), "session")
            docker.assert_not_called()
        with patch.object(churn, "guard"), patch.object(churn.g, "docker") as docker:
            for bad in ["old:tag", "sha256:abc", "--force"]:
                with self.assertRaises(RuntimeError):
                    churn.discard(bad, "session")
            docker.assert_not_called()
            docker.return_value = "different-session"
            with self.assertRaises(RuntimeError):
                churn.discard(image(1), "session")
            self.assertEqual(docker.call_count, 1)
            docker.return_value = "session"
            churn.discard(image(1), "session")
            docker.assert_called_with("image", "rm", "--no-prune", image(1))

    def test_reject_incomplete_evidence(self):
        with self.assertRaises(RuntimeError):
            churn.validate([])
        with self.assertRaises(RuntimeError):
            churn.validate([{"kind": "complete", "platform": "kaien"}])

    def test_replay_validates_cleanup_and_ancestry(self):
        def event(kind, **values):
            return {"platform": "kaien", "kind": kind, **values}

        def snap(data):
            images = {}
            for i, (parent, active) in data.items():
                dangling = i < 29
                images[image(i)] = {
                    "size_bytes": 10,
                    "shared_bytes": 5,
                    "unique_bytes": 5,
                    "containers": active,
                    "parent": image(parent) if parent else None,
                    "tags": int(not dangling),
                    "digests": 0,
                    "dangling": dangling,
                }
            return {"images": images, "layer_bytes": 20 * len(images)}

        def release(i, previous, phase=None):
            sha = f"{i:040x}"
            v = i % 3 + 1
            return event(
                "replay" if phase else "build",
                phase=phase,
                trial=i,
                image=image(i),
                commit=sha,
                app_layer=image(i + 200),
                dependency_layer=image(300 + i // 5),
                deploy={
                    "revision": v,
                    "previous": previous,
                    "image": image(i),
                    "runtime": image(i),
                    "probes": [
                        {"t": j, "code": 200, "revision": v} for j in range(1, 6)
                    ],
                    "first": 1,
                    "ready": 5,
                    "terminal": 6,
                },
                quote=churn.expected(i, sha),
            )

        storage = {
            "registry_bytes": 41,
            "log_bytes": 0,
            "other_volume_bytes": 0,
            "disk_used_bytes": 50,
        }
        initial = {100: (None, 0), 101: (None, 1)}
        current = {
            **initial,
            102: (100, 0),
            **{i: (102, int(i == 29)) for i in range(30)},
        }
        ledger = churn.protections([image(i) for i in range(30)])
        plan = churn.plan(snap(current), **ledger)
        removed = plan["candidates"]
        remaining = {k: v for k, v in current.items() if image(k) not in removed}
        rows = [
            event("baseline", snapshot=snap(initial), storage=storage, base=image(100)),
            *[release(i, (i - 1) % 3 + 1 if i else None) for i in range(30)],
            release(churn.ROLLBACK, 3, "before"),
            release(29, 1, "before"),
            event(
                "dry_run",
                ledger=ledger,
                snapshot=snap(current),
                plan=plan,
                storage=storage,
            ),
            event(
                "cleanup", snapshot=snap(remaining), storage=storage, removed=removed
            ),
            release(churn.ROLLBACK, 3, "after"),
            release(29, 1, "after"),
            event("complete", snapshot=snap(remaining), storage=storage),
        ]
        summary = churn.validate(rows)
        self.assertEqual(summary["builder_intermediate_ids"], 1)
        self.assertEqual(summary["removed"], 23)
        self.assertTrue(summary["retained_unattributed"])
        for idx, key, wrong in [
            (35, "phase", "before"),
            (34, "removed", removed + [image(20)]),
            (37, "snapshot", snap(current)),
            (1, "dependency_layer", image(399)),
        ]:
            bad = rows.copy()
            bad[idx] = {**bad[idx], key: wrong}
            with self.assertRaises(RuntimeError):
                churn.validate(bad)

    def test_per_change_proof_rejects_stale_sha_and_image(self):
        trial = 1
        row = {
            "trial": trial,
            "commit": "a" * 40,
            "image": image(1),
            "quote": churn.expected(trial, "a" * 40),
            "deploy": {
                "previous": 1,
                "revision": 2,
                "first": 1,
                "ready": 5,
                "terminal": 6,
                "image": image(1),
                "runtime": image(1),
                "probes": [{"t": i, "code": 200, "revision": 2} for i in range(1, 6)],
            },
        }
        self.assertEqual(churn.check_change(row, 1), 0)
        for key, bad in [("image", image(2)), ("commit", "b" * 40), ("trial", 2)]:
            with self.assertRaises(RuntimeError):
                churn.check_change({**row, key: bad}, 1)


if __name__ == "__main__":
    unittest.main()
