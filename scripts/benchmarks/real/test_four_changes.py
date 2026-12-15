"""Contract checks for the matched external deployment workload."""

import io
import json
import unittest
from concurrent.futures import Future
from contextlib import ExitStack
from types import SimpleNamespace
from unittest.mock import patch

import four_changes as f


def window(previous, revision):
    counts = {str(previous): 0, str(revision): 7988}
    return {
        "rate": 4000,
        "valid": 7988,
        "scheduled": 8000,
        "missed": 5,
        "errors": 12,
        "paced": {"revisions": counts},
    }


def release(previous, revision, image):
    return {
        "revision": revision,
        "previous": previous,
        "image": image,
        "runtime": image,
        "first": 1,
        "terminal": 3,
        "ready": 5,
        "probes": [{"code": 200, "revision": revision, "t": t} for t in range(1, 6)],
    }


class Changes(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.mock = lambda *a, **kw: stack.enter_context(patch.object(*a, **kw))
        self.records = []
        self.mock(
            f.c, "save", lambda kind, **row: self.records.append(dict(kind=kind, **row))
        )
        self.mock(f.c, "progress")
        self.mock(f, "sample", return_value={})
        self.mock(f.time, "sleep")
        self.mock(f.w, "build", return_value={"commit": "test", "image": "image"})
        self.mock(f.g, "switch", return_value=release(1, 2, "image"))
        self.mock(f.w, "request", return_value=(200, b"test\n"))

    def test_exact_git_response_after_retirement(self):
        f.w.request.side_effect = [
            (200, b"old\n"),
            ConnectionResetError(),
            (502, b""),
            (200, b"test\n"),
        ]
        row = f.deploy("compose", None, None, 0, 1, 2)
        self.assertEqual(row["verification_retries"], 3)
        self.assertEqual(row["verified_commit"], "test")
        f.g.switch.assert_called_once_with("compose", None, None, 1, 2)
        self.assertEqual(f.w.build.call_args.args[1:], (2, 100))

    def test_wrong_git_rejected(self):
        f.w.request.return_value = (200, b"test\nextra")
        self.mock(f, "clock", side_effect=[0, 20])
        with self.assertRaisesRegex(RuntimeError, "Git revision"):
            f.verify_commit(None, "test")

    def test_stale_image_cannot_certify(self):
        f.g.switch.return_value = release(1, 2, "old")
        with self.assertRaisesRegex(RuntimeError, "artifact"):
            f.deploy("dokploy", None, None, 0, 1, 2)
        f.w.request.assert_not_called()

    def test_adjacent_revisions_and_complete_denominator(self):
        for row in [
            window(2, 3),
            dict(window(1, 2), errors=0),
            dict(window(1, 2), missed=13),
            dict(window(1, 2), paced={"revisions": {"1": 0, "2": 8000}}),
        ]:
            load = SimpleNamespace(
                stdin=io.StringIO(), stdout=io.StringIO(json.dumps(row))
            )
            with self.assertRaisesRegex(RuntimeError, "deployment traffic"):
                f.traffic(load, {}, "build", 1, 2, 0)
        self.assertFalse(self.records)

    def test_traffic_covers_long_transition(self):
        future = Future()
        stdin = io.StringIO()

        def readline():
            if len(stdin.getvalue().splitlines()) == 3:
                future.set_result("verified")
            return json.dumps(window(1, 2))

        load = SimpleNamespace(stdin=stdin, stdout=SimpleNamespace(readline=readline))
        result = f.traffic(load, {}, "build", 1, 2, 0, lambda: future)
        self.assertEqual(result, "verified")
        self.assertEqual(stdin.getvalue(), "4000 2 1 2\n" * 3)
        self.assertEqual([r["trial"] for r in self.records], [0, 1, 2])
        self.assertEqual(sum(r["errors"] for r in self.records), 36)
        self.assertEqual(sum(r["missed"] for r in self.records), 15)

    def test_wrong_host_does_not_build(self):
        self.mock(f.c, "target", "kaien", create=True)
        self.mock(f.g.socket, "gethostname", return_value="other")
        with self.assertRaisesRegex(RuntimeError, "wrong server"):
            f.run("kaien", None, None, None)
        f.w.build.assert_not_called()

    def test_full_series(self):
        target = self.mock(f.c, "target", create=True)
        hostname = self.mock(f.g.socket, "gethostname")
        current = self.mock(f.Path, "read_text")
        self.mock(f.g, "isolated")
        self.mock(f.g, "groups", side_effect=lambda *a: {"engine": [], "apps": []})
        self.mock(f.g, "sample", return_value={"revision": 1})
        self.mock(f, "verify_commit", side_effect=lambda ctx, sha: (sha, 0))

        def build(work, revision, trial):
            return {"image": f"image{trial}", "commit": f"commit{trial}"}

        def switch(t, client, ctx, prev, rev):
            return release(prev, rev, f"image{f.w.build.call_args.args[-1]}")

        f.w.build.side_effect = build
        f.g.switch.side_effect = switch

        # Run the submitted job synchronously so this checks exact boundaries
        # without depending on the thread scheduler.
        def immediate(fn, *args):
            result = Future()
            result.set_result(fn(*args))
            return result

        self.mock(
            f.concurrent.futures.ThreadPoolExecutor, "submit", side_effect=immediate
        )

        for target in ("kaien", "compose", "coolify", "dokploy"):
            self.records.clear()
            f.c.target = target
            current.return_value = target
            hostname.return_value = "lima-kaien-bench-" + target
            cases = (
                [(1, 1)] * 5
                + [(1 + i % 3, 1 + (i + 1) % 3) for i in range(30)]
                + [(1, 1)] * 5
            )
            load = SimpleNamespace(
                stdin=io.StringIO(),
                stdout=io.StringIO(
                    "".join(json.dumps(window(a, b)) + "\n" for a, b in cases)
                ),
            )
            f.run(target, None, None, load)
            self.assertEqual(
                load.stdin.getvalue(), "".join(f"4000 2 {a} {b}\n" for a, b in cases)
            )
            self.assertEqual(
                [r["kind"] for r in self.records],
                ["traffic"] * 5
                + ["traffic", "change"] * 30
                + ["traffic"] * 5
                + ["changes_done"],
            )
            self.assertEqual(self.records[-1]["commit"], "commit129")
            self.assertEqual(self.records[-1]["changes"], 30)
            self.assertEqual(self.records[-1]["revision"], 1)
