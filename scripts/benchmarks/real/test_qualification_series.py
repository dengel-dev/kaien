"""Cross-trial checks beyond validation of individual pressure captures."""

import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from qualification_series import ORDER, collect, table
from test_qualification import encode, trial


class Series(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        for i, name in enumerate(ORDER):
            paced = name.startswith("paced")
            probe = "paced-probe" if paced else "probe"
            digest = ("b" if paced else "a") * 64
            self.path(name, ".sha256").write_text(
                f"{digest}  {probe}\n{'c' * 64}  inline-kaien\n"
            )
            rows = trial(paced)
            for row in rows[2:-1]:
                for field in ("start", "end"):
                    row[field]["t"] += i * 400
            self.path(name).write_bytes(encode(rows))

    def path(self, name, suffix=".jsonl"):
        return self.folder / (name + "-inline" + suffix)

    def test_control_and_paced_results_separate(self):
        for name in ("original1", "paced2"):
            file = self.path(name)
            rows = list(map(json.loads, file.read_bytes().splitlines()))
            rows[3].update(p95_us=21000, p99_us=22000)
            rows[-1]["confirmed"] = 9
            file.write_bytes(encode(rows))
            series = collect(self.folder)
            self.assertFalse(series["original_qualified"])
            self.assertEqual(series["paced_qualified"], name == "original1")
        out = io.StringIO()
        with redirect_stdout(out):
            table(series)
        self.assertIn("| paced2 | 9/10", out.getvalue())
        self.assertEqual(out.getvalue().count("| warm |"), 4)

    def test_same_probe_and_controller(self):
        path = self.path("paced2", ".sha256")
        manifest = path.read_text()
        for old in ("b", "c"):
            path.write_text(manifest.replace(old * 64, "d" * 64))
            with self.assertRaisesRegex(ValueError, "binary changed"):
                collect(self.folder)

    def test_repeated_capture_and_changed_image(self):
        path = self.path("original2")
        raw = path.read_bytes()
        path.write_bytes(self.path("original1").read_bytes())
        with self.assertRaisesRegex(ValueError, "overlapping"):
            collect(self.folder)
        path.write_bytes(raw.replace(b"1" * 64, b"a" * 64))
        with self.assertRaisesRegex(ValueError, "different workload"):
            collect(self.folder)
