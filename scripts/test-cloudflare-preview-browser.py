"""Exercise the built panel against a local simulated Cloudflare Preview API.

No Cloudflare credentials or remote requests are needed. Rust tests separately
exercise the provider client's create/deploy/remove contract.
"""
import hashlib
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import threading
from playwright.sync_api import expect, sync_playwright


ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "ui/build"
FIXTURES = [dict(name=f"v{version}", sha256="sha256:" + hashlib.sha256(
    (ROOT / f"examples/providers/cloudflare/worker-v{version}.mjs").read_bytes()).hexdigest())
            for version in (1, 2)]
URL = "https://kaien-demo-test-worker.example.workers.dev"
preview = dict(configured=True, worker="test-worker", preview_name="kaien-demo",
               preview_urls_enabled=False, preview_id=None, deployment_id=None, deployed_sha256=None, url=None, fixtures=FIXTURES)
mutations = []


class Handler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(BUILD), **kwargs)

    def log_message(self, *_):
        pass

    def reply(self, body, status=200):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/api/cloudflare-preview":
            self.reply(preview)
        elif self.path == "/api/previews":
            self.reply(dict(sources=[], previews=[]))
        elif self.path.startswith("/api/"):
            self.reply({})
        else:
            if self.path == "/previews":
                self.path = "/index.html"
            super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert body["confirm"] is True
        if self.path == "/api/cloudflare-preview":
            variant = next(x for x in FIXTURES if x["name"] == body["variant"])
            assert body["expected_sha256"] == variant["sha256"]
            assert body["expected_preview_id"] == preview["preview_id"]
            assert body["expected_deployment_id"] == preview["deployment_id"]
            mutations.append(body["variant"])
            preview.update(preview_id="fixture-preview", deployment_id=f"fixture-{body['variant']}",
                           deployed_sha256=variant["sha256"], url=URL)
        elif self.path == "/api/cloudflare-preview/remove":
            assert body["expected_preview_id"] == preview["preview_id"]
            mutations.append("remove")
            preview.update(preview_id=None, deployment_id=None, deployed_sha256=None, url=None)
        else:
            raise AssertionError(self.path)
        self.reply(preview)


if __name__ == "__main__":
    if not (BUILD / "index.html").is_file():
        raise SystemExit("Build the Kaien UI before the browser test")
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.getenv("KAIEN_TEST_CHROMIUM"))
                context = browser.new_context()
                # The built panel should only use its same-origin mock API.
                origin = f"http://127.0.0.1:{server.server_port}"
                context.route("**/*", lambda route: route.continue_() if route.request.url.startswith(origin + "/") else route.abort())
                page = context.new_page()
                page.goto(origin + "/previews")
                section = page.locator("section.cloudflare")
                expect(section.get_by_role("heading", name="Cloudflare Workers preview")).to_be_visible()
                expect(section.get_by_role("button", name="Review deployment")).to_be_disabled()
                expect(section.get_by_text("Enable Preview URLs", exact=False)).to_be_visible()
                preview["preview_urls_enabled"] = True
                section.get_by_role("button", name="Refresh Cloudflare status").click()
                section.get_by_role("button", name="Review deployment").click()
                assert mutations == []
                section.get_by_role("button", name="Confirm deployment").click()
                expect(section.get_by_role("link", name="Open Cloudflare preview")).to_have_attribute("href", URL)
                assert mutations == ["v1"]
                section.get_by_label("Test module").select_option("v2")
                section.get_by_role("button", name="Review deployment").click()
                section.get_by_role("button", name="Confirm deployment").click()
                expect(section.get_by_text("fixture-v2", exact=True)).to_be_visible()
                section.get_by_role("button", name="Remove preview").click()
                assert mutations == ["v1", "v2"]
                section.get_by_role("button", name="Confirm removal").click()
                expect(section.get_by_role("link", name="Open Cloudflare preview")).to_have_count(0)
                assert mutations == ["v1", "v2", "remove"]
                browser.close()
        finally:
            server.shutdown()
    print("PASS panel create, review, update and remove using simulated provider API")
