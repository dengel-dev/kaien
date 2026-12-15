"""One disposable fixture. Run from scripts/benchmarks as root inside a test VM."""

import concurrent.futures
import json
import socket
import ssl
import subprocess as sp
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import compare
from platform_api import DATA, IMAGE, Dokploy, Kaien, Local, isolated, require

APP = "app.test"
CLOCK = time.monotonic
STATUS_INTERVAL = 0.25
REGISTRY = IMAGE.rsplit(":", 1)[0]


def run(*args, **kw):
    return sp.check_output(args, timeout=300, text=True, **kw).strip()


def docker(*args, **kw):
    return run("docker", *args, **kw)


def ref(tag):
    return next(
        tag.rsplit(":", 1)[0] + "@" + line.split()[1]
        for line in Path("matched/images.lock").read_text().splitlines()
        if line.split()[0] == tag
    )


def name(i):
    return "benchmark" if not i else f"bench{i}"


def domain(i):
    return APP if not i else f"bench{i}.test"


def compose(i, image):
    return {"image": image, "container_name": name(i), "pull_policy": "never"}


def setup_compose():
    Path("Caddyfile").write_text("""{
    auto_https disable_redirects
    servers {
        protocols h1
    }
}
""")
    DATA.joinpath("compose.json").write_text(
        json.dumps(
            {
                "services": {
                    "proxy": {
                        "image": ref("caddy:2.11.9-alpine"),
                        "container_name": "bench-caddy",
                        "ports": ["443:443"],
                        "volumes": [
                            "../Caddyfile:/etc/caddy/Caddyfile:ro",
                            "./certs:/certs:ro",
                        ],
                    }
                }
            }
        )
    )


def dc(*args):
    return docker("compose", "-p", "bench", "-f", "data/compose.json", *args)


def add_compose(indices):
    path = DATA / "compose.json"
    obj = json.loads(path.read_text())
    with open("Caddyfile", "a") as config:
        for i in indices:
            obj["services"][name(i)] = compose(i, REGISTRY + ":v1" if i else IMAGE)
            config.write(
                f"https://{domain(i)} {{\n tls /certs/default.crt /certs/default.key\n reverse_proxy {name(i)}:80\n}}\n"
            )
    path.write_text(json.dumps(obj))
    dc("up", "-d")
    if indices[0]:
        docker(
            "exec", "bench-caddy", "caddy", "reload", "--config", "/etc/caddy/Caddyfile"
        )


def dokku(*args, **kw):
    kw.setdefault("stdin", sp.DEVNULL)
    return docker("exec", "-i", "bench-dokku", "dokku", *args, **kw)


def setup_dokku(i):
    app = name(i)
    dokku("apps:create", app)
    dokku("domains:set", app, domain(i))
    dokku("ports:set", app, "http:80:80")
    with open("data/certs/tls.tar", "rb") as certs:
        dokku("certs:add", app, stdin=certs)


def deploy_dokku(i, revision):
    return dokku("git:from-image", "--force", name(i), f"{REGISTRY}:v{revision}")


class Coolify(Local):
    def __init__(self):
        super().__init__()
        self.headers = {
            "Authorization": "Bearer " + Path("data/cool-token").read_text().strip()
        }

    def api(self, path, obj=None):
        return self.send("http://127.0.0.1:8000/api/v1/" + path, obj, self.headers)

    def setup(self):
        project = self.api("projects", {"name": "bench"})
        (server,) = self.api("servers")
        self.project = project["uuid"]
        self.server = server["uuid"]
        self.key = self.create(0)

    def create(self, i):
        opts = {
            "project_uuid": self.project,
            "server_uuid": self.server,
            "environment_name": "production",
            "name": name(i),
            "domains": "https://" + domain(i),
            "docker_registry_image_name": REGISTRY,
            "docker_registry_image_tag": "v1" if i else "current",
            "ports_exposes": "80",
            "instant_deploy": False,
        }
        return self.api("applications/dockerimage", opts)["uuid"]

    def launch(self, key):
        row = self.api("deploy", {"uuid": key})
        return row["deployments"][0]["deployment_uuid"]

    def deploy(self, marker):
        self.job = self.launch(self.key)

    def status(self, marker):
        status = self.api("deployments/" + self.job)["status"]
        return self.job, {"finished": "done", "failed": "error"}.get(status, status)


