"""One disposable Kaien host, 30 Git builds, two rollback drills."""

import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import ssl
import sys
import tempfile
from functools import lru_cache
from pathlib import Path

from retention import inventory, plan

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c
import workflow as w

g = c.g
require = c.require
PYTHON = (
    "python@sha256:b47659d21a60135f52f162f9a9234784dcef99bdbaf6cd57c8486bfd0eddb29d"
)
ID = re.compile("sha256:[0-9a-f]{64}")
ROLLBACK = 18
UNATTRIBUTED = 20
WORK = Path("/var/lib/nma-3062/work")
LABEL = "dev.kaien.benchmark.churn"
SERVER = """import hashlib, json, signal, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import pricing

catalog = Path("catalog.bin").read_bytes()
item = @ITEM@
cost = int.from_bytes(catalog[2*item:2*item+2], "big")
quote = json.dumps({
    "commit": Path("revision").read_text(),
    "catalog": hashlib.sha256(catalog).hexdigest(),
    "rates": hashlib.sha256(pricing.rates).hexdigest(),
    "package": pricing.version,
    "cents": pricing.price(item, cost * @QUANTITY@) - @DISCOUNT@
}).encode()
marker = Path("marker").read_bytes()

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path not in ("/", "/quote"):
            return self.send_error(404)
        body = marker if self.path == "/" else quote
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

with ThreadingHTTPServer(("0.0.0.0", 80), Handler) as server:
    server.daemon_threads = False
    def stop(*_):
        threading.Thread(target=server.shutdown, daemon=True).start()
    signal.signal(signal.SIGTERM, stop)
    server.serve_forever(poll_interval=0.05)
"""
PACKAGE = """from pathlib import Path

version = @VERSION@
rates = Path(__file__).with_name("rates.bin").read_bytes()

def price(item, subtotal):
    index = 2 * (version * 131072 + item)
    basis_points = int.from_bytes(rates[index:index+2], "big") % 2500
    return subtotal + subtotal * basis_points // 10000
"""


@lru_cache(maxsize=6)
def rates(version):
    return hashlib.shake_256(f"rates-{version}".encode()).digest(4 * 1024**2)


def catalog(i):
    return hashlib.shake_256(f"catalog-{i}".encode()).digest(256 * 1024)


def expected(i, commit):
    version = i // 5 + 1
    items = catalog(i)
    table = rates(version)
    item = i * 4129
    off = version * 262144 + item * 2
    cost = int.from_bytes(items[2 * item : 2 * item + 2], "big") * (i % 7 + 1)
    rate = int.from_bytes(table[off : off + 2], "big") % 2500
    return {
        "package": version,
        "rates": hashlib.sha256(table).hexdigest(),
        "catalog": hashlib.sha256(items).hexdigest(),
        "commit": commit,
        "cents": cost * (10000 + rate) // 10000 - i * 3,
    }


def sources(repo, i, marker, base):
    version = i // 5 + 1
    dep = repo / "dep"
    app = repo / "app"
    dep.mkdir(exist_ok=True)
    app.mkdir(exist_ok=True)
    (dep / "__init__.py").write_text(PACKAGE.replace("@VERSION@", str(version)))
    (dep / "rates.bin").write_bytes(rates(version))
    (app / "server.py").write_text(
        SERVER.replace("@ITEM@", str(i * 4129))
        .replace("@QUANTITY@", str(i % 7 + 1))
        .replace("@DISCOUNT@", str(3 * i))
    )
    (app / "marker").write_bytes(marker)
    (app / "catalog.bin").write_bytes(catalog(i))
    (repo / ".dockerignore").write_text(".git\n")
    (repo / "Dockerfile").write_text(f"""FROM {base}
ARG RUN_ID
LABEL {LABEL}=$RUN_ID
WORKDIR /app
USER 65534:65534
CMD ["python", "-B", "server.py"]
COPY dep/ /app/pricing/
COPY app/ /app/
""")


