"""Time a single observed trial. No user text or credentials in the event file."""

import argparse
import http.client
import json
import re
import secrets
import ssl
import subprocess
import sys
import time
from pathlib import Path

PLATFORMS = ("kaien", "dokploy", "coolify", "compose")
STEPS = {
    "first": ("empty", "first"),
    "git": ("first", "push", "auto"),
    "postgres": ("auto", "roundtrip"),
    "recovery": ("auto", "broken", "diagnose", "restore"),
    "agent": ("auto", "candidate", "restore"),
}
EVENTS = ("config", "intervention", "retry", "failed", "unsupported")


def request(connection, method, path):
    try:
        connection.request(method, path)
        r = connection.getresponse()
        return r.status, json.loads(r.read(2048))
    finally:
        connection.close()


def verify(connection, stage):
    if stage == "roundtrip":
        nonce = secrets.token_hex(16)
        for method in ("POST", "GET"):
            if request(connection, method, "/db/" + nonce) != (
                200,
                {"nonce": nonce, "revision": "auto"},
            ):
                return False
        return True
    rev = "auto" if stage == "restore" else stage
    for _ in range(5):
        if request(connection, "GET", "/health") != (200, {"revision": rev}):
            return False
        expected = (
            503 if rev == "broken" else 200,
            {"revision": rev, "processed": rev != "broken"},
        )
        if request(connection, "GET", "/work") != expected:
            return False
    return True


def running(image):
    # On a single-purpose Linux host, verify the supplied image is running.
    result = subprocess.check_output(
        [
            "docker",
            "--host",
            "unix:///var/run/docker.sock",
            "ps",
            "-q",
            "--filter",
            "ancestor=" + image,
        ],
        text=True,
        timeout=6,
        stderr=subprocess.DEVNULL,
    ).splitlines()
    if len(result) != 1:
        return False
    identity = subprocess.check_output(
        [
            "docker",
            "--host",
            "unix:///var/run/docker.sock",
            "inspect",
            "--format",
            "{{.State.Running}} {{.Image}}",
            result[0],
        ],
        text=True,
        timeout=6,
        stderr=subprocess.DEVNULL,
    ).strip()
    return identity == "true " + image


def source_commit(repository, revision):
    """Read the isolated origin mirror, never a working tree or remote URL."""

    def git(*args):
        return subprocess.check_output(
            ["git", "--git-dir", str(repository.resolve()), *args],
            stderr=subprocess.DEVNULL,
            timeout=5,
            text=True,
        ).strip()

    if git("rev-parse", "--is-bare-repository") != "true":
        raise ValueError("use a bare fixture origin")
    head = git("rev-parse", "--verify", "refs/heads/main^{commit}")
    if (
        not re.fullmatch("[a-f0-9]{40,64}", head)
        or git("show", head + ":revision") != revision
    ):
        raise ValueError("wrong source revision")
    return head


def observe(task, stream, probe, save, clock=time.monotonic, origin=None):
    steps = iter(STEPS[task])
    expected = next(steps)
    start = clock()
    counts = {"config": 0, "intervention": 0, "retry": 0}

    def record(event):
        save(dict(event=event, elapsed_s=round(clock() - start, 6), **counts))

    record("start")
    prior = None
    pushed = None
    for line in stream:
        fields = line.split()
        if not fields:
            continue
        key = fields[0]
        if fields == [key] and key in EVENTS:
            if key in ("failed", "unsupported"):
                record(key)
                return False
            counts[key] += 1
            record(key)
            if (task == "agent" and key == "intervention") or (
                task == "git" and expected == "auto"
            ):
                record("assisted")
                return False
            continue
        if key != expected:
            raise ValueError("unexpected step")
        if key in ("empty", "push", "diagnose"):
            if len(fields) != 1:
                raise ValueError("unexpected input")
            if key == "push":
                if origin is None:
                    raise ValueError("missing Git origin")
                pushed = source_commit(origin, "auto")
                record(key + " " + pushed)
            else:
                record(key)
        else:
            if len(fields) != 2 or not re.fullmatch(r"sha256:[a-f0-9]{64}", fields[1]):
                raise ValueError("runtime image ID required")
            image = fields[1]
            if (
                key == "restore"
                and image != prior
                or key in ("candidate", "broken", "auto")
                and image == prior
            ):
                record("wrong_image")
                return False
            try:
                passed = probe(key, image)
            except (
                OSError,
                ValueError,
                http.client.HTTPException,
                subprocess.SubprocessError,
            ):
                passed = False
            if not passed:
                record("probe_failed")
                return False
            if task == "git" and key == "first":
                if origin is None:
                    raise ValueError("missing Git origin")
                record("base " + source_commit(origin, "first"))
            if (
                task == "git"
                and key == "auto"
                and source_commit(origin, "auto") != pushed
            ):
                record("source_changed")
                return False
            if prior is None:
                prior = image
            record(key + " " + image)
        expected = next(steps, None)
        if expected is None:
            record("verified")
            return True
    record("incomplete")
    return False


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("platform", choices=PLATFORMS)
    p.add_argument("task", choices=STEPS)
    p.add_argument("mode", choices=("operator", "agent", "script"))
    p.add_argument("version", type=str)
    p.add_argument("ca", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--origin", type=Path)
    args = p.parse_args()
    if (args.task == "git") != (args.origin is not None):
        p.error("--origin is required only for the Git task")
    if not re.fullmatch("[a-zA-Z0-9.+_-]{1,70}", args.version) or (
        args.task == "agent" and args.mode == "operator"
    ):
        p.error("invalid version or mode")
    ctx = ssl.create_default_context(cafile=args.ca)
    conn = http.client.HTTPSConnection("app.test", context=ctx, timeout=8)
    print("Stages", *STEPS[args.task], "Events", *EVENTS, file=sys.stderr)
    with args.output.open("x") as out:

        def save(event):
            print(
                json.dumps(
                    dict(
                        platform=args.platform,
                        task=args.task,
                        mode=args.mode,
                        version=args.version,
                        **event,
                    ),
                    sort_keys=True,
                ),
                file=out,
                flush=True,
            )

        try:
            return observe(
                args.task,
                sys.stdin,
                lambda stage, image: verify(conn, stage) and running(image),
                save,
                origin=args.origin,
            )
        except (ValueError, KeyboardInterrupt, OSError, subprocess.SubprocessError):
            save({"event": "invalid"})
            return False


if __name__ == "__main__":
    sys.exit(0 if main() else 1)
