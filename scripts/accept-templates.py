#!/usr/bin/env python3
"""Exercise pinned Score and local source templates on disposable Linux."""
import argparse
import base64
import importlib.util
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


linux = load("accept_linux", ROOT / "scripts/accept-linux.py")
status = load("status_example", ROOT / "examples/deployment-status/status.py")
require, command, docker = linux.require, linux.command, linux.docker


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--publication-repository", help=(
        "Optional existing public Dengel Git clone URL for full publication testing. "
        "Must have a compatible HTTP workload. Never writes to the remote."))
    parser.add_argument("--publication-subdirectory", default=".",
                        help="Configured repository-relative source directory")
    parser.add_argument("--publication-port", type=int, default=80,
                        help="HTTP workload port (default 80)")
    parser.add_argument("--publication-marker", help="Expected text in public fixture HTTPS response")
    parser.add_argument("--publication-only", action="store_true",
                        help="Only check the actual public publication and receiver")
    parser.add_argument("--extra-apps", action="store_true", help=(
        "Only qualify the catalog's pinned httpd, caddy and whoami app candidates."))
    parser.add_argument("--hello-apps", action="store_true", help=(
        "Only qualify the catalog's Node, Python and Go source app candidates."))
    args = parser.parse_args()
    if args.extra_apps and args.hello_apps:
        parser.error("--hello-apps must run separately from --extra-apps")
    source_only = args.extra_apps or args.hello_apps
    if source_only and (args.publication_repository or args.publication_only):
        parser.error("app qualification modes must run separately from publication testing")
    if args.publication_only and not args.publication_repository:
        parser.error("--publication-only requires --publication-repository")
    if not args.publication_repository and (args.publication_subdirectory != "."
            or args.publication_port != 80 or args.publication_marker is not None):
        parser.error("publication configuration requires --publication-repository")
    if not 1 <= args.publication_port <= 65535:
        parser.error("--publication-port must be between 1 and 65535")
    directory_parts = Path(args.publication_subdirectory).parts
    if Path(args.publication_subdirectory).is_absolute() or ".." in directory_parts:
        parser.error("--publication-subdirectory must be repository-relative")
    binary = str(args.binary.resolve(strict=True))
    require(sys.platform.startswith("linux") and Path("/var/run/docker.sock").is_socket(),
            "run inside a disposable Linux VM with Docker")
    require(not Path("/etc/kaien/kaien.toml").exists(), "use an empty host")
    require(not docker("ps", "-aq", "--filter", "label=kaien.managed=true"),
            "use an isolated Docker daemon with no managed apps")
    for port in (8080, 7800, 18443, 13900, 18080):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("0.0.0.0", port))
    for key in list(os.environ):
        if key == "KAIEN_BUILDKIT_HOST":
            continue
        if key.startswith(("KAIEN_", "DOCKER_", "GIT_")) or key.lower().endswith("_proxy"):
            del os.environ[key]
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
                      RUST_LOG="warn", PYTHONDONTWRITEBYTECODE="1")
    catalog = {item["id"]: item for item in
               json.loads((ROOT / "templates/catalog.json").read_text())["templates"]}
    nginx = catalog["nginx"]["source"]["image"]
    if args.extra_apps:
        names = ("httpd", "caddy", "whoami")
    elif args.hello_apps:
        names = ("hello-node", "hello-python", "hello-go")
    elif args.publication_only:
        names = ("git",)
    else:
        names = ("app", "git")
    cert_domains = ",".join("DNS:" + name + ".test" for name in ("admin", *names))

    with tempfile.TemporaryDirectory(prefix="kaien-templates-") as directory:
        root = Path(directory)
        old_cwd = Path.cwd()
        os.chdir(root)
        harness = linux.Harness(binary)
        try:
            Path("data/certs").mkdir(parents=True)
            command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                    "-addext", "subjectAltName=" + cert_domains,
                    "-keyout", "data/certs/default.key", "-out", "data/certs/default.crt")
            key = base64.b64encode(secrets.token_bytes(32)).decode()
            config = Path("kaien.toml")
            config.write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{key}"