def build(repo, i, session):
    revision = i % 3 + 1
    sources(repo, i, Path(f"data/body-{revision}").read_bytes(), PYTHON)
    w.command("git", "add", ".", cwd=repo)
    w.command(
        "git",
        "-c",
        "user.name=Bench",
        "-c",
        "user.email=bench@example.test",
        "commit",
        "-qm",
        f"Checkout change {i}",
        cwd=repo,
    )
    commit = w.command("git", "rev-parse", "HEAD", cwd=repo)
    with tempfile.TemporaryDirectory() as tmp:
        checkout = Path(tmp) / "source"
        w.command(
            "git",
            "clone",
            "-q",
            "--no-local",
            "--no-checkout",
            repo,
            checkout,
            cwd=repo,
        )
        w.command("git", "checkout", "-q", "--detach", commit, cwd=checkout)
        require(
            w.command("git", "rev-parse", "HEAD", cwd=checkout) == commit
            and not w.command("git", "status", "--porcelain", cwd=checkout),
            "dirty source",
        )
        (checkout / "app" / "revision").write_text(commit)
        for folder in ("app", "dep"):
            path = checkout / folder
            for file in path.iterdir():
                file.chmod(0o644)
                os.utime(file, (0, 0))
            path.chmod(0o755)
            os.utime(path, (0, 0))
        tag = f"{g.REGISTRY}:v{revision}"
        w.command(
            "docker",
            "build",
            "--pull=false",
            "--network=none",
            "--build-arg",
            f"RUN_ID={session}",
            "-t",
            tag,
            ".",
            cwd=checkout,
        )
    image = g.compare.inspect_image(tag)
    g.docker("push", tag)
    layers = json.loads(
        g.docker("image", "inspect", "--format", "{{json .RootFS.Layers}}", image)
    )
    base = json.loads(
        g.docker("image", "inspect", "--format", "{{json .RootFS.Layers}}", PYTHON)
    )
    require(
        base and layers[: len(base)] == base and len(layers) >= len(base) + 2,
        "unexpected layer graph",
    )
    return {
        "trial": i,
        "commit": commit,
        "image": image,
        "dependency_layer": layers[-2],
        "app_layer": layers[-1],
    }


def check_change(row, prior):
    i = row["trial"]
    require(
        ID.fullmatch(row["image"])
        and row["image"] == row["deploy"]["image"]
        and re.fullmatch("[0-9a-f]{40}", row["commit"])
        and row["quote"] == expected(i, row["commit"]),
        "wrong build or business result",
    )
    return c.analyze.release(row["deploy"], prior, 1 + i % 3, "kaien")


def promote(client, ctx, prior, src):
    revision = 1 + src["trial"] % 3
    g.docker("tag", src["image"], f"{g.REGISTRY}:v{revision}")
    deploy = g.switch("kaien", client, ctx, prior, revision)
    status, body = w.request(ctx, "/quote")
    require(status == 200, "quote unavailable")
    row = {**src, "deploy": deploy, "quote": json.loads(body)}
    check_change(row, prior)
    return row


def guard():
    g.isolated()
    require(
        g.socket.gethostname() == "lima-kaien-bench-kaien"
        and Path.cwd().resolve() == WORK
        and not Path("/etc/kaien/kaien.toml").exists()
        and re.fullmatch(
            "kaien-perf-[0-9a-f]{12}-server", Path("/run/nma-3062").read_text().strip()
        )
        and (WORK.parent / "current").read_text().strip() == "kaien"
        and (WORK.parent / "ready").exists()
        and Path("python.ref").read_text().strip() == PYTHON,
        "wrong disposable host",
    )
    require(
        "drop" in g.run("nft", "list", "table", "inet", "trial"), "missing firewall"
    )
    os.environ.pop("DOCKER_CONTEXT", None)
    os.environ["DOCKER_HOST"] = "unix:///var/run/docker.sock"


def protections(ids):
    require(
        len(ids) == len(set(ids)) == 30 and all(ID.fullmatch(x) for x in ids),
        "invalid build IDs",
    )
    return {
        "owned": [x for i, x in enumerate(ids) if i != UNATTRIBUTED],
        "current": [ids[-1]],
        "rollback": [ids[ROLLBACK]],
        "pinned": [ids[2]],
        "preview": [ids[7]],
        "in_flight": [ids[12]],
        "shared": [ids[16]],
    }


def discard(image, session):
    guard()
    require(ID.fullmatch(image), "requires exact image ID")
    label = g.docker(
        "image",
        "inspect",
        "--format",
        '{{index .Config.Labels "' + LABEL + '"}}',
        image,
    )
    require(label == session, "different benchmark owner")
    g.docker("image", "rm", "--no-prune", image)


