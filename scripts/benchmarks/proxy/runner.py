"""Run from an isolated fixture directory on Linux. See README.md."""
import argparse
from contextlib import contextmanager
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess as sp
import time

# Run the same inventory on both hosts without exporting identifiers.
INVENTORY = """
import hashlib, json, os, platform, subprocess
from pathlib import Path
def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()
virt = subprocess.run(['systemd-detect-virt'], capture_output=True, text=True)
print(json.dumps(dict(
    machine=digest('/etc/machine-id'),
    architecture=platform.machine(), kernel=platform.release(),
    model=next((x for x in Path('/proc/cpuinfo').read_text().splitlines()
               if x.startswith(('model name', 'CPU part'))), 'unknown'),
    memory=Path('/proc/meminfo').read_text().splitlines()[0],
    affinity=sorted(os.sched_getaffinity(0)), virtualization=virt.stdout.strip(),
    hashes={p:digest(p) for p in ['body','default.crt','rate']},
    cpu=[int(i) for i in Path('/proc/stat').read_text().splitlines()[0].split()[1:9]])))
"""

VARIANTS = ["pingora", "caddy", "traefik", "nginx", "pingora-auto", "pingora-pool1"]


def configure(ip, out):
    cwd = Path.cwd()
    if not re.fullmatch(r"[/A-Za-z0-9._-]+", str(cwd)):
        raise ValueError("use a simple fixture path")
    address = f"{ip}:18443"
    upstream = "127.0.0.1:19000"
    crt, key = cwd / "default.crt", cwd / "default.key"
    (out / "Caddyfile").write_text(f"""{{
    admin off
    auto_https off
    persist_config off
    servers {{
        protocols h1
    }}
}}
https://app.test:18443 {{
    bind {ip}
    tls {crt} {key}
    reverse_proxy {upstream} {{
        transport http {{
            versions 1.1
            keepalive 30s
            keepalive_idle_conns_per_host 128
        }}
    }}
}}
""")
    (out / "nginx.conf").write_text(f"""daemon off;
worker_processes auto;
pid nginx.pid;
error_log stderr error;
events {{ worker_connections 2048; }}
http {{
    access_log off;
    client_body_temp_path body_temp;
    proxy_temp_path proxy_temp;
    fastcgi_temp_path fastcgi_temp;
    uwsgi_temp_path uwsgi_temp;
    scgi_temp_path scgi_temp;
    upstream fixture {{
        server {upstream};
        keepalive 128;
        keepalive_timeout 30s;
    }}
    server {{
        listen {address} ssl;
        server_name app.test;
        ssl_certificate {crt};
        ssl_certificate_key {key};
        location / {{
            proxy_pass http://fixture;
            proxy_http_version 1.1;
            proxy_set_header Host $host;
            proxy_set_header Connection "";
        }}
    }}
}}
""")
    dynamic = {
        "tls": {"certificates": [{"certFile": str(crt), "keyFile": str(key)}]},
        "http": {
            "routers": {"app": {"rule": "Host(`app.test`)", "service": "app", "tls": {}}},
            "services": {"app": {"loadBalancer": {
                "servers": [{"url": "http://" + upstream}], "serversTransport": "origin"
            }}},
            "serversTransports": {"origin": {
                "maxIdleConnsPerHost": 128, "forwardingTimeouts": {"idleConnTimeout": "30s"}
            }},
        },
    }
    (out / "dynamic.yml").write_text(json.dumps(dynamic, indent=2))
    return {
        "pingora": ["./proxy_bench", ip],
        "nginx": ["./nginx", "-e", "stderr", "-p", str(out) + "/", "-c", str(out / "nginx.conf")],
        "caddy": ["./caddy", "run", "--config", str(out / "Caddyfile")],
        "traefik": ["./traefik", "--global.checknewversion=false", "--global.sendanonymoususage=false",
                    f"--providers.file.filename={out}/dynamic.yml",
                    f"--entrypoints.websecure.address={address}"],
    }


@contextmanager
def process(command, log, **settings):
    env = {k: v for k, v in os.environ.items() if not k.startswith("KAIEN_")}
    with log.open("ab") as errors, sp.Popen(
        command, stdin=sp.PIPE, stdout=sp.PIPE, stderr=errors, text=True,
        start_new_session=True, env={**env, **settings}
    ) as p:
        try:
            yield p
        finally:
            p.stdin.close()
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGTERM)
                try:
                    p.wait(timeout=4)
                except sp.TimeoutExpired:
                    os.killpg(p.pid, signal.SIGKILL)
                    p.wait()