def setup(target):
    isolated()
    if target == "compose":
        setup_compose()
        return None
    if target == "dokku":
        setup_dokku(0)
        return None
    client = {
        "kaien": Kaien,
        "dokploy": lambda: Dokploy(register=True),
        "coolify": Coolify,
    }[target]()
    client.setup()
    return client


def sample(ctx, host=APP):
    compare.HOST = host
    return compare.probe(ctx)


def submit(target, revision, client, marker):
    if target == "compose":
        if revision == 0:
            add_compose([0])
        else:
            dc("up", "-d", "--no-deps", "--force-recreate", "benchmark")
    elif target == "dokku":
        deploy_dokku(0, revision)
    else:
        client.deploy(marker)


def switch(target, client, ctx, prior, revision):
    if target == "dokku":
        # Dokku can prune unused version tags between changes. Restore the
        # input from the local registry before publishing or starting the clock.
        docker("pull", f"{REGISTRY}:v{revision}")
    image = compare.publish(revision)
    before = sample(ctx)
    if prior is not None:
        require(
            before.get("revision") == prior and before.get("code") == 200,
            "unexpected baseline",
        )
    marker = "bench-" + uuid.uuid4().hex[:12]
    probes = []
    stable = 0
    first = terminal = ready = None
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        start = CLOCK()
        job = pool.submit(submit, target, revision, client, marker)
        next_check = 0
        while CLOCK() - start < 240:
            result = sample(ctx)
            t = CLOCK() - start
            probes.append(dict(t=t, **result))
            good = result.get("revision") == revision and result.get("code") == 200
            if good and first is None:
                first = t
            stable = stable + 1 if good else 0
            if stable == 5:
                ready = t
            elif not stable:
                ready = None
            if job.done() and terminal is None and t >= next_check:
                job.result()
                status = client.status(marker)[1] if client else "done"
                require(
                    status not in ("Failed", "failed", "error", "cancelled"),
                    "deploy failed",
                )
                if status in ("done", "Success"):
                    terminal = CLOCK() - start
                next_check = t + STATUS_INTERVAL
            if terminal and ready:
                if target == "dokku":
                    # Dokku wraps the input in a new local image. Check all
                    # inherited layers and retain the actual runtime identity.
                    ids = docker(
                        "ps", "-q", "--filter", "name=^/benchmark.web.1$"
                    ).splitlines()
                else:
                    ids = docker(
                        "ps", "-q", "--filter", "ancestor=" + image
                    ).splitlines()
                require(len(ids) == 1, "wrong image replica count")
                actual = docker("inspect", "--format", "{{.Image}}", ids[0])
                if target == "dokku":

                    def layers(tag):
                        return json.loads(
                            docker(
                                "image",
                                "inspect",
                                "--format",
                                "{{json .RootFS.Layers}}",
                                tag,
                            )
                        )

                    base = layers(image)
                    require(
                        base and layers(actual)[: len(base)] == base,
                        "wrong inherited layers",
                    )
                else:
                    require(actual == image, "wrong image")
                return {
                    "image": image,
                    "runtime": actual,
                    "first": first,
                    "ready": ready,
                    "terminal": terminal,
                    "probes": probes,
                    "revision": revision,
                    "previous": prior,
                }
            time.sleep(0.045)
    raise RuntimeError("release never stabilized")


def grow_one(target, client, i):
    if target == "kaien":
        opts = {
            "name": name(i),
            "domain": domain(i),
            "port": 80,
            "source": {"type": "Image", "image": REGISTRY, "tag": "v1"},
            "health_check": {
                "path": "/",
                "retries": 4,
                "timeout_secs": 2,
                "interval_secs": 1,
            },
        }
        api = "http://127.0.0.1:13900/api/apps"
        app = client.send(api, opts, client.headers)
        client.send(api + "/" + app["id"] + "/deploy", {}, client.headers)
    elif target == "dokploy":
        (project,) = client.call("project.all", None, True)
        app = client.call(
            "application.create",
            {
                "name": name(i),
                "environmentId": project["environments"][0]["environmentId"],
            },
        )
        key = app["applicationId"]
        client.call(
            "application.saveDockerProvider",
            {
                "applicationId": key,
                "dockerImage": REGISTRY + ":v1",
                "username": "",
                "password": "",
                "registryUrl": "",
            },
        )
        client.call(
            "domain.create",
            {
                "applicationId": key,
                "host": domain(i),
                "path": "/",
                "port": 80,
                "https": True,
                "certificateType": "none",
            },
        )
        client.call("application.deploy", {"applicationId": key, "title": name(i)})
    elif target == "dokku":
        setup_dokku(i)
        deploy_dokku(i, 1)
    else:
        client.launch(client.create(i))