def storage():
    """Measure separate stores without logging paths or container metadata."""
    mount = g.docker(
        "inspect",
        "--format",
        '{{range .Mounts}}{{if eq .Destination "/var/lib/registry"}}{{.Source}}{{end}}{{end}}',
        "bench-registry",
    )
    volumes = g.docker("volume", "ls", "-q").splitlines()
    paths = [
        g.docker("volume", "inspect", "--format", "{{.Mountpoint}}", v) for v in volumes
    ]
    require(
        mount in paths
        and all(
            Path(p).resolve().is_relative_to("/var/lib/docker/volumes") for p in paths
        ),
        "unexpected registry mount",
    )
    sizes = {p: int(g.run("du", "-sb", "--", p).split()[0]) for p in paths}
    logs = [
        g.docker("inspect", "--format", "{{.LogPath}}", v)
        for v in g.docker("ps", "-aq").splitlines()
    ]
    require(
        all(
            Path(p).resolve().is_relative_to("/var/lib/docker/containers") for p in logs
        ),
        "unexpected container logs",
    )
    return {
        "registry_bytes": sizes[mount],
        "other_volume_bytes": sum(sizes.values()) - sizes[mount],
        "log_bytes": sum(Path(p).stat().st_size for p in logs),
        "disk_used_bytes": shutil.disk_usage("/var/lib/docker").used,
    }


def drill(client, ctx, rows, phase):
    prior = 3
    for i in [ROLLBACK, 29]:
        src = {k: rows[i][k] for k in ("trial", "image", "commit")}
        row = promote(client, ctx, prior, src)
        c.save("replay", phase=phase, **row)
        prior = 1 + i % 3


def check_removal(pre, post, removed):
    require(
        set(post["images"]) == set(pre["images"]) - set(removed),
        "unexpected Docker inventory delta",
    )


def exercise():
    c.target = "kaien"
    guard()
    require(
        g.docker("ps", "-a", "--format", "{{.Names}}") == "bench-registry"
        and not Path("data/kaien-id").exists(),
        "needs fresh Kaien reset",
    )
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup("kaien")
    baseline = inventory()
    c.save(
        "baseline",
        snapshot=baseline,
        storage=storage(),
        base=g.compare.inspect_image(PYTHON),
    )
    session = secrets.token_hex(16)
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        w.command("git", "init", "-q", "--template=", "-b", "main", cwd=repo)
        for i in range(30):
            src = build(repo, i, session)
            row = promote(client, ctx, (i - 1) % 3 + 1 if i else None, src)
            c.save("build", **row)
            rows.append(row)
    ids = [r["image"] for r in rows]
    require(not set(ids).intersection(baseline["images"]), "output predates run")
    ledger = protections(ids)
    drill(client, ctx, rows, "before")
    g.groups("kaien", 1)
    pre = inventory()
    result = plan(pre, **ledger)
    c.save("dry_run", snapshot=pre, storage=storage(), ledger=ledger, plan=result)
    require(result["candidates"], "no eligible images")
    removed = []
    for image in result["candidates"]:
        current = inventory()
        check_removal(pre, current, removed)
        remaining = [key for key in ledger["owned"] if key not in removed]
        renewed = plan(current, **{**ledger, "owned": remaining})
        require(
            image in renewed["candidates"]
            and current["images"][ids[-1]]["containers"] == 1,
            "image state changed",
        )
        discard(image, session)
        removed.append(image)
    post = inventory()
    check_removal(pre, post, removed)
    c.save("cleanup", snapshot=post, storage=storage(), removed=removed)
    drill(client, ctx, rows, "after")
    g.groups("kaien", 1)
    final = inventory()
    check_removal(pre, final, removed)
    require(g.sample(ctx)["revision"] == 3, "wrong final revision")
    c.save("complete", snapshot=final, storage=storage())