def receive(proc, query=None, timeout=30):
    if query:
        print(query, file=proc.stdin, flush=True)
    if not select.select([proc.stdout], [], [], timeout)[0]:
        raise TimeoutError(proc.args[0])
    line = proc.stdout.readline().strip()
    if not line:
        raise RuntimeError(f"{proc.args[0]} exited, see error log")
    return json.loads(line) if query else line


def sample(pid):
    # Include the nginx master and its workers. PSS apportions shared pages.
    user_ticks = system_ticks = pss = 0
    members = []
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = path.read_text().rsplit(")", 1)[1].split()
            if int(fields[2]) != pid:
                continue
            members.append(path.parent.name)
            user_ticks += int(fields[11])
            system_ticks += int(fields[12])
            mem = path.with_name("smaps_rollup").read_text().splitlines()
            pss += int(next(line for line in mem if line.startswith("Pss:")).split()[1])
        except (FileNotFoundError, ProcessLookupError):
            continue
    if not members or not pss:
        raise RuntimeError("missing process metrics")
    return {"ticks": user_ticks + system_ticks, "user_ticks": user_ticks,
            "system_ticks": system_ticks, "pss_kib": pss, "members": sorted(members)}


def snapshot(proxy, origin, pingora):
    return dict(host=list(map(int, Path("/proc/stat").read_text().splitlines()[0].split()[1:9])),
                origin=receive(origin, "stats"), origin_cpu=sample(origin.pid),
                proxy=sample(proxy.pid), pingora=receive(proxy, "stats") if pingora else None)


def elapsed_cpu(a, b, field):
    if a[field]["members"] != b[field]["members"]:
        raise RuntimeError("process set changed within trial")
    return (b[field]["ticks"] - a[field]["ticks"]) / os.sysconf("SC_CLK_TCK")


def busy(before, after):
    delta = [y - x for x, y in zip(before, after)]
    return 1 - delta[3] / max(1, sum(delta))


def validate_hosts(server, client, local):
    if server["hashes"] != client["hashes"]:
        raise ValueError("fixture mismatch")
    if local:
        return
    if client["machine"] == server["machine"] or any(
        x["virtualization"] != "none" for x in (server, client)
    ):
        raise ValueError("need separate bare-metal hosts")
    if min(len(x["affinity"]) for x in (server, client)) < 2:
        raise ValueError("need at least two CPUs per host")