acme_email = "ops@example.test"
acme_staging = true
cli_token = "{harness.token}"
data_dir = "{root}/data"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900
''')
            if not source_only:
                if args.publication_repository:
                    repository = args.publication_repository
                    require(repository.startswith("https://git.dengel.dev/")
                            and repository.endswith(".git") and "@" not in repository,
                            "expected existing public Dengel clone URL")
                else:
                    fixture = root / "git-fixture"
                    fixture.mkdir()
                    command("git", "init", "-q", "-b", "main", cwd=fixture)
                    (fixture / "Dockerfile").write_text(
                        f"FROM {nginx}\nCOPY index.html /usr/share/nginx/html/index.html\n")
                    (fixture / "index.html").write_text("kaien-template-acceptance\n")
                    command("git", "add", ".", cwd=fixture)
                    command("git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture",
                            "-c", "commit.gpgsign=false", "commit", "-qm", "fixture", cwd=fixture)
                    commit = command("git", "rev-parse", "HEAD", cwd=fixture)
                    repository = str(fixture)
                with config.open("a") as output:
                    output.write("\n[git_sources.git]\nrepository = " + json.dumps(repository)
                                 + '\nbranch = "main"\n')
                    if args.publication_repository:
                        output.write("auto_deploy = true\nsubdirectory = "
                                     + json.dumps(args.publication_subdirectory) + "\n")
            harness.start()

            def read(*parts):
                if parts[0] in {"publication", "deploy"}:
                    return json.loads(command(binary, *parts, "--config", str(config.resolve())))
                return json.loads(command(binary, *parts))

            def deploy(*parts, timeout=600):
                result = json.loads(command(binary, "deploy", *parts, "--yes",
                                            "--view", "developer", "--config",
                                            str(config.resolve()), timeout=timeout))
                require(result.get("verified") is True, "deployment receipt not verified")
                return result

            def verify_app(name, domain, result, markers):
                app = read("apps", "status", name)
                harness.ids[name] = app["id"]
                deployment_id = result["deployment_id"]
                receipt = next(item for item in read("apps", "receipts", name)
                               if item["id"] == deployment_id)
                container, = linux.containers(app["id"])
                actual_image = docker("inspect", "-f", "{{.Image}}", container)
                require(receipt["image_digest"] == actual_image, "receipt/runtime image differs")
                require(app["status"]["health"] == "Healthy", name + " not healthy")
                proof = read("apps", "verify-receipt", name, deployment_id)
                require(proof["verified"] is True and proof["receipt_id"] == deployment_id,
                        "receipt signature or identity mismatch")
                response = linux.serving(domain)
                require(all(marker in response for marker in markers),
                        "expected " + name + " response markers absent on HTTPS")
                return deployment_id, actual_image, container

            def score_app(template, name, markers):
                image = catalog[template]["source"]["image"]
                score = root / (name + "-score.yaml")
                score.write_text(f'''apiVersion: score.dev/v1b1
metadata:
  name: {name}
containers:
  web:
    image: {image}
    readinessProbe:
      httpGet:
        path: /
        port: 80
        scheme: HTTP
service:
  ports:
    http:
      port: 80
