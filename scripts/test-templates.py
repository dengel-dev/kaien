#!/usr/bin/env python3
"""Exercise the template validator using temporary, inert fixtures."""
import copy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

VALIDATOR = Path(__file__).with_name("validate-templates.py")
IMAGE = "docker.io/library/python:3@sha256:" + "a" * 64


class TemplatesTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.example = self.root / "examples" / "worker"
        self.example.mkdir(parents=True)
        self.dockerfile = self.example / "Dockerfile"
        self.dockerfile.write_text(f"FROM {IMAGE} AS build\nFROM build\nFROM scratch\n")
        self.entry = {
            "id": "test-worker",
            "title": "Test worker",
            "summary": "Example worker",
            "kind": "worker",
            "maintainer": "Kaien",
            "version": "0.16.0",
            "source": {"type": "example", "path": "examples/worker", "image_input": True},
            "resources": {"memory_mb": 256, "cpu_millis": 100, "pids": 32},
            "permissions": {"network": "none", "secrets": ["API_TOKEN"], "volumes": []},
            "health_check": "Monitor status",
            "setup": ["Set API_TOKEN=${API_TOKEN}"],
            "teardown": ["Remove the worker"],
            "verification": {"status": "candidate", "tested_at": None, "tested_version": None, "evidence": None},
        }

    def check(self, entries, success):
        catalog = self.root / "test.json"
        catalog.write_text(json.dumps({"schema_version": 1, "templates": entries}))
        result = subprocess.run([sys.executable, str(VALIDATOR), "--root", str(self.root),
                                 "--catalog", str(catalog)], capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)

    def test_valid(self):
        self.check([self.entry], True)
        entry = copy.deepcopy(self.entry)
        entry["source"] = {"type": "image", "image": IMAGE}
        entry["id"] = "image-worker"
        self.check([self.entry, entry], True)
        evidence = self.root / "evidence.md"
        evidence.write_text("Test report")
        entry["verification"] = {"status": "verified", "tested_at": "2026-12-21",
                                 "tested_version": "0.16.0", "evidence": "evidence.md"}
        self.check([entry], True)

    def test_score_app_image(self):
        entry = copy.deepcopy(self.entry)
        entry["kind"] = "app"
        entry["source"] = {"type": "image", "image": IMAGE}
        self.check([entry], False)
        entry["source"]["image"] = "docker.io/library/python@sha256:" + "a" * 64
        self.check([entry], True)

    def test_service(self):
        entry = copy.deepcopy(self.entry)
        entry["kind"] = "service"
        entry["source"] = {"type": "image", "image": IMAGE}
        self.check([entry], True)
        entry["source"]["image"] = "python:latest"
        self.check([entry], False)

    def test_invalid_metadata(self):
        mutations = [
            ("permissions", {"network": "host", "secrets": [], "volumes": []}),
            ("permissions", {"network": "none", "secrets": ["API_TOKEN=abc"], "volumes": []}),
            ("setup", ["Set API_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz"]),
            ("setup", []),
            ("teardown", []),
            ("source", {"type": "image", "image": "python:latest"}),
            ("source", {"type": "image", "image": "docker.io/library/python@sha256:<digest>"}),
            ("source", {"type": "example", "path": "examples/../examples/worker", "image_input": True}),
            ("source", {"type": "example", "path": "examples/worker", "image_input": False}),
            ("verification", {"status": "candidate", "tested_at": "2026-12-21", "tested_version": None, "evidence": None}),
            ("verification", {"status": "verified", "tested_at": "2026-12-21", "tested_version": "0.16.0", "evidence": "../test.json"}),
            ("resources", {"memory_mb": True, "cpu_millis": 100, "pids": 32}),
            ("extra", True),
        ]
        for key, value in mutations:
            with self.subTest(key=key, value=value):
                entry = copy.deepcopy(self.entry)
                entry[key] = value
                self.check([entry], False)
        self.check([self.entry, self.entry], False)

    def test_filesystem(self):
        link = self.root / "examples" / "linked"
        link.symlink_to(self.example)
        entry = copy.deepcopy(self.entry)
        entry["source"]["path"] = "examples/linked"
        self.check([entry], False)
        for source in ("python:latest", "${BASE}", "build"):
            self.dockerfile.write_text(f"FROM {source}\n")
            self.check([self.entry], False)
        self.dockerfile.write_text(f"FROM {IMAGE} AS build\nFROM scratch\nCOPY --from=build /x /x\n")
        self.check([self.entry], True)
        self.dockerfile.write_text(f"FROM {IMAGE}\nCOPY --from=nginx:latest /x /x\n")
        self.check([self.entry], False)
        self.dockerfile.unlink()
        self.dockerfile.symlink_to(self.root / "missing")
        self.check([self.entry], False)


if __name__ == "__main__":
    unittest.main()
