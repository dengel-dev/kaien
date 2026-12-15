"""Native 0.9 staging acceptance on the empty disposable server."""

import json
import os
import runpy
import sys
import tempfile
import time
from pathlib import Path

here = Path(__file__).resolve().parent
fixtures = runpy.run_path(str(here.parents[1] / "accept-previews.py"))
require = fixtures["require"]
run = fixtures["run"]


def emit(**row):
    print(json.dumps(row), flush=True)


def exercise(f):
    f.prepare()
    config = f.config.read_text()
    f.config.write_text(
        config[: config.index("[preview_sources.short]")]
        + config[config.index("[[agents]]") :]
    )
    f.start()
    f.api(auth=False, expected=401)
    for i in range(11):
        sha = f.commit("change-" + str(i))
        start = time.monotonic()
        item = f.stage(sha)
        staged = time.monotonic()
        args = f.approve(item)
        approved = time.monotonic()
        live = f.promote(args)
        promoted = time.monotonic()
        require(
            live["commit"] == sha and live["image_digest"] == item["image_digest"],
            "wrong promoted image",
        )
        row = {
            "trial": i,
            "commit": sha,
            "image": item["image_digest"],
            "checks": item["checks"],
            "stage_s": staged - start,
            "review_s": approved - staged,
            "promote_s": promoted - approved,
        }
        if not i:
            base = live
        else:
            restored = f.cli(
                "rollback", live["id"], "--expected-live", live["id"], "--yes"
            )["recovery"]
            f.signed(restored, "rollback")
            require(
                restored["image_digest"] == base["image_digest"]
                and f.api(base["live_url"])["revision"] == base["commit"],
                "failed rollback",
            )
            row.update(
                restored=restored["image_digest"],
                recovery_s=time.monotonic() - promoted,
            )
            f.cli("destroy", live["id"], "--yes")
            f.api(live["url"], expected=400)
        emit(**row)
    f.check_agents(base)
    emit(mcp=True)
    for fault in ("bad-route", "bad-job", "migration"):
        item = f.stage(f.commit(fault), False)
        require(f.api(base["live_url"])["revision"] == base["commit"], "live changed")
        emit(blocked=fault, checks=item["checks"])
        f.cli("destroy", item["id"], "--yes")
    item = f.stage(f.commit("late-failure"))
    args = f.approve(item)
    start = time.monotonic()
    f.api(expected=400, **args)
    actions = [e["action"] for e in f.api(item["log_ref"])["events"]]
    require(
        actions[-2:] == ["cutover_reverted", "recovery_verified"]
        and f.api(base["live_url"])["revision"] == base["commit"],
        "automatic recovery failed",
    )
    emit(post_switch_failure_s=time.monotonic() - start, actions=actions[-2:])


if __name__ == "__main__":
    require(
        Path("/var/lib/nma-3062/current").read_text().strip() == "builder"
        and os.geteuid() == 0
        and os.getenv("KAIEN_TEST_DISPOSABLE") == "1"
        and not Path("/etc/kaien/kaien.toml").exists()
        and not run("docker", "ps", "-aq"),
        "disposable builder only",
    )
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = fixtures["Fixture"](Path(tmp), Path(sys.argv[1]).resolve())
        try:
            exercise(fixture)
        finally:
            fixture.close()
    require(not run("docker", "ps", "-aq"), "leaked container")
    emit(clean=True)
