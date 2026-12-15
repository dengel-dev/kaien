"""Client for the disposable local Dokploy and Kaien benchmark fixtures."""
import http.cookiejar
import json
import os
from pathlib import Path
import secrets
import socket
import urllib.error
import urllib.parse
import urllib.request

DATA = Path("data")
IMAGE = "127.0.0.1:5000/benchmark:current"
HOST = "app.test"
DOKPLOY = "http://localhost:3000"
KAIEN = "http://127.0.0.1:13900/api"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def isolated():
    require(os.geteuid() == 0 and socket.gethostname().startswith(
        ("lima-kaien-accept-", "kaien-accept-", "lima-kaien-bench-", "kaien-bench-")),
        "Use an isolated benchmark VM")
    require((DATA / "certs/default.crt").is_file(), "Run fixture.sh first")
    os.umask(0o077)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


class Local:
    def __init__(self):
        isolated()
        self.session = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect,
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def send(self, url, post=None, headers=None):
        body = json.dumps(post).encode() if post is not None else None
        headers = {"Content-Type": "application/json", **(headers or {})}
        req = urllib.request.Request(url, data=body, headers=headers)
        try:
            with self.session.open(req, timeout=30) as reply:
                return json.load(reply)
        except urllib.error.HTTPError as error:
            info = error.read()
            # Don't include access tokens, cookie values, request or response bodies.
            detail = ""
            try:
                payload = json.loads(info)
                detail = payload.get("code") or payload.get("error", {}).get("json", {}).get("data", {}).get("code", "")
            except (ValueError, AttributeError):
                pass
            raise RuntimeError(f"{url.split('?')[0]} returned {error.code} {detail}") from None


class Dokploy(Local):
    def __init__(self, register=False):
        super().__init__()
        password = DATA / "dokploy-password"
        if register:
            with password.open("x") as f:
                f.write(secrets.token_urlsafe(34) + "!1aA")
        auth = dict(email="operator@example.test", password=password.read_text())
        if register:
            self.send(DOKPLOY + "/api/auth/sign-up/email",
                      dict(**auth, name="Test", lastName="Operator"), {"Origin": DOKPLOY})
        self.send(DOKPLOY + "/api/auth/sign-in/email", auth, {"Origin": DOKPLOY})

    def call(self, operation, obj, query=False):
        url = DOKPLOY + "/api/trpc/" + operation
        body = {"json": obj}
        if query:
            url += "?" + urllib.parse.urlencode({"input": json.dumps(body)})
        data = self.send(url, None if query else body, {"Origin": DOKPLOY})
        return data["result"]["data"]["json"]

    def setup(self):
        require(not self.call("project.all", None, True), "Use a fresh Dokploy instance")
        self.call("project.create", dict(name="Benchmark"))
        project, = self.call("project.all", None, True)
        app = self.call("application.create", dict(name="Benchmark",
                        environmentId=project["environments"][0]["environmentId"]))
        self.configure(app)

    def configure(self, app):
        key = app["applicationId"]
        self.call("application.saveDockerProvider", dict(applicationId=key, dockerImage=IMAGE,
                  username="", password="", registryUrl=""))
        self.call("domain.create", dict(applicationId=key, host=HOST, path="/", port=80,
                  https=True, certificateType="none"))
        (DATA / "dokploy-id").write_text(key)
        (DATA / "dokploy-name").write_text(app["appName"])

    def deploy(self, marker):
        key = (DATA / "dokploy-id").read_text()
        self.call("application.deploy", dict(applicationId=key, title=marker))

    def status(self, marker):
        key = (DATA / "dokploy-id").read_text()
        rows = self.call("deployment.all", dict(applicationId=key), True)
        for row in rows:
            if row["title"] == marker:
                return row["deploymentId"], row["status"]
        return None, "pending"


class Kaien(Local):
    def __init__(self):
        super().__init__()
        self.headers = {"X-Kaien-CLI-Token": (DATA / "cli-token").read_text()}

    def setup(self):
        image, tag = IMAGE.rsplit(":", 1)
        obj = dict(name="benchmark", domain=HOST, port=80,
                   source=dict(type="Image", image=image, tag=tag),
                   health_check=dict(path="/", retries=4, timeout_secs=2, interval_secs=1))
        row = self.send(KAIEN + "/apps", obj, self.headers)
        (DATA / "kaien-id").write_text(row["id"])

    def deploy(self, marker):
        key = (DATA / "kaien-id").read_text()
        obj = self.send(KAIEN + f"/apps/{key}/deploy", {}, self.headers)
        self.job = obj["deployment_id"]

    def status(self, marker):
        key = (DATA / "kaien-id").read_text()
        rows = self.send(KAIEN + f"/apps/{key}/deployments", headers=self.headers)
        return self.job, next((row["status"] for row in rows if row["id"] == self.job), "pending")
