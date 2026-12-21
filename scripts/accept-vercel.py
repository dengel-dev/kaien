#!/usr/bin/env python3
"""Exercise the migration contract on a fresh isolated Linux Docker host."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import secrets
import shlex
import shutil
import ssl
import sys
import tempfile
import urllib.error
import urllib.request

from argon2 import PasswordHasher

support = runpy.run_path(str(Path(__file__).with_name("accept-previews.py")))
Fixture, run, require, wait_for = (support[key] for key in ("Fixture", "run", "require", "wait_for"))


class MigrationFixture(Fixture):
    def exercise(self):
        origin = Path(__file__).resolve().parents[1] / "examples" / "vercel"
        certs = self.data / "certs"
        password = secrets.token_urlsafe(24)
        text = self.config.read_text().replace("preview_first = true", "preview_first = false")
        text = text.replace('admin_password_hash = ""', f'admin_password_hash = "{PasswordHasher().hash(password)}"')
        text += f'''
[preview_web]
domain = "preview.test"
bind = "127.0.0.1:18444"
certificate = "{certs / 'default.crt'}"
key = "{certs / 'default.key'}"
'''
        examples = []
        railpack_next = self.railpack_next
        browser_dir = self.browser_dir
        for path in sorted(origin.rglob("expected.json")):
            expected = json.loads(path.read_text())
            alias = path.parent.name
            if self.only and alias not in self.only:
                continue
            if (railpack_next or browser_dir or self.tui_next) and alias != "next":
                continue
            repo = self.path / ("source-" + alias)
            shutil.copytree(path.parent, repo)
            if railpack_next:
                (repo / "Dockerfile").unlink()
            run("git", "init", "--template=", "-q", "-b", "main", repo)
            run("git", "add", ".", cwd=repo)
            run("git", "-c", "user.name=Preview", "-c", "user.email=preview@example.test",
                "commit", "-qm", "fixture", cwd=repo)
            sha = run("git", "rev-parse", "HEAD", cwd=repo)
            env_path = self.path / f"{alias}.env"
            env_path.write_text("".join(f"{key}={value}\n" for key, value in expected.get("preview_env", {}).items()))
            env_path.chmod(0o600)
            text += f'''
[preview_sources.{alias}]
repository = "{repo}"
migration = "none"
ttl_seconds = 1800
web_port = 8080
vercel = true
preview_env_file = "{env_path}"
'''
            examples.append((alias, sha, expected))
        if self.only:
            require(set(self.only) == {alias for alias, _, _ in examples}, "Selected fixture missing")
        self.config.write_text(text)
        self.start()
        login = urllib.request.Request(self.base + "/api/auth/login",
                                       json.dumps({"password": password}).encode(),
                                       {"Content-Type": "application/json"})
        with self.opener.open(login, timeout=10) as r:
            require(r.status == 200, "Fixture login failed")
            admin_cookie = r.headers["Set-Cookie"].split(";")[0]
        tls = urllib.request.build_opener(urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl._create_unverified_context()), NoRedirect())
        for alias, sha, expected in examples:
            plan = self.api(action="migration_plan", source=alias, expected_commit=sha)
            if "blocked" in expected:
                require(plan["status"] == "blocked" and not plan.get("plan_hash"), "Unsupported project passed")
                print("PASS blocked migration", alias, flush=True)
                continue
            require(plan["status"] == "ready" and plan["commit"] == sha, f"Blocked migration: {alias}")
            if railpack_next:
                require(plan["builder"] == "railpack", "Expected Railpack without Dockerfile")
            if browser_dir:
                # The controller stays on the disposable host. Send ready.json
                # privately to the browser operator over the existing tunnel.
                browser_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
                require(browser_dir.is_dir() and browser_dir.stat().st_uid == os.geteuid()
                        and browser_dir.stat().st_mode & 0o077 == 0,
                        "Use an owner-only browser handoff directory")
                ready = browser_dir / "ready.json"
                passed = browser_dir / "browser-passed"
                require(not ready.exists() and not passed.exists(), "Browser handoff already exists")
                payload = dict(source=alias, commit=sha, password=password,
                               admin="https://admin.test:18443", preview_domain="preview.test:18444")
                fd = os.open(ready, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
                try:
                    with os.fdopen(fd, "w") as out:
                        json.dump(payload, out)
                    print("WAIT browser migration handoff", flush=True)
                    wait_for(passed.exists, 600)
                    evidence = json.loads(passed.read_text())
                    require(evidence.get("commit") == sha and evidence.get("source") == alias,
                            "Browser handoff identity mismatch")
                    rows = self.api()["previews"]
                    require(any(row["id"] == evidence.get("id") and row["source"] == alias
                                and row["commit"] == sha and row["status"] == "ready" for row in rows),
                            "Browser did not create the reviewed preview")
                    self.ids.add(evidence["id"])
                    print("PASS browser migration handoff", flush=True)
                finally:
                    ready.unlink(missing_ok=True)
            if self.tui_next:
                self.tui_migration(alias, sha)
            self.api(action="migration_create",source=alias,expected_commit=sha,plan_hash="wrong",confirm=True,expected=400)
            item = self.api(action="migration_create",source=alias,expected_commit=sha,plan_hash=plan["plan_hash"],confirm=True)
            pid = item["id"]
            self.ids.add(pid)
            require(item["status"] == "ready" and item["commit"] == sha, f"Preview unavailable: {alias}")
            container = "kaien-preview-" + pid + "-web"
            info = json.loads(run("docker", "inspect", container))[0]
            require(info["Image"] == item["image_digest"] and not info["HostConfig"]["PortBindings"],
                    "Wrong preview image or exposed port")
            replay = self.api(action="migration_create",source=alias,expected_commit=sha,plan_hash=plan["plan_hash"],confirm=True)
            require(replay["id"] == pid, "Replayed migration built a second container")
            self.api(action="request",id=pid,expected=400)
            with self.opener.open(urllib.request.Request(self.base + f"/api/previews/{pid}/browse",
                data=b"",headers={"Cookie":admin_cookie}),timeout=10) as r:
                ticket = re.search(r"#([0-9a-f-]{36})",r.read().decode()).group(1)
            host = f"{pid}.preview.test:18444"
            def get(path,cookie=None,data=None):
                headers={"Host":host}
                if cookie:headers["Cookie"]=cookie
                req=urllib.request.Request("https://127.0.0.1:18444"+path,data=data,headers=headers)
                try:return tls.open(req,timeout=10)
                except urllib.error.HTTPError as error:return error
            with get("/") as r:require(r.status==401,"Anonymous migration preview was accessible")
            with get("/.kaien/start",data=ticket.encode()) as r:
                require(r.status == 204,"Preview grant failed")
                cookie=r.headers["Set-Cookie"].split(";")[0]
            for path,(code,marker) in expected["native"].items():
                with get(path,cookie) as r:
                    body=r.read().decode()
                    require(r.status == code and marker in body,f"{alias} native route {path}")
                    if path=="/":
                        require(r.headers.get("X-Robots-Tag")=="noindex","Missing translated header")
                        if expected.get("preview_env"):require(expected["preview_env"]["GREETING"] in body,"Missing preview variable")
            with get("/old?x=1",cookie) as r:
                require(r.status==307 and r.headers["Location"]=="/?x=1","Wrong migration redirect")
            with get("/welcome",cookie) as r:
                require(r.status==200 and expected["native"]["/"][1] in r.read().decode(),"Wrong migration rewrite")
            self.api(action="destroy",id=pid,confirm=True)
            with get("/",cookie) as r:require(r.status==404,"Discarded preview still accessible")
            wait_for(lambda: not run("docker", "ps", "-aq", "--filter", "name=^/" + container + "$"), 60)
            print("PASS migrated", alias, sha, item["image_digest"], flush=True)


    def tui_migration(self, alias, sha):
        # A private tmux socket keeps all interaction away from other sessions.
        socket = "kaien-accept-" + secrets.token_hex(12)
        session = "migration"
        def tmux(*args):
            return run("tmux", "-L", socket, "-f", "/dev/null", *args, timeout=15)
        def keys(*args):
            tmux("send-keys", "-t", session + ":0.0", *args)
        def screen():
            return tmux("capture-pane", "-p", "-t", session + ":0.0")
        def contains(text):
            return text in screen()
        try:
            # Config is discovered in the working directory.
            tmux("new-session", "-d", "-s", session, "-x", "180", "-y", "90",
                 "-c", str(self.path), shlex.join([str(self.binary), "tui"]))
            wait_for(lambda: contains("Previews"), 30)
            keys("P")
            wait_for(lambda: contains("No private previews yet."), 30)
            keys("c")
            wait_for(lambda: contains("Saved sources"), 30)
            # Select the named source, using the visible list order.
            sources = self.api()["sources"]
            index = next(i for i, source in enumerate(sources) if source["name"] == alias)
            for _ in range(index):
                keys("Down")
            keys("Enter")
            wait_for(lambda: contains("Full Git commit"), 30)
            keys("-l", sha)
            keys("Enter")
            wait_for(lambda: contains("Review Vercel migration") and contains("Type yes to create private preview"), 60)
            require(sha in screen(), "TUI review did not display the pinned commit")
            require(not self.api()["previews"], "TUI created a preview before consent")
            keys("-l", "yes")
            keys("Enter")
            wait_for(lambda: any(p["source"] == alias and p["commit"] == sha
                                 and p["status"] == "ready" for p in self.api()["previews"]), 900)
            candidate = next(p for p in self.api()["previews"]
                             if p["source"] == alias and p["commit"] == sha and p["status"] == "ready")
            self.ids.add(candidate["id"])
            wait_for(lambda: contains(candidate["id"]) and contains(sha) and contains("ready"), 30)
            print("PASS TUI migration", alias, sha, flush=True)
        finally:
            # Never target the default tmux server or another session.
            try:
                tmux("kill-session", "-t", session)
            except Exception:
                pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


if __name__ == "__main__":
    require(sys.platform.startswith("linux") and os.geteuid()==0,"Use a disposable Linux host")
    require(os.getenv("KAIEN_TEST_DISPOSABLE")=="1" and not Path("/etc/kaien/kaien.toml").exists(),
            "Use KAIEN_TEST_DISPOSABLE=1 on a fresh isolated fixture only")
    require(not run("docker","ps","-aq"),"Refusing a nonempty Docker host")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--railpack-next", action="store_true")
    parser.add_argument("--only", choices=["astro", "next", "nuxt", "sveltekit", "web", "unsupported"],
                        action="append", help="Run selected example aliases only")
    operator = parser.add_mutually_exclusive_group()
    operator.add_argument("--tui-next", action="store_true", help="Exercise Next migration through tmux")
    operator.add_argument("--browser-dir", type=Path, help="Private browser handoff directory on this host")
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        f=MigrationFixture(Path(tmp),args.binary.resolve())
        f.only = args.only
        f.railpack_next = args.railpack_next
        f.tui_next = args.tui_next
        f.browser_dir = args.browser_dir
        try:
            f.prepare()
            f.exercise()
        finally:
            f.close()
