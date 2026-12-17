"""Private, disposable dedicated/node.sh fixture only. One hot route and N idle apps."""
import concurrent.futures
import http.client
import math
import socket
import ssl
import subprocess
import sys
import threading
import time
from pathlib import Path

from four import c, g, generator


def percentile(values, p):
    return sorted(values)[math.ceil(len(values) * p / 100) - 1] if values else None


def request(ctx, i, barrier):
    host = g.domain(i)
    client = http.client.HTTPSConnection(host, timeout=25, context=ctx)
    barrier.wait(timeout=30)
    start = time.monotonic()
    try:
        # Keep SNI and Host per request. The legacy sample helper changes globals.
        client.sock = ctx.wrap_socket(socket.create_connection(("127.0.0.1", 443), 25),
                                      server_hostname=host)
        client.request("GET", "/", headers={"Connection": "close"})
        reply = client.getresponse()
        valid = reply.status == 200 and reply.read(4096) == Path("data/body-1").read_bytes()
        result = "valid" if valid else str(reply.status)
    except (OSError, http.client.HTTPException) as error:
        result = type(error).__name__
    finally:
        client.close()
    return dict(app=i, result=result, milliseconds=(time.monotonic() - start) * 1000)


def isolated():
    g.isolated()
    c.require(socket.gethostname() == "lima-kaien-bench-kaien"
              and Path("/var/lib/nma-3062/current").read_text().strip() == "kaien"
              and Path.cwd() == Path("/var/lib/nma-3062/work"), "wrong fixture")


def burst(ctx, hosts, phase):
    barrier = threading.Barrier(len(hosts))
    with concurrent.futures.ThreadPoolExecutor(len(hosts)) as pool:
        rows = list(pool.map(lambda i: request(ctx, i, barrier), hosts))
    times = [r["milliseconds"] for r in rows if r["result"] == "valid"]
    c.save(phase, attempts=len(rows), errors=len(rows) - len(times), rows=rows,
           percentiles_ms=[percentile(times, p) for p in (50, 95, 99)])
    c.require(len(times) == len(rows), "incorrect cold response")


def idle(phase, count):
    paths = g.groups("kaien", count)
    start = c.snapshot(paths)
    time.sleep(10)
    c.save(phase, running=count, start=start, end=c.snapshot(paths))


def main(count):
    isolated()
    c.require(1 <= count <= 100, "choose 1 to 100 idle workloads")
    c.target = "kaien"
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup("kaien")
    for i, prior in enumerate([None, 0]):
        release = g.switch("kaien", client, ctx, prior, i)
        c.analyze.release(release, prior, i, "kaien")
    g.grow("kaien", client, ctx, 1, count + 1)
    idle("always_on", count + 1)
    # Restart the disposable controller to load the operator's policy.
    with open("kaien.toml", "a") as out:
        for i in range(1, count + 1):
            print(f'\n[sleep."{g.domain(i)}"]\napp="{g.name(i)}"\nstateless_http=true\nidle_seconds=30', file=out)
    subprocess.run(["systemctl", "restart", "kaien-bench.service"], check=True)
    for _ in range(120):
        if g.sample(ctx).get("revision") == 1:
            break
        time.sleep(0.25)
    else:
        raise RuntimeError("hot app unavailable")
    for _ in range(180):
        if len(g.docker("ps", "-q").splitlines()) == 2:
            break
        time.sleep(1)
    else:
        raise RuntimeError("sleep incomplete")
    c.require(len(g.docker("ps", "-q", "--filter", "status=exited").splitlines()) == count,
              "wrong number of stopped apps")
    idle("asleep", 1)
    paths = g.groups("kaien", 1)
    with generator() as load:
        c.measure(load, paths, 1, 4000, 6, "warmup", 0)
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            def observe():
                for i in range(3):
                    c.measure(load, paths, 1, 4000, 6, "neighbour", i)
            neighbour = pool.submit(observe)
            time.sleep(1)
            burst(ctx, range(1, count + 1), "wake")
            neighbour.result()
    c.require(len(g.groups("kaien", count + 1)["apps"]) == count + 1, "missing apps")
    c.save("complete", clean=True)


if __name__ == "__main__":
    main(int(sys.argv[1]))
