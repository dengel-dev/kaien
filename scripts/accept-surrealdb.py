#!/usr/bin/env python3
"""Disposable Linux Docker acceptance for the pinned Community image."""
import base64
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

IMAGE = ("docker.io/surrealdb/surrealdb:v4.1.2@sha256:"
         "434464f9ec632a1ee250638f5b32e191b83f2636801918092aeaf33e5bc09e42")


def docker(*args, stdin=None, stdout=subprocess.PIPE):
    # Docker diagnostics and CLI output can contain credentials or database data.
    result = subprocess.run(["docker", *args], stdin=stdin, stdout=stdout,
                            stderr=subprocess.PIPE, check=False)
    if result.returncode:
        # Classify only fixed categories. Never print raw output, arguments or names.
        message = result.stderr.decode(errors="replace").lower()
        categories = (("unrecognized", "unsupported CLI option"),
                      ("unexpected argument", "unsupported CLI option"),
                      ("authentication", "authentication failure"),
                      ("unauthorized", "authentication failure"),
                      ("401", "authentication failure"),
                      ("403", "authorization failure"),
                      ("invalid url", "invalid endpoint"),
                      ("timed out", "timeout"),
                      ("connection refused", "connection refused"),
                      ("no such file", "file unavailable"),
                      ("permission denied", "permission denied"))
        reason = next((label for key, label in categories if key in message), "unclassified error")
        raise RuntimeError(f"Docker operation failed (exit {result.returncode}: {reason})")
    return result.stdout


def request(base, password, query=None, authenticated=True):
    headers = {"Accept": "application/json"}
    if authenticated:
        token = base64.b64encode(("root:" + password).encode()).decode()
        headers["Authorization"] = "Basic " + token
    if query is not None:
        headers.update({"Content-Type": "text/plain", "Surreal-NS": "app",
                        "Surreal-DB": "main"})
    req = urllib.request.Request(base + ("/sql" if query is not None else "/health"),
                                 data=query.encode() if query is not None else None,
                                 headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=5) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def wait_ready(base):
    for _ in range(90):
        try:
            if request(base, "", authenticated=False)[0] == 200:
                return
        except (OSError, urllib.error.URLError):
            pass
        time.sleep(1)
    raise RuntimeError("Health check timed out")


def sql(base, password, query):
    status, body = request(base, password, query)
    if status != 200:
        raise RuntimeError("Authenticated query failed")
    rows = json.loads(body)
    if not isinstance(rows, list) or not rows or any(r.get("status") != "OK" for r in rows):
        raise RuntimeError("Authenticated query returned an error")
    return rows


