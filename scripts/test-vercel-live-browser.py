#!/usr/bin/env python3
"""Exercise the private Next migration UI. Read the guest handoff JSON on stdin."""
import json
import os
from pathlib import Path
import sys

from playwright.sync_api import Error as BrowserError, sync_playwright


def main():
    case = json.load(sys.stdin)
    output = Path(sys.argv[1])
    output.mkdir(mode=0o700, parents=True, exist_ok=True)
    admin = case["admin"]
    source, commit = case["source"], case["commit"]
    assert source == "next" and len(commit) == 40
    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=os.getenv("KAIEN_TEST_CHROMIUM"),
            args=["--no-proxy-server", "--host-resolver-rules=MAP *.test 127.0.0.1"],
        )
        context = browser.new_context(
            ignore_https_errors=True, viewport={"width": 1200, "height": 820},
            record_video_dir=str(output), record_video_size={"width": 1200, "height": 820},
        )
        page = context.new_page()
        page.set_default_timeout(120000)
        page.goto(admin + "/login")
        # Submit the synthetic password directly to avoid recording it in the video.
        assert page.evaluate("""async password => {
          const r = await fetch('/api/auth/login', {method:'POST',
            headers:{'Content-Type':'application/json'},body:JSON.stringify({password})});
          return r.status;
        }""", case["password"]) == 200
        page.goto(admin + "/previews")
        page.locator("#source").select_option(source)
        page.get_by_label("Reviewed Git commit").fill(commit)

        def action_response(action):
            return lambda r: (r.url == admin + "/api/previews" and r.request.method == "POST"
                              and r.request.post_data_json.get("action") == action)

        with page.expect_response(action_response("migration_plan"), timeout=120000) as review:
            page.get_by_role("button", name="Review Vercel migration").click()
        plan = review.value.json()
        assert review.value.ok and plan["source"] == source and plan["commit"] == commit
        assert plan["status"] == "ready" and plan["framework"] == "next"
        page.get_by_text("Vercel migration plan").wait_for()
        page.screenshot(path=str(output / "migration-plan.png"))
        with page.expect_response(action_response("migration_create"), timeout=360000) as created:
            page.get_by_role("button", name="Confirm and create preview").click()
        item = created.value.json()
        assert created.value.ok and item["source"] == source and item["commit"] == commit
        assert item["web"] and item["status"] == "ready"
        page.get_by_role("button", name="Open web preview").wait_for()
        page.screenshot(path=str(output / "migration-created.png"))
        with context.expect_page(timeout=30000) as opened:
            page.get_by_role("button", name="Open web preview").click()
        preview = opened.value
        preview.set_default_timeout(30000)
        origin = "https://" + item["id"] + "." + case["preview_domain"]
        preview.wait_for_url(origin + "/")
        preview.get_by_text("preview-next", exact=False).wait_for()
        assert "winter" in preview.locator("main").inner_text()
        assert not preview.evaluate("document.cookie")
        assert [c["name"] for c in context.cookies(origin)] == ["__Host-kaien-preview"]
        page_response = preview.reload()
        assert page_response.status == 200 and page_response.headers.get("x-robots-tag") == "noindex"
        preview.screenshot(path=str(output / "next-preview.png"))
        asset = preview.goto(origin + "/verified.txt")
        assert asset.status == 200 and "asset-next" in preview.locator("body").inner_text()
        with preview.expect_response(lambda r: r.url == origin + "/old?x=1") as redirect:
            preview.goto(origin + "/old?x=1")
        assert redirect.value.status == 307 and redirect.value.headers["location"] == "/?x=1"
        assert preview.url == origin + "/?x=1"
        rewrite = preview.goto(origin + "/welcome")
        assert rewrite.status == 200 and "preview-next" in preview.locator("main").inner_text()
        preview.screenshot(path=str(output / "next-rewrite.png"))
        context.clear_cookies()
        # Chromium can reject the navigation promise for a deliberate 401.
        # Require the actual HTTP response from the signed-out browser.
        def signed_out_page(response):
            return response.url == origin + "/" and response.request.is_navigation_request()

        with preview.expect_response(signed_out_page) as denied:
            try:
                preview.goto(origin + "/")
            except BrowserError as exc:
                if "ERR_HTTP_RESPONSE_CODE_FAILURE" not in str(exc):
                    raise
        assert denied.value.status == 401
        context.close()
        browser.close()
    # Written only after the browser and recording have closed successfully.
    (output / "browser-passed").write_text(json.dumps({"id":item["id"], "source":source, "commit":commit}))
    print("PASS real browser Next migration review, private preview, asset, redirect and rewrite")


if __name__ == "__main__":
    main()
