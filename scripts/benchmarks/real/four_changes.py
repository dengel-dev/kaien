"""One disposable app, thirty Git builds under independent fixed-rate TLS traffic."""

import concurrent.futures
import http.client
import json
import sys
import tempfile
import time
from functools import partial
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c
import workflow as w

g = c.g
clock = time.monotonic


def persistent(target):
    paths = g.groups(target, 1)
    # App cgroups change on every revision. Sample only persistent groups
    # here. Whole-host CPU and MemAvailable include builds and retiring apps.
    del paths["apps"]
    return paths


def sample(paths):
    data = c.snapshot(paths)
    data["mem_available_kib"] = int(
        next(
            line
            for line in Path("/proc/meminfo").read_text().splitlines()
            if line.startswith("MemAvailable:")
        ).split()[1]
    )
    return data


def verify_commit(ctx, commit):
    # A worker may still route to the retiring image. Keep the extra time
    # and failed checks in evidence. Never retry a deployment or a build.
    deadline = clock() + 15
    retries = 0
    while True:
        try:
            code, body = w.request(ctx, "/revision")
            if code == 200 and body == (commit + "\n").encode():
                return body.decode().strip(), retries
        except (OSError, http.client.HTTPException):
            pass
        c.require(clock() < deadline, "Git revision not serving")
        retries += 1
        time.sleep(0.1)


def deploy(target, client, ctx, trial, previous, revision):
    with tempfile.TemporaryDirectory() as work:
        start = clock()
        source = w.build(Path(work), revision, 100 + trial)
        delivery = clock()
        result = g.switch(target, client, ctx, previous, revision)
        c.analyze.release(result, previous, revision, target)
        c.require(
            result["image"] == result["runtime"] == source["image"],
            "wrong deployed artifact",
        )
        verified, retries = verify_commit(ctx, source["commit"])
        end = clock()
    return dict(
        trial=trial,
        previous=previous,
        revision=revision,
        start_s=start,
        end_s=end,
        total_s=end - start,
        delivery_s=end - delivery,
        verified_commit=verified,
        verification_retries=retries,
        deploy=result,
        **source,
    )


def traffic(load, paths, phase, previous, revision, change=None, submit=None):
    """Keep adjacent bodies valid until a window boundary after verification."""
    future = None
    trial = 0
    while True:
        start = sample(paths)
        print(4000, 2, previous, revision, file=load.stdin, flush=True)
        if trial == 0 and submit:
            time.sleep(0.1)
            future = submit()
        row = json.loads(load.stdout.readline())
        # Check before sampling the end. Otherwise a racing completion can
        # be timestamped after the last window in this transition.
        done = future is not None and future.done()
        end = sample(paths)
        counts = row["paced"]["revisions"]
        c.require(
            row["rate"] == 4000
            and row["valid"] + row["errors"] == row["scheduled"] == 8000
            and 0 <= row["missed"] <= row["errors"]
            and set(counts) == {str(previous), str(revision)}
            and all(type(n) is int and n >= 0 for n in counts.values())
            and sum(counts.values()) == row["valid"],
            "invalid deployment traffic",
        )
        c.save(
            "traffic",
            phase=phase,
            previous=previous,
            revision=revision,
            change=change,
            trial=trial,
            count=1,
            duration=2,
            start=start,
            end=end,
            **row,
        )
        trial += 1
        if done:
            return future.result()
        if future is None and trial == 5:
            return None


def run(target, client, ctx, load):
    c.require(
        target in ("kaien", "compose", "dokploy", "coolify")
        and c.target == target
        and g.socket.gethostname() == "lima-kaien-bench-" + target
        and Path("/var/lib/nma-3062/current").read_text().strip() == target,
        "wrong server",
    )
    g.isolated()
    paths = persistent(target)
    c.require(g.sample(ctx).get("revision") == 1, "wrong initial route")
    traffic(load, paths, "steady", 1, 1)
    previous = 1
    commits, images = set(), set()
    # Do not allow the next change to start halfway through a two-second
    # window. Per-change times exclude the wait for the next boundary.
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        for i in range(30):
            revision = 1 + (i + 1) % 3
            row = traffic(
                load,
                paths,
                "build",
                previous,
                revision,
                i,
                partial(
                    pool.submit, deploy, target, client, ctx, i, previous, revision
                ),
            )
            if i == 0:
                first = row["start_s"]
            c.require(
                row["commit"] not in commits and row["image"] not in images,
                "duplicate artifact",
            )
            commits.add(row["commit"])
            images.add(row["image"])
            c.save("change", **row)
            c.progress("change", i, round(row["total_s"], 3))
            previous = revision
    traffic(load, paths, "settled", previous, previous)
    c.require(
        persistent(target) == paths and g.sample(ctx).get("revision") == previous,
        "changed platform or route",
    )
    verified, retries = verify_commit(ctx, row["commit"])
    c.save(
        "changes_done",
        changes=len(commits),
        elapsed_s=row["end_s"] - first,
        revision=previous,
        commit=verified,
        verification_retries=retries,
        image=row["image"],
    )