''')
                domain = name + ".test"
                result = deploy("--score-file", str(score), "--name", name,
                                "--domain", domain)
                deployment_id, actual_image, _ = verify_app(name, domain, result, markers)
                print(json.dumps({"test": template + "_score", "result": "pass", "source": image,
                                  "deployment_id": deployment_id,
                                  "image_digest": actual_image}), flush=True)

            if args.hello_apps:
                command(binary, "doctor", "--builder", "railpack")
                for name, runtime, marker in (
                    ("hello-node", "node", "kaien-node-ready"),
                    ("hello-python", "python", "kaien-python-ready"),
                    ("hello-go", "go", "kaien-go-ready"),
                ):
                    template = catalog[name]
                    source = template["source"]
                    require(source["type"] == "example" and not source["image_input"],
                            "expected a local source example")
                    project = (ROOT / source["path"]).resolve(strict=True)
                    require(project == ROOT / "examples" / name,
                            "unexpected source directory")
                    domain = name + ".test"
                    builder = "dockerfile" if runtime == "go" else "railpack"
                    result = deploy(str(project), "--builder", builder,
                                    "--name", name, "--domain", domain, "--port", "8080",
                                    "--health-path", "/", timeout=2400)
                    deployment_id, actual_image, container = verify_app(
                        name, domain, result, (marker,))
                    require(linux.serving(domain) == marker, "unexpected response body")
                    if runtime == "go":
                        actual_version = command("curl", "--silent", "--show-error", "--fail",
                            "--resolve", f"{domain}:18443:127.0.0.1",
                            "--cacert", "data/certs/default.crt", f"https://{domain}:18443/version")
                        expected = "go" + template["version"]
                    else:
                        version_args = ("--version",) if runtime == "node" else (
                            "-c", "import platform; print(platform.python_version())")
                        expected = ("v" if runtime == "node" else "") + template["version"]
                        actual_version = docker("exec", container, runtime, *version_args)
                    require(actual_version == expected, "runtime version differs from catalog")
                    command(binary, "apps", "stop", name)
                    require(not linux.containers(harness.ids[name]), "app containers remain after stop")
                    command(binary, "apps", "delete", name, "--yes")
                    require(not any(app["name"] == name for app in harness.cli("list")),
                            "app registration remains after delete")
                    response_status = command(
                        "curl", "--silent", "--noproxy", "*", "--max-time", "3",
                        "--resolve", f"{domain}:18443:127.0.0.1",
                        "--cacert", "data/certs/default.crt", "--output", "/dev/null",
                        "--write-out", "%{http_code}", f"https://{domain}:18443/")
                    require(response_status == "502",
                            "deleted app did not return Linux proxy's no-route status: " + response_status)
                    print(json.dumps({"test": name + "_" + builder, "result": "pass",
                                      "runtime_version": actual_version,
                                      "deployment_id": deployment_id,
                                      "image_digest": actual_image, "teardown": "pass"}), flush=True)
                return

            if args.extra_apps:
                score_app("httpd", "httpd", ("It works!",))
                score_app("caddy", "caddy", ("Congratulations!", "Caddy"))
                score_app("whoami", "whoami", ("Hostname:", "IP:", "Host: whoami.test"))
                # Diagnostic endpoints are only needed for the synthetic request.
                command(binary, "apps", "stop", "whoami")
                require(not linux.containers(harness.ids["whoami"]),
                        "diagnostic app did not stop")
                return

            if not args.publication_only:
                score_app("nginx", "app", ("Welcome to nginx!",))

            result = deploy("--source", "git", "--name", "git", "--domain",
                            "git.test", "--port", str(args.publication_port), "--health-path", "/")
            app = read("apps", "status", "git")
            harness.ids["git"] = app["id"]
            receipt = next(item for item in read("apps", "receipts", "git")
                           if item["id"] == result["deployment_id"])
            if not args.publication_repository:
                require(receipt["commit"] == commit, "local fixture receipt commit mismatch")
                require(linux.serving("git.test") == "kaien-template-acceptance",
                        "local Git fixture not served")
            else:
                commit = result["git"]["commit"]
                require(receipt["commit"] == commit, "published deployment commit mismatch")
                response = linux.serving("git.test")
                if args.publication_marker is not None:
                    require(args.publication_marker in response,
                            "expected publication response marker absent on HTTPS")
                # The collector cross-checks both real publication views. The
                # operator control view carries deployment_id; sources has the
                # detail receipt_id and serving_commit.

            def observation_read(*parts):
                if parts[0] == "publication" and not args.publication_repository:
                    # No public Dengel publication can be created by this harness.
                    # Only this input is synthetic; runtime and receipt reads are real.
                    return {"state": "watching", "deployment_id": result["deployment_id"],
                            "drained": True}
                if parts[0] == "deploy" and not args.publication_repository:
                    return {"sources": [{"name": "git", "publication": {
                        "state": "watching", "receipt_id": result["deployment_id"],
                        "serving_commit": commit, "commit": commit}}]}
                return read(*parts)

            try:
                event = status.collect(observation_read, "git")
            except (status.Unavailable, KeyError, TypeError, ValueError, AttributeError):
                if args.publication_repository:
                    control = read("publication", "git", "status")
                    sources = read("deploy", "--list-sources", "--view", "developer")
                    matches = [item for item in sources.get("sources", [])
                               if item.get("name") == "git"]
                    detail = matches[0].get("publication", {}) if len(matches) == 1 else {}
                    allowed = {"watching", "unchanged", "review_required", "deploying",
                               "paused", "draining", "unavailable", "awaiting_approval",
                               "paused_unbound"}
                    def summary(item):
                        state = item.get("state")
                        return {"state": state if state in allowed else "unknown",
                                "fields": sorted(set(item) & {"state", "deployment_id",
                                    "drained", "receipt_id", "serving_commit", "commit",
                                    "job_id", "generation"})}
                    print(json.dumps({"publication_control": summary(control),
                                      "publication_detail": summary(detail)}), file=sys.stderr)
                raise
            require(event["serving_commit"] == commit, "serving revision mismatch")
            require(event["receipt_id"] == result["deployment_id"], "receipt mismatch")
            database = root / "observations.db"
            require(status.receive(database, event), "receiver did not record event")
            require(not status.receive(database, event), "duplicate was recorded")
            with sqlite3.connect(database) as db:
                require(db.execute("SELECT COUNT(*) FROM observations").fetchone()[0] == 1,
                        "receiver contains duplicate observations")
            print(json.dumps({"test": "deployment_status", "result": "pass",
                              "publication": "live" if args.publication_repository
                              else "synthetic input; real controller receipt and runtime",
                              **event}), flush=True)
        finally:
            # Discover apps created even if the deploy failed before returning.
            if harness.process and harness.process.poll() is None:
                for app in harness.cli("list"):
                    if app["name"] in names:
                        harness.ids[app["name"]] = app["id"]
            try:
                harness.cleanup()
            finally:
                os.chdir(old_cwd)


if __name__ == "__main__":
    main()
