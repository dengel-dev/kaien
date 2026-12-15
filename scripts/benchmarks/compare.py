"""Measure identical image promotions and steady-state HTTPS on the disposable VM."""
import argparse
import concurrent.futures
import datetime
import http.client
import json
import os
from pathlib import Path
import platform
import secrets
import socket
import ssl
import subprocess
import time

from platform_api import DATA, HOST, IMAGE, Dokploy, Kaien, isolated, require


def command(*args):
    return subprocess.check_output(args, text=True, timeout=120).strip()


def docker(*args):
    return command("docker", "--host=unix:///var/run/docker.sock", *args)


def groups(target):
    result = {}
    root = Path("/sys/fs/cgroup/system.slice")
    if target == "kaien":
        result["controller"] = root / "kaien-bench.service"
    for row in docker("ps", "--no-trunc", "--format", "{{.ID}} {{.Names}}").splitlines():
        ident, name = row.split()
        if name == "bench-registry":
            continue
        if target == "dokploy" and name.startswith("dokploy."):
            key = "controller"
        elif target == "dokploy" and name.startswith("dokploy-postgres."):
            key = "postgres"
        elif target == "dokploy" and name == "dokploy-traefik":
            key = "traefik"
        else:
            require(target == "kaien" and name.startswith("kaien-benchmark-") or
                    target == "dokploy" and name.startswith((DATA / "dokploy-name").read_text() + "."),
                    "Unexpected workload")
            key = "workload"
        require(key not in result, "Multiple running replicas")
        result[key] = root / ("docker-" + ident + ".scope")
    required = {"controller", "workload"}
    if target == "dokploy":
        required.update(["postgres", "traefik"])
    require(result.keys() == required, "Missing control plane or workload")
    result.update(docker=root / "docker.service", containerd=root / "containerd.service")
    return result


def stats(path):
    def fields(name):
        return {k: int(v) for k, v in (row.split() for row in (path / name).read_text().splitlines())}

    cpu = fields("cpu.stat")["usage_usec"]
    current = int((path / "memory.current").read_text())
    memory = fields("memory.stat")
    return dict(cpu_us=cpu, memory=current, inactive_file=memory["inactive_file"], anon=memory["anon"])


def window(target, load):
    units = groups(target)
    samples = []
    start = time.monotonic()
    proc = None
    if load:
        proc = subprocess.Popen(["taskset", "-c", "3", "./load", "15s"], stdout=subprocess.PIPE)
    while True:
        t = time.monotonic() - start
        samples.append(dict(t=t, units={key: stats(path) for key, path in units.items()}))
        if t >= 15:
            break
        time.sleep(max(0, min(15, len(samples) * 0.5) - (time.monotonic() - start)))
    result = None
    if proc:
        raw, _ = proc.communicate(timeout=10)
        require(proc.returncode == 0, "Load generator failed")
        result = json.loads(raw)
        require(result["counts"]["success"] > 0, "No valid response under load")
    require(units == groups(target), "Process lifetime changed during measurement")
    return dict(samples=samples, load=result)


def probe(context):
    start = time.monotonic()
    client = http.client.HTTPSConnection(HOST, timeout=2, context=context)
    try:
        # Keep SNI and Host intact, without depending on external DNS.
        client.sock = context.wrap_socket(socket.create_connection(("127.0.0.1", 443), 2),
                                          server_hostname=HOST)
        client.request("GET", "/", headers={"Connection": "close"})
        reply = client.getresponse()
        data = reply.read(4096)
        marker = next((i for i in range(4) if data == (DATA / f"body-{i}").read_bytes()), None)
        code = reply.status
    except (OSError, http.client.HTTPException) as exc:
        code, marker = type(exc).__name__, None
    finally:
        client.close()
    return dict(code=code, revision=marker, latency_ms=(time.monotonic() - start) * 1000)


def inspect_image(tag):
    return docker("image", "inspect", "-f", "{{.Id}}", tag)


