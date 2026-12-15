"""Thirty synthetic changes ready together. One external FIFO for one app."""

import json
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c
import workflow as w

g = c.g
clock = time.monotonic


output_lock = threading.Lock()


def save(kind, **row):
    with output_lock:
        c.save(kind, **row)


def inventory(images):
    ids = set(g.docker("image", "ls", "-aq", "--no-trunc").splitlines())
    dangling = set(
        g.docker(
            "image", "ls", "-q", "--no-trunc", "--filter", "dangling=true"
        ).splitlines()
    )
    containers = g.docker("ps", "-aq").splitlines()
    active = g.docker("ps", "-q").splitlines()
    # Report only counts and sizes. The Docker inventory also contains
    # environment and mount metadata which must never enter benchmark output.
    raw = g.run(
        "curl",
        "-fsS",
        "--unix-socket",
        "/var/run/docker.sock",
        "http://localhost/system/df?type=image",
    )
    data = json.loads(raw)
    c.require(data["LayersSize"] >= 0, "missing image layer size")
    return {
        "images": len(ids),
        "retained": len(images & ids),
        "untagged": len(images & dangling),
        "containers": len(containers),
        "active": len(active),
        "layer_bytes": data["LayersSize"],
    }


def sample(paths):
    data = c.snapshot(paths)
    data["mem_available_kib"] = int(
        next(
            r
            for r in Path("/proc/meminfo").read_text().splitlines()
            if r.startswith("MemAvailable:")
        ).split()[1]
    )
    return data


def series(load, paths, phase, work=None):
    import concurrent.futures

    # Use two-second windows on a persistent TLS pool during each phase.
    # Host counters include short-lived build and app containers.
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        future = None
        i = 0
        while True:
            start = sample(paths)
            print("24000 2", file=load.stdin, flush=True)
            if i == 0 and work:
                time.sleep(0.1)
                future = pool.submit(work)
            row = json.loads(load.stdout.readline())
            end = sample(paths)
            c.require(
                row["rate"] == 24000
                and row["valid"] + row["errors"] == row["scheduled"] == 48000,
                "wrong load",
            )
            save("traffic", phase=phase, trial=i, start=start, end=end, **row)
            i += 1
            if (future and future.done()) or (
                not future and i == (1 if phase == "warm" else 10)
            ):
                return future.result() if future else None


def switches(client, ctx):
    prev = 1
    for i in range(10):
        revision = 2 if i % 2 == 0 else 1
        start = clock()
        deploy = g.switch("kaien", client, ctx, prev, revision)
        c.analyze.release(deploy, prev, revision, "kaien")
        save("switch", trial=i, deploy=deploy, start_s=start, end_s=clock())
        prev = revision


def changes(client, ctx, images):
    prev = 1
    start = clock()
    for trial in range(30):
        wait = clock() - start
        revision = 1 + (trial + 1) % 3
        with tempfile.TemporaryDirectory() as tmp:
            src = w.build(Path(tmp), revision, 100 + trial)
            c.require(src["image"] not in images, "repeated image")
            images.add(src["image"])
            deploy = g.switch("kaien", client, ctx, prev, revision)
            c.analyze.release(deploy, prev, revision, "kaien")
            code, body = w.request(ctx, "/revision")
            c.require(
                code == 200
                and body.decode().strip() == src["commit"]
                and deploy["image"] == src["image"],
                "different artifact",
            )
            end = clock() - start
            save(
                "change",
                trial=trial,
                origin_s=start,
                wait_s=wait,
                finish_s=end,
                deploy=deploy,
                **src,
            )
            prev = revision


def main():
    c.target = "kaien"
    c.require(
        g.socket.gethostname() == "lima-kaien-bench-kaien"
        and Path("/var/lib/nma-3062/current").read_text().strip() == "kaien",
        "wrong host",
    )
    g.isolated()
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup("kaien")
    initial = g.switch("kaien", client, ctx, None, 1)
    images = set()
    save("initial", deploy=initial, **inventory(images))
    paths = g.groups("kaien", 1)
    del paths["apps"]
    with subprocess.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as load:
        c.require(load.stdout.readline().strip() == "ready", "probe missing")
        series(load, paths, "warm")
        series(load, paths, "steady")
        series(load, paths, "switch", lambda: switches(client, ctx))
        series(load, paths, "build", lambda: changes(client, ctx, images))
        series(load, paths, "settled")
        load.stdin.close()
        c.require(load.wait(timeout=10) == 0, "client failed")
    g.groups("kaien", 1)
    c.require(g.sample(ctx)["revision"] == 1, "wrong final revision")
    save("complete", **inventory(images))


if __name__ == "__main__":
    main()