def main():
    if not sys.platform.startswith("linux"):
        sys.exit("Run on a disposable Linux Docker host.")
    prefix = "kaien-surreal-accept-" + uuid.uuid4().hex
    containers, volumes = [], []
    password = secrets.token_hex(32)
    target_password = secrets.token_hex(32)
    cleanup_failed = False
    stage = "prepare"
    try:
        with tempfile.TemporaryDirectory(prefix=prefix) as tmp:
            env_file = Path(tmp) / "credentials.env"
            fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write("SURREAL_USER=root\nSURREAL_PASS=" + password + "\n")

            target_env = Path(tmp) / "target-credentials.env"
            fd = os.open(target_env, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write("SURREAL_USER=root\nSURREAL_PASS=" + target_password + "\n")

            def create(suffix, credentials):
                volume = prefix + "-" + suffix + "-data"
                name = prefix + "-" + suffix
                docker("volume", "create", "--label", "kaien.accept=" + prefix, volume)
                volumes.append(volume)
                docker("create", "--name", name, "--label", "kaien.accept=" + prefix,
                       "--env-file", str(credentials), "--memory", "1024m", "--cpus", "1",
                       "--pids-limit", "128", "--publish", "127.0.0.1::8000",
                       "--mount", "type=volume,source=" + volume + ",target=/data",
                       IMAGE, "start", "surrealkv:/data/database")
                containers.append(name)
                docker("start", name)
                return name

            def endpoint(name):
                binding = docker("port", name, "8000/tcp").decode().strip()
                if not binding.startswith("127.0.0.1:") or "\n" in binding:
                    raise RuntimeError("Unexpected port binding")
                return "http://" + binding

            stage = "start source"
            source = create("source", env_file)
            base = endpoint(source)
            wait_ready(base)
            stage = "authentication"
            if sql(base, password, "RETURN 1;")[0].get("result") != 1:
                raise RuntimeError("Unexpected authenticated result")

            stage = "create fixture"
            sql(base, password, "DEFINE NAMESPACE app;")
            sql(base, password, "DEFINE DATABASE main;")
            sql(base, password, "CREATE fixture:one SET marker = 'acceptance';")

            stage = "pinned CLI query"
            with tempfile.TemporaryFile() as query_input:
                query_input.write(b"RETURN 1;\n")
                query_input.seek(0)
                response = docker("exec", "-i", source, "/surreal", "sql", "--endpoint",
                                  "ws://127.0.0.1:8000", "--namespace", "app",
                                  "--database", "main", "--json", stdin=query_input)
            if b"1" not in response or b"error" in response.lower():
                raise RuntimeError("Unexpected CLI query result")

            stage = "unauthorized query"
            status, body = request(base, "", "SELECT * FROM fixture;", authenticated=False)
            if status < 400:
                rows = json.loads(body)
                if not isinstance(rows, list) or not any(r.get("status") == "ERR" for r in rows):
                    raise RuntimeError("Unauthenticated query was accepted")


            def verify(url, credential):
                rows = sql(url, credential, "SELECT marker FROM fixture:one;")
                if rows[0].get("result") != [{"marker": "acceptance"}]:
                    raise RuntimeError("Fixture missing or incorrect")

            stage = "restart and verify"
            docker("stop", source)
            docker("start", source)
            base = endpoint(source)
            wait_ready(base)
            verify(base, password)

            stage = "export"
            backup = Path(tmp) / "backup.surql"
            with backup.open("wb") as f:
                docker("exec", source, "/surreal", "export", "--endpoint",
                       "http://127.0.0.1:8000", "--namespace", "app", "--database", "main",
                       stdout=f)
            if backup.stat().st_size == 0:
                raise RuntimeError("Empty export")

            stage = "restore"
            target = create("restore", target_env)
            target_base = endpoint(target)
            wait_ready(target_base)
            sql(target_base, target_password, "DEFINE NAMESPACE app;")
            sql(target_base, target_password, "DEFINE DATABASE main;")
            with backup.open("rb") as f:
                docker("exec", "-i", target, "/surreal", "import", "--endpoint",
                       "http://127.0.0.1:8000", "--namespace", "app", "--database", "main",
                       "/dev/stdin", stdin=f, stdout=subprocess.DEVNULL)
            verify(target_base, target_password)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        detail = str(error) if isinstance(error, RuntimeError) else type(error).__name__
        print("SurrealDB acceptance failed during " + stage + ": " + detail[:160], file=sys.stderr)
        return 1
    finally:
        # Only names successfully created by this invocation are removed.
        for name in reversed(containers):
            subprocess.run(["docker", "rm", "-f", name], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=False)
        for volume in reversed(volumes):
            subprocess.run(["docker", "volume", "rm", volume], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=False)
        try:
            remaining_containers = set(docker("ps", "-a", "--format", "{{.Names}}").decode().splitlines())
            remaining_volumes = set(docker("volume", "ls", "--format", "{{.Name}}").decode().splitlines())
            if remaining_containers.intersection(containers) or remaining_volumes.intersection(volumes):
                raise RuntimeError("Created resources remain")
        except (OSError, RuntimeError, subprocess.SubprocessError):
            print("Could not verify removal of all created resources.", file=sys.stderr)
            cleanup_failed = True
    if cleanup_failed:
        return 1
    print("SurrealDB acceptance passed: authentication, persistence and restore.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
