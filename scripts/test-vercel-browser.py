"""Real panel and controller plan/rejection test with a synthetic successful build.

Driven by the ignored browser_migration Rust test. The final build response is
seeded test data; Docker acceptance is covered by accept-vercel.py.
"""
import json
import os
from pathlib import Path
import sys
from playwright.sync_api import sync_playwright, expect


case = json.load(sys.stdin)
admin = "https://kaien.test:" + str(case["admin"])
origin = "https://" + case["host"]
expect.set_options(timeout=15000)
with sync_playwright() as pw:
    browser = pw.chromium.launch(
        executable_path=os.getenv("KAIEN_TEST_CHROMIUM"),
        args=["--no-proxy-server", "--host-resolver-rules=MAP *.test 127.0.0.1"],
    )
    ctx = browser.new_context(ignore_https_errors=True)
    ctx.add_cookies([dict(name="kaien_session", value=case["login"], url=admin,
                          httpOnly=True, secure=True, sameSite="Strict")])
    page = ctx.new_page()
    page.set_default_timeout(15000)
    page.goto(admin + "/previews")
    source = page.get_by_label("Configured source")
    source.select_option("blocked")
    page.get_by_label("Reviewed Git commit").fill(case["commit"])
    page.get_by_role("button", name="Review Vercel migration").click()
    expect(page.get_by_text("Status · blocked")).to_be_visible()
    expect(page.get_by_text("Missing inputs · GREETING")).to_be_visible()
    expect(page.get_by_role("button", name="Confirm and create preview")).to_be_disabled()

    source.select_option("garden")
    page.get_by_label("Reviewed Git commit").fill(case["commit"])
    page.get_by_role("button", name="Review Vercel migration").click()
    expect(page.get_by_text("Status · ready")).to_be_visible()
    # Real controller must reject a plan whose private inputs changed.
    Path(case["input_file"]).write_text("GREETING=changed\n")
    page.get_by_role("button", name="Confirm and create preview").click()
    expect(page.get_by_role("alert")).to_contain_text("Migration plan changed or is blocked")
    expect(page.get_by_role("button", name="Review Vercel migration")).to_be_visible()
    page.get_by_role("button", name="Review Vercel migration").click()
    expect(page.get_by_text("Status · ready")).to_be_visible()

    # Supply only the successful Docker build result. All preceding requests
    # and subsequent preview browsing use the actual controller.
    inventory = page.evaluate("fetch('/api/previews').then(r => r.json())")
    item = next(p for p in inventory["previews"] if p["id"] == case["id"])
    def handle(route):
        req = route.request
        if req.method == "POST" and req.post_data_json.get("action") == "migration_create":
            body = req.post_data_json
            assert body["confirm"] is True and body["expected_commit"] == case["commit"]
            assert body["plan_hash"].startswith("sha256:")
            route.fulfill(status=200, json=item)
        else:
            route.continue_()
    page.route("**/api/previews", handle)
    page.get_by_role("button", name="Confirm and create preview").click()
    expect(page.get_by_role("button", name="Open web preview")).to_be_visible()
    with ctx.expect_page(timeout=15000) as opened:
        page.get_by_role("button", name="Open web preview").click()
    preview = opened.value
    preview.locator("main[data-ready=yes]").wait_for()
    assert preview.url == origin + "/"
    assert preview.locator("main").text_content() == "web preview"
    browser.close()