def grow(target, client, ctx, n, count):
    if target == "compose" and count > n:
        add_compose(list(range(n, count)))
    else:
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda i: grow_one(target, client, i), range(n, count)))
    end = CLOCK() + 600
    for i in range(count):
        while True:
            result = sample(ctx, domain(i))
            if result.get("code") == 200 and result.get("revision") == 1:
                break
            require(CLOCK() < end, "density check timed out " + name(i))
            time.sleep(0.5)
    # Allow rolling deployments to retire the previous container before
    # capturing any resource window. Never silently omit a live replica.
    deadline = CLOCK() + 150
    while True:
        time.sleep(5)
        try:
            groups(target, count)
            break
        except RuntimeError:
            if CLOCK() >= deadline:
                raise


def groups(target, count):
    root = Path("/sys/fs/cgroup/system.slice")
    paths = {
        "engine": [root / "docker.service", root / "containerd.service"],
        "apps": [],
    }
    if target == "kaien":
        paths["kaien"] = [root / "kaien-bench.service"]
    for row in docker(
        "ps", "--no-trunc", "--format", "{{.ID}} {{.Names}}"
    ).splitlines():
        ident, key = row.split()
        if key == "bench-registry":
            continue
        service = key.split(".")[0]
        if service not in (
            "bench-dokku",
            "bench-caddy",
            "dokploy",
            "dokploy-traefik",
            "dokploy-postgres",
            "coolify",
            "coolify-db",
            "coolify-redis",
            "coolify-proxy",
            "coolify-sentinel",
        ):
            service = "apps"
        paths.setdefault(service, []).append(root / ("docker-" + ident + ".scope"))
    require(
        len(paths["apps"]) == count, "wrong running container count " + str(list(paths))
    )
    return {k: sorted(v) for k, v in paths.items()}


def snapshot(paths):
    data = {}
    for key, items in paths.items():
        stats = [compare.stats(p) for p in items]
        data[key] = {k: sum(r[k] for r in stats) for k in stats[0]}
    return {"t": CLOCK(), "data": data}


def serve(target):
    isolated()
    require(socket.gethostname() == "lima-kaien-bench-" + target, "wrong fixture")
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = setup(target)
    count = 1
    prior = None
    for line in sys.stdin:
        op, *args = line.strip().split()
        if op == "deploy":
            revision = int(args[0])
            result = switch(target, client, ctx, prior, revision)
            prior = revision
        elif op == "drill":
            # A healthy HTTP server returning the wrong release is a semantic
            # failure. The harness detects it and requests a compensating deploy.
            require(prior == 1 and count == 1, "wrong drill baseline")
            bad = switch(target, client, ctx, prior, 2)
            observed = sample(ctx)
            require(
                observed["code"] == 200 and observed["revision"] == 2,
                "wrong drill response",
            )
            detected = CLOCK()
            restore = switch(target, client, ctx, 2, 1)
            elapsed = CLOCK() - detected
            require(sample(ctx)["revision"] == 1, "recovery failed")
            result = {"bad": bad, "restore": restore, "recovery_s": elapsed}
        elif op == "grow":
            new = int(args[0])
            grow(target, client, ctx, count, new)
            count = new
            result = count
        elif op == "begin":
            require(sample(ctx)["revision"] == 1, "missing route")
            paths = groups(target, count)
            result = snapshot(paths)
        elif op == "stats":
            result = snapshot(paths)
        elif op == "end":
            require(paths == groups(target, count), "containers changed")
            after = sample(ctx)
            result = after["code"] == 200 and after["revision"] == 1
        else:
            raise ValueError(op)
        print(json.dumps(result), flush=True)


if __name__ == "__main__":
    serve(sys.argv[1])