def publish(revision):
    tag = IMAGE.rsplit(":", 1)[0] + f":v{revision}"
    digest = inspect_image(tag)
    docker("tag", tag, IMAGE)
    docker("push", IMAGE)
    require(inspect_image(IMAGE) == digest, "Tag mismatch")
    return digest


def promote(client, context, revision):
    digest = publish(revision)
    prior = probe(context)
    if revision:
        require(prior["code"] == 200 and prior["revision"] == revision - 1, "Previous revision missing")
    require(prior["revision"] != revision, "Revision already served")
    marker = f"bench-{revision}-{secrets.token_hex(4)}"
    probes = []
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        start = time.monotonic()
        future = pool.submit(client.deploy, marker)
        first = ack = done = None
        consecutive = 0
        next_status = 0
        while time.monotonic() - start < 180:
            response = probe(context)
            elapsed = time.monotonic() - start
            response["t"] = elapsed
            probes.append(response)
            if response["code"] == 200 and response["revision"] == revision:
                if first is None:
                    first = elapsed
                consecutive += 1
            else:
                consecutive = 0
            if future.done() and ack is None:
                future.result()
                ack = elapsed
            if ack is not None and done is None and elapsed >= next_status:
                job, state = client.status(marker)
                require(state not in ("error", "Failed", "cancelled"), f"Deployment {job} {state}")
                if job and state in ("done", "Success"):
                    done = time.monotonic() - start
                next_status = elapsed + 0.5
            if done and consecutive >= 5:
                active = docker("ps", "--no-trunc", "--filter", "ancestor=" + digest, "-q").splitlines()
                require(len(active) == 1, "Expected one running replica of this image")
                require(docker("inspect", "-f", "{{.Image}}", active[0]) == digest, "Wrong image")
                return dict(revision=revision, image_id=digest, job=job, previous=prior,
                            first_s=first, api_ack_observed_s=ack, success_observed_s=done,
                            confirmed_s=time.monotonic() - start, probes=probes)
            time.sleep(0.05)
    raise RuntimeError(f"Revision {revision} did not reach both terminal success and HTTPS readiness")


def save(path, data):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(data, sort_keys=True) + "\n")
    temporary.replace(path)


def run(target, action):
    isolated()
    context = ssl.create_default_context(cafile=str(DATA / "certs/default.crt"))
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    client = Dokploy(register=action == "setup") if target == "dokploy" else Kaien()
    if action == "setup":
        publish(0)
        client.setup()
        print(promote(client, context, 0)["job"])
        return
    path = Path(target + ".json")
    require(not path.exists(), "Use a fresh output directory")
    record = dict(platform=target, kernel=platform.release(), arch=platform.machine(),
                  cpus=os.cpu_count(), ram_bytes=os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES"),
                  docker=docker("version", "-f", "{{.Server.Version}}"),
                  created=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  deployments=[], rounds=[])
    for revision in range(1, 4):
        row = promote(client, context, revision)
        record["deployments"].append(row)
        print(target, revision, row["job"], row["first_s"], row["success_observed_s"], flush=True)
        save(path, record)
        time.sleep(3)
    time.sleep(10)
    for i in range(3):
        require(probe(context)["revision"] == 3, "Wrong revision before sampling")
        idle = window(target, False)
        warm = json.loads(command("taskset", "-c", "3", "./load", "3s"))
        require(warm["counts"]["success"] > 0, "Warmup failed")
        loaded = window(target, True)
        require(probe(context)["revision"] == 3, "Wrong revision after sampling")
        record["rounds"].append(dict(idle=idle, warmup=warm, loaded=loaded))
        save(path, record)
        print(target, "round", i + 1, loaded["load"]["counts"]["success"], flush=True)
        time.sleep(3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["kaien", "dokploy"])
    parser.add_argument("action", choices=["setup", "run"])
    args = parser.parse_args()
    run(args.platform, args.action)
