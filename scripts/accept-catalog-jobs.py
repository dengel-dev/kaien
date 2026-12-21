#!/usr/bin/env python3
"""Qualify the catalog's three bounded Python jobs and one schedule on disposable Linux."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
from uuid import UUID

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("agent_jobs", ROOT / "scripts/accept-agent-jobs.py")
jobs = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(jobs)
Fixture, require, docker, wait_for = jobs.Fixture, jobs.require, jobs.docker, jobs.wait_for

EXPECTED = {
    "artifact-check": {
        "matches": True,
        "observed_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    },
    "run-digest": {"failed": 1, "pending": 1, "succeeded": 1, "total": 3},
    "plan-audit": {"allowed": False, "denied_actions": ["publish"]},
}


def manifest(name, image):
    path = ROOT / "examples/agent-jobs" / name / "job.json"
    spec = json.loads(path.read_text())
    require(spec["name"] == name + "-example", "Unexpected example job name")
    require(spec["image"].startswith("REPLACE_WITH_REGISTRY_IMAGE@sha256:"),
            "Unexpected example image placeholder")
    spec["image"] = image
    require(spec["network"] == "none" and spec["secrets"] == [] and spec["volumes"] == [],
            "Unexpected requested runtime permissions")
    return spec


def assert_result(result, spec, expected):
    require(result["spec"] == spec, "Controller job spec differs from reviewed input")
    require(result["exit_code"] == 0, "Example did not exit successfully")
    outputs = []
    for line in result["logs"].splitlines():
        try:
            outputs.append(json.loads(line))
        except ValueError:
            continue
    require(outputs == [expected], "Expected exactly one matching JSON workload result")


def exercise(fixture, specs, run_schedule):
    fixture.start_controller()
    for name, spec in specs.items():
        path = fixture.path / (name + ".json")
        path.write_text(json.dumps(spec))
        fixture.cli("validate", path)
        ident = fixture.plan(spec)
        fixture.launch(ident)
        result = fixture.terminal(ident, "succeeded")
        assert_result(result, spec, EXPECTED[name])
        print(json.dumps({"test": name, "result": "pass", "job_id": ident,
                          "image": spec["image"], "output": EXPECTED[name],
                          "network": spec["network"], "secrets": spec["secrets"],
                          "containers_removed": True}), flush=True)

    if run_schedule:
        schedule = json.loads((ROOT / "examples/agent-jobs/run-digest/schedule.json").read_text())
        spec = specs["run-digest"]
        require({**schedule["job"], "image": spec["image"]} == spec,
                "Schedule differs from reviewed job")
        schedule["job"] = spec
        # The shipped cadence is hourly; shorten to the controller's minimum for acceptance.
        schedule["cadence"] = {"kind": "interval", "seconds": 60}
        planned = fixture.api("/api/job-schedules", schedule, expected=201)
        schedule_id = str(UUID(planned["id"]))
        fixture.schedules.add(schedule_id)
        route = f"/api/job-schedules/{schedule_id}"
        fixture.api(route + "/enable", {"enabled": True, "confirm": True})
        observed = wait_for(lambda: (current if (current := fixture.api(route))
                                     ["last_job_run_id"] else None), 90)
        ident = str(UUID(observed["last_job_run_id"]))
        fixture.ids.add(ident)
        result = fixture.terminal(ident, "succeeded")
        assert_result(result, spec, EXPECTED["run-digest"])
        fixture.api(route + "/enable", {"enabled": False, "confirm": True})
        print(json.dumps({"test": "run-digest-schedule", "result": "pass",
                          "schedule_id": schedule_id, "job_id": ident,
                          "cadence_seconds": 60, "output": EXPECTED["run-digest"]}), flush=True)
    require(fixture.api("/api/apps") == [], "Example created an HTTP application")
    require(not docker("ps", "-aq", "--filter", "label=kaien.job"),
            "Job containers remain")
    print("PASS no HTTP apps or owned job containers remain", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--sha256", required=True, help="Expected candidate binary SHA-256")
    for name in EXPECTED:
        parser.add_argument("--" + name + "-image", required=True,
                            help="Reviewed and locally available registry image@sha256:digest")
    parser.add_argument("--skip-schedule", action="store_true",
                        help="Skip the additional 60-second run-digest schedule qualification")
    args = parser.parse_args()
    require(sys.platform.startswith("linux") and os.geteuid() == 0, "Use a disposable Linux host")
    require(os.getenv("KAIEN_TEST_DISPOSABLE") == "1"
            and not Path("/etc/kaien/kaien.toml").exists()
            and not Path("kaien.toml").exists(), "Use a fresh isolated fixture only")
    binary = args.binary.resolve(strict=True)
    require(re.fullmatch(r"[a-f0-9]{64}", args.sha256)
            and hashlib.sha256(binary.read_bytes()).hexdigest() == args.sha256,
            "Candidate digest mismatch")
    require(Path("/var/run/docker.sock").is_socket(), "Local Docker socket required")
    require(not docker("ps", "-aq", "--filter", "label=kaien.job")
            and not docker("ps", "-aq", "--filter", "label=kaien.managed=true"),
            "Refusing a host with existing Kaien containers")
    specs = {}
    examples = []
    for name in EXPECTED:
        image = getattr(args, name.replace("-", "_") + "_image")
        require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", image), "Pinned image required")
        docker("image", "inspect", image)
        specs[name] = manifest(name, image)
        examples.append((specs[name]["name"], image, specs[name]["command"]))
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Fixture(Path(tmp), binary, examples[0][1], examples)
        try:
            fixture.prepare()
            exercise(fixture, specs, not args.skip_schedule)
        finally:
            fixture.close()
    require(not docker("ps", "-aq", "--filter", "label=kaien.job"),
            "Job containers remain after cleanup")


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as error:
        print(f"FAIL acceptance: {error}", file=sys.stderr)
        sys.exit(1)
    except (OSError, sp.SubprocessError, ValueError, TypeError, KeyError) as error:
        print(f"FAIL acceptance: {type(error).__name__}", file=sys.stderr)
        sys.exit(1)
