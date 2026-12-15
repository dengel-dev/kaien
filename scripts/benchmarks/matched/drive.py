"""Host driver. Save each trial as soon as it completes."""

import json
import random
import subprocess as sp
import sys
import time
from pathlib import Path


def connect(machine, *args):
    return sp.Popen(
        ["limactl", "shell", "--workdir", "/var/tmp", machine, *args],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    )


def call(proc, line):
    print(line, file=proc.stdin, flush=True)
    raw = proc.stdout.readline()
    if not raw:
        raise RuntimeError("fixture exited during " + line)
    return json.loads(raw)


def run(target, out):
    def save(kind, data):
        print(
            json.dumps(dict(kind=kind, platform=target, **data)), file=out, flush=True
        )

    machine = "kaien-bench-" + target
    ip = Path(target + ".ip").read_text().strip()
    load = connect("kaien-load-r2", "./rate", ip)
    if load.stdout.readline().strip() != "ready":
        raise RuntimeError("client not ready")
    guest = connect(
        machine,
        "sudo",
        "bash",
        "-c",
        "cd bench && exec python3 -u matched/guest.py " + target,
    )

    def request(cmd):
        return call(guest, cmd)

    try:
        for i in range(11):
            result = request("deploy " + str(0 if not i else 1 + (i - 1) % 3))
            save("deploy", dict(trial=i, **result))
            print(target, i, round(result["ready"], 3), flush=True)
        save("drill", request("drill"))
        for count in (1, 10):
            request("grow " + str(count))
            print(target, "apps", count, flush=True)
            idle = request("begin")
            time.sleep(5)
            save("idle", {"count": count, "start": idle, "end": request("stats")})
            warm = call(load, "500 1")
            save("warm", dict(count=count, **warm))
            if not warm["valid"]:
                raise RuntimeError("TLS warmup failed")
            for i in range(10):
                rates = [250, 1000, 4000]
                random.Random(i).shuffle(rates)
                for rate in rates:
                    start = request("stats")
                    result = call(load, f"{rate} 1")
                    end = request("stats")
                    save(
                        "load",
                        dict(count=count, trial=i, start=start, end=end, **result),
                    )
                print(target, count, i, result["valid"], result["rate"], flush=True)
            if request("end"):
                save("verified", {"count": count})
            else:
                save("failed_end", {"count": count})
                for _ in range(24):
                    time.sleep(5)
                    if request("end"):
                        save("recovered", {"count": count})
                        break
                else:
                    raise RuntimeError("route still down")
    finally:
        for p in (load, guest):
            p.stdin.close()
            try:
                p.wait(timeout=10)
            except sp.TimeoutExpired:
                p.kill()
                p.wait()


if __name__ == "__main__":
    target = sys.argv[1]
    if target not in ("compose", "kaien", "dokploy", "coolify", "dokku"):
        raise ValueError("invalid fixture")
    with open(target + ".jsonl", "x") as out:
        run(target, out)