def run(args):
    local = args.rehearsal
    if local:
        if args.client or args.ip:
            raise ValueError("rehearsal is loopback only")
        ip, remote = "127.0.0.1", []
    else:
        if not (args.ip and args.client and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", args.client)):
            raise ValueError("supply a dedicated private server IP and SSH alias")
        addr = ipaddress.IPv4Address(args.ip)
        if not any(addr in ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
            raise ValueError("RFC1918 server address required")
        ip = str(addr)
        remote = ["ssh", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes", "-oConnectTimeout=5",
                  args.client, "cd kaien-probe &&"]
    out = Path(args.output).resolve()
    out.mkdir(mode=0o700)
    log = out / "errors.log"

    def inventory(prefix):
        return json.loads(sp.check_output(prefix + ["python3", "-"], input=INVENTORY,
                                          text=True, timeout=15))

    server, client = inventory([]), inventory(remote)
    image = args.profile == "image"
    extra = ["image"] if image else []
    variants = VARIANTS
    if image:
        variants = VARIANTS[:4] + ["pingora-cache"]
        logo_hash = hashlib.sha256(Path("logo.png").read_bytes()).hexdigest()
        client_hash = sp.check_output(remote + ["sha256sum", "logo.png"], text=True, timeout=15).split()[0]
        if client_hash != logo_hash:
            raise ValueError("different image bytes")
        server["hashes"]["logo.png"] = client["hashes"]["logo.png"] = logo_hash
    elif args.profile == "stress":
        variants = VARIANTS[:4]
    validate_hosts(server, client, local)
    if Path("body").read_bytes() != bytes(1024):
        raise ValueError("fixture mismatch")
    commands = configure(ip, out)
    versions = {name: sp.check_output(["./"+name, flag], text=True, stderr=sp.STDOUT)
                for name, flag in [("caddy", "version"), ("nginx", "-V"), ("traefik", "version")]}
    binaries = {name: hashlib.sha256(Path(name).read_bytes()).hexdigest()
                for name in ("proxy_bench", "caddy", "traefik", "nginx", "origin")}
    if not local:
        build = json.loads(Path("release.json").read_text())
        if build.get("profile") != "release" or build.get("sha256") != binaries["proxy_bench"]:
            raise ValueError("expected release build record")
    else:
        build = {"profile": "rehearsal"}
    rounds, seconds = (1, 2) if local else (10, 30)
    rates = [100, 500] if local else [1000, 5000]
    if image:
        rounds, seconds, rates = (1, 2, [100]) if local else (5, 10, [500, 1500])
    elif args.profile == "stress":
        rounds, seconds, rates = (1, 2, [1000]) if local else (3, 10, [10000, 20000, 40000])
    meta = dict(profile=args.profile, variants=variants, rehearsal=local, server=server, client=client, versions=versions,
                binaries=binaries, build=build, commands=commands, rounds=rounds,
                seconds=seconds, rates=rates, clock_ticks=os.sysconf("SC_CLK_TCK"))
    (out / "manifest.json").write_text(json.dumps(meta, indent=2))
    rejected = 0
    with (out / "windows.jsonl").open("x") as raw, process(["./origin"] + extra, log) as origin:
        if receive(origin) != "ready":
            raise RuntimeError("origin unavailable")
        for trial in range(rounds):
            offset = trial % len(variants)
            for name in variants[offset:] + variants[:offset]:
                base = name.split("-")[0]
                settings = {}
                if base == "pingora":
                    settings = dict(KAIEN_PROXY_WORKERS="auto" if name.endswith("auto") else "4",
                                    KAIEN_PROXY_KEEPALIVE_POOL="1" if name.endswith("pool1") else "128",
                                    KAIEN_PROXY_IDLE_SECS="30")
                if name == "pingora-cache":
                    settings["KAIEN_PROXY_CACHE_ASSETS"] = "app.test/logo.png"
                with process(commands[base], log, XDG_DATA_HOME=str(out / "data"),
                             XDG_CONFIG_HOME=str(out / "config"), **settings) as proxy:
                    for _ in range(100):
                        if proxy.poll() is not None:
                            raise RuntimeError(f"{name} exited, see {log}")
                        try:
                            with socket.create_connection((ip, 18443), timeout=0.1):
                                break
                        except OSError:
                            time.sleep(0.1)
                    else:
                        raise TimeoutError(name)
                    with process(remote + ["./rate", ip, "18443"] + extra, log) as load:
                        if receive(load) != "ready":
                            raise RuntimeError("load generator unavailable")
                        time.sleep(0.5)
                        warm = receive(load, "100 1" if local else "1000 5")
                        if warm["errors"] or proxy.poll() is not None:
                            raise RuntimeError(f"{name} warmup failed {warm}")
                        for rate in rates[::1 if trial % 2 == 0 else -1]:
                            a = snapshot(proxy, origin, settings)
                            result = receive(load, f"{rate} {seconds}", seconds + 15)
                            b = snapshot(proxy, origin, settings)
                            proxy_cpu = elapsed_cpu(a, b, "proxy")
                            origin_cpu = elapsed_cpu(a, b, "origin_cpu")
                            host_busy = busy(a["host"], b["host"])
                            other = host_busy * len(server["affinity"]) - (proxy_cpu + origin_cpu) / result["seconds"]
                            issues = []
                            if result["errors"] or result["seconds"] > seconds * 1.05:
                                issues.append("load or response failure")
                            if result["client_cores"] >= 1.6 or host_busy >= 0.9 or other > 0.5:
                                issues.append("contention or saturation")
                            requests = b["origin"]["requests"] - a["origin"]["requests"]
                            if name == "pingora-cache":
                                hits = b["pingora"]["cache_hits"] - a["pingora"]["cache_hits"]
                                if requests != 0 or hits != result["scheduled"]:
                                    issues.append("incomplete warm cache hits")
                            elif requests != result["scheduled"]:
                                issues.append("origin count mismatch")
                            row = dict(name=name, trial=trial, settings=settings, warmup=warm,
                                       before=a, after=b, load=result, host_busy=host_busy,
                                       proxy_cpu_s=proxy_cpu, origin_cpu_s=origin_cpu,
                                       proxy_end_pss_kib=b["proxy"]["pss_kib"], issues=issues,
                                       new_sockets=b["origin"]["connections"]-a["origin"]["connections"])
                            print(json.dumps(row), file=raw, flush=True)
                            print(name, rate, result["valid"], issues, flush=True)
                            rejected += bool(issues)
    end_client = inventory(remote)
    client_busy = busy(client["cpu"], end_client["cpu"])
    (out / "summary.json").write_text(json.dumps(dict(
        rehearsal=local, rejected=rejected, client_busy=client_busy,
        windows=rounds * len(rates) * len(variants)), indent=2))
    if rejected or client_busy >= 0.9:
        raise SystemExit("inspect rejected windows or client contention before interpretation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--rehearsal", action="store_true")
    mode.add_argument("--dedicated", action="store_true")
    parser.add_argument("--profile", choices=["baseline", "image", "stress"], default="baseline")
    parser.add_argument("--client")
    parser.add_argument("--ip")
    parser.add_argument("output")
    run(parser.parse_args())
