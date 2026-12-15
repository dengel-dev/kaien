"""Exercise the real Kaien Railpack path with the API + worker acceptance fixture."""

import json
import os
import runpy
import socket
import sys
import tempfile
import time
from pathlib import Path

fixtures = runpy.run_path(
    str(Path(__file__).resolve().parents[2] / "accept-previews.py")
)
require = fixtures["require"]
run = fixtures["run"]
now = time.monotonic


def source(fixture, label):
    fixture.commit(label)
    repo = fixture.git
    # Keep the same API, worker and contract. Force auto-detection to use Railpack.
    (repo / "Dockerfile").unlink()
    (repo / "requirements.txt").write_text("# Python standard library only\n")
    (repo / "Procfile").write_text("web: python -IB app.py\n")
    (repo / ".python-version").write_text("3.13\n")
    run("git", "add", "-A", cwd=repo)
    run(
        "git",
        "-c",
        "user.name=Preview",
        "-c",
        "user.email=preview@example.test",
        "commit",
        "-qm",
        label + "-railpack",
        cwd=repo,
    )
    return run("git", "rev-parse", "HEAD", cwd=repo)


def measure(f, index, base):
    sha = source(f, f"edit-{index}")
    start = now()
    item = f.stage(sha)
    staged = now()
    args = f.approve(item)
    approved = now()
    live = f.promote(args)
    switched = now()
    require(
        live["image_digest"] == item["image_digest"] and live["commit"] == sha,
        "wrong promotion",
    )
    require(set(item["checks"].values()) == {"passed"}, "incomplete verification")
    data = {
        "trial": index,
        "commit": sha,
        "image": item["image_digest"],
        "stage_s": staged - start,
        "review_s": approved - staged,
        "promote_s": switched - approved,
        "checks": item["checks"],
    }
    if base:
        start = now()
        restored = f.cli(
            "rollback", live["id"], "--expected-live", live["id"], "--yes"
        )["recovery"]
        f.signed(restored, "rollback")
        require(
            restored["image_digest"] == base["image_digest"]
            and f.api(base["live_url"])["revision"] == base["commit"],
            "wrong recovery",
        )
        data.update(recovery_s=now() - start, restored=restored["image_digest"])
        f.cli("destroy", live["id"], "--yes")
        f.api(live["url"], expected=400)
    print(json.dumps(data), flush=True)
    return live


def exercise(f):
    f.prepare()
    f.config.write_text(f.config.read_text().split("[preview_sources.short]")[0])
    f.start()
    f.api(auth=False, expected=401)
    base = measure(f, 0, None)
    for i in range(1, 11):
        measure(f, i, base)
    late = f.stage(source(f, "late-failure"))
    args = f.approve(late)
    start = now()
    f.api(expected=400, **args)
    actions = [e["action"] for e in f.api(late["log_ref"])["events"]]
    require(
        actions[-2:] == ["cutover_reverted", "recovery_verified"],
        "recovery evidence missing",
    )
    require(
        f.api(base["live_url"])["revision"] == base["commit"],
        "failed worker displaced baseline",
    )
    print(
        json.dumps({"post_switch_failure_s": now() - start, "actions": actions[-2:]}),
        flush=True,
    )


if __name__ == "__main__":
    require(
        socket.gethostname() == "lima-kaien-bench-builder"
        and os.geteuid() == 0
        and os.getenv("KAIEN_TEST_DISPOSABLE") == "1"
        and not Path("/etc/kaien/kaien.toml").exists()
        and not run("docker", "ps", "-aq"),
        "use empty builder guest",
    )
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = fixtures["Fixture"](Path(tmp), Path(sys.argv[1]).resolve())
        try:
            exercise(fixture)
        finally:
            fixture.close()
    require(not run("docker", "ps", "-aq"), "container leak")
    print(json.dumps({"clean": True}))