def validate(rows):
    kinds = (
        ["baseline"]
        + ["build"] * 30
        + ["replay"] * 2
        + ["dry_run", "cleanup"]
        + ["replay"] * 2
        + ["complete"]
    )
    require(
        [r["kind"] for r in rows] == kinds
        and all(r["platform"] == "kaien" for r in rows),
        "missing or duplicate samples",
    )
    builds = rows[1:31]
    base = rows[0]
    pre, post = rows[33:35]
    final = rows[-1]
    require(base["base"] in base["snapshot"]["images"], "missing base")
    require([r["trial"] for r in builds] == list(range(30)), "out-of-order commits")
    ids = [r["image"] for r in builds]
    for key in ("commit", "app_layer"):
        require(len({r[key] for r in builds}) == 30, "duplicate build input")
    layers = [r["dependency_layer"] for r in builds]
    require(
        len(set(layers)) == 6
        and all(layer == layers[5 * (i // 5)] for i, layer in enumerate(layers)),
        "unexpected dependency reuse",
    )
    errors = 0
    for i, r in enumerate(builds):
        require(
            ID.fullmatch(r["app_layer"]) and ID.fullmatch(r["dependency_layer"]),
            "invalid layer",
        )
        count = check_change(r, (i - 1) % 3 + 1 if i else None)
        if i:
            errors += count
    for phase, pair in [("before", rows[31:33]), ("after", rows[35:37])]:
        for r, i, prior in zip(pair, [ROLLBACK, 29], [3, 1], strict=True):
            require(
                r["phase"] == phase
                and all(r[k] == builds[i][k] for k in ("trial", "commit", "image")),
                "wrong rollback target",
            )
            errors += check_change(r, prior)
    require(pre["ledger"] == protections(ids), "wrong protection set")
    result = plan(pre["snapshot"], **pre["ledger"])
    removed = post["removed"]
    require(
        removed and result == pre["plan"] and result["candidates"] == removed,
        "mismatched removal",
    )
    initial = set(base["snapshot"]["images"])
    all_images = set(pre["snapshot"]["images"])
    require(
        initial <= all_images and not initial.intersection(ids),
        "unexpected initial inventory",
    )
    # Count only new ancestors shown by Docker as builder intermediates.
    # Shared parent layers must never be added once per child.
    intermediates = set()
    images = pre["snapshot"]["images"]
    for image in ids:
        parent = images[image]["parent"]
        while parent and parent not in initial and parent not in intermediates:
            intermediates.add(parent)
            parent = images[parent]["parent"]
    for record in [base, pre, post, final]:
        require(
            set(record["storage"])
            == {"registry_bytes", "other_volume_bytes", "log_bytes", "disk_used_bytes"}
            and all(type(v) is int and v >= 0 for v in record["storage"].values()),
            "invalid storage counters",
        )
        require(
            type(record["snapshot"]["layer_bytes"]) is int
            and record["snapshot"]["layer_bytes"] >= 0,
            "missing layer size",
        )
    for record in [post, final]:
        check_removal(pre["snapshot"], record["snapshot"], removed)
    kept = [x for x in ids if x not in removed]
    for record in [pre, post, final]:
        images = record["snapshot"]["images"]
        require(
            images[ids[-1]]["containers"] == 1
            and sum(v["containers"] for v in images.values()) == 2,
            "wrong active inventory",
        )
    return {
        "builds": len(ids),
        "dependency_versions": len(set(layers)),
        "restored_trial": ROLLBACK,
        "rollback_checks": 2,
        "transition_probe_errors": errors,
        "removed": len(removed),
        "retained": len(kept),
        "dangling_before": sum(pre["snapshot"]["images"][k]["dangling"] for k in ids),
        "dangling_after": sum(post["snapshot"]["images"][k]["dangling"] for k in kept),
        "new_non_output_ids": len(all_images - initial - set(ids)),
        "builder_intermediate_ids": len(intermediates),
        "other_new_ids": len(all_images - initial - set(ids) - intermediates),
        "initial_ids": len(initial),
        "base_image_bytes": base["snapshot"]["images"][base["base"]]["size_bytes"],
        "new_layer_bytes": pre["snapshot"]["layer_bytes"]
        - base["snapshot"]["layer_bytes"],
        "candidate_unique_bytes": result["candidate_unique_bytes"],
        "retained_unattributed": ids[UNATTRIBUTED] in kept,
        "layer_bytes_released": pre["snapshot"]["layer_bytes"]
        - post["snapshot"]["layer_bytes"],
        "stores": {
            row["kind"]: {
                **row["storage"],
                "layer_bytes": row["snapshot"]["layer_bytes"],
            }
            for row in (base, pre, post, final)
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--exercise-disposable", action="store_true")
    mode.add_argument("--verify", type=Path)
    args = parser.parse_args()
    if args.exercise_disposable:
        exercise()
    else:
        print(
            json.dumps(
                validate([json.loads(r) for r in args.verify.read_text().splitlines()]),
                indent=2,
                sort_keys=True,
            )
        )
