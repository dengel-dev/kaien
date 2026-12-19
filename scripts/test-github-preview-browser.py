#!/usr/bin/env python3
"""Browser half of accept-github-preview.py, on the fixture operator's machine."""
import json
import os
from pathlib import Path
import sys
from playwright.sync_api import sync_playwright

case = json.load(sys.stdin)
admin = 'https://admin.test:18443'
output = Path(sys.argv[1])
output.mkdir(parents=True, exist_ok=True)
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv('KAIEN_TEST_CHROMIUM'),
                                args=['--no-proxy-server','--host-resolver-rules=MAP *.test 127.0.0.1'])
    context = browser.new_context(ignore_https_errors=True, viewport={'width': 1200, 'height': 820},
                                  record_video_dir=str(output), record_video_size={'width': 1200, 'height': 820})
    page = context.new_page()
    page.set_default_timeout(20000)
    page.goto(admin + '/login')
    assert page.evaluate('''async password => {
      const response = await fetch('/api/auth/login', {method:'POST',
        headers:{'Content-Type':'application/json'},body:JSON.stringify({password})});
      return response.status;
    }''', case['password']) == 200
    page.goto(admin + '/previews?id=' + case['id'])
    page.get_by_role('button', name='Open web preview').wait_for()
    page.screenshot(path=str(output/'dashboard.png'))
    with context.expect_page(timeout=20000) as opened:
        page.get_by_role('button', name='Open web preview').click()
    preview = opened.value
    preview.set_default_timeout(20000)
    preview.wait_for_url(case['origin'] + '/')
    preview.get_by_text(case['commit'], exact=True).wait_for()
    preview.screenshot(path=str(output/'preview.png'))
    assert not preview.evaluate('document.cookie')
    assert [cookie['name'] for cookie in context.cookies(case['origin'])] == ['__Host-kaien-preview']
    preview.get_by_role('link', name='Check a nested route').click()
    preview.wait_for_url(case['origin'] + '/nested/')
    preview.screenshot(path=str(output/'nested.png'))
    context.clear_cookies()
    assert preview.goto(case['origin'] + '/').status == 401
    context.close()
    browser.close()
print('PASS Chromium dashboard, real GitHub source preview, exact revision, nested route and revoked access')
