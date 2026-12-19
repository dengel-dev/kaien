"""Driven by the ignored Rust browser_preview test against isolated TLS listeners."""
import json
import os
import sys
from playwright.sync_api import sync_playwright


case = json.load(sys.stdin)
admin = "https://kaien.test:" + str(case["admin"])
origin = "https://" + case["host"]
with sync_playwright() as pw:
    browser = pw.chromium.launch(
        executable_path=os.getenv("KAIEN_TEST_CHROMIUM"),
        args=["--no-proxy-server", "--host-resolver-rules=MAP *.test 127.0.0.1"],
    )
    ctx = browser.new_context(ignore_https_errors=True)
    page = ctx.new_page()
    page.set_default_timeout(10000)
    assert page.goto(origin + "/").status == 401
    ctx.add_cookies([dict(name="kaien_session", value=case["login"], url=admin,
                          httpOnly=True, secure=True, sameSite="Strict")])
    page.goto(admin + "/previews?id=" + case["id"])
    with ctx.expect_page(timeout=10000) as opened:
        page.get_by_role("button", name="Open web preview").click()
    page = opened.value
    page.set_default_timeout(10000)
    page.locator("main[data-ready=yes]").wait_for()
    assert page.url == origin + "/"
    assert page.locator("main").text_content() == "web preview"
    assert page.locator("main").evaluate("el => getComputedStyle(el).color") == "rgb(0, 100, 0)"
    assert not page.evaluate("document.cookie")
    assert [cookie["name"] for cookie in ctx.cookies(origin)] == ["__Host-kaien-preview"]
    assert page.goto(origin + "/nested/page?q=ok").status == 200
    assert page.locator("main").text_content() == "nested"
    assert page.evaluate("fetch('/',{method:'POST'}).then(r=>r.status)") == 405
    ctx.clear_cookies()
    assert page.goto(origin + "/").status == 401
    browser.close()
