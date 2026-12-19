#!/usr/bin/env python3
"""Private GitHub fixture acceptance. Requires an isolated Linux Docker host."""
import argparse
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import runpy
import secrets
import sys
import tempfile
import time
import urllib.error
import urllib.request

from argon2 import PasswordHasher

support = runpy.run_path(str(Path(__file__).with_name('accept-previews.py')))
Fixture, run, require, wait_for = (support[key] for key in ('Fixture', 'run', 'require', 'wait_for'))


def github(token, path, method='GET', payload=None):
    headers = {'Authorization': f'Bearer {token}', 'Accept': 'application/vnd.github+json',
               'User-Agent': 'kaien-private-release-fixture'}
    data = None if payload is None else json.dumps(payload).encode()
    if data is not None:
        headers['Content-Type'] = 'application/json'
    req = urllib.request.Request('https://api.github.com' + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.load(resp)
    except urllib.error.HTTPError as error:
        raise RuntimeError(f'GitHub fixture request failed with HTTP {error.code}') from None


def wait_provider(predicate, seconds):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        if predicate(): return
        time.sleep(2)
    raise RuntimeError('Timed out waiting for GitHub fixture state')


class GitHubFixture(Fixture):
    def exercise(self, repo, number, token, browser_dir):
        root = '/repos/' + repo
        metadata = github(token, root)
        account = github(token, '/user')
        require(metadata['private'] and metadata['owner']['id'] == account['id'], 'Use your own private fixture')
        require(re.fullmatch(r'kaien-release-lifecycle-[a-f0-9]{8}', metadata['name']), 'Unexpected fixture repository')
        pr_path = f'{root}/pulls/{number}'
        p = github(token, pr_path)
        require(p['draft'] and p['state'] == 'open' and p['head']['repo']['id'] == metadata['id'],
                'Use an open draft PR from the same private repository')
        require(p['head']['ref'] == 'preview-release', 'Unexpected fixture branch')
        secret = secrets.token_hex(32)
        password = secrets.token_urlsafe(24)
        secret_file = self.path / 'webhook.secret'
        token_file = self.path / 'github.token'
        for path, value in ((secret_file, secret), (token_file, token)):
            path.write_text(value + '\n')
            path.chmod(0o600)
        certs = self.data / 'certs'
        config = self.config.read_text().replace('preview_first = true', 'preview_first = false')
        config = config.replace('admin_password_hash = ""', f'admin_password_hash = "{PasswordHasher().hash(password)}"')
        config += f'''
[preview_web]
domain = "preview.test"
bind = "127.0.0.1:18444"
certificate = "{certs / 'default.crt'}"
key = "{certs / 'default.key'}"

[preview_sources.github]
repository = "https://github.com/{repo}.git"
branch = "*"
migration = "none"
ttl_seconds = 1800
web_port = 8080
github_webhook_secret_file = "{secret_file}"
github_read_token_file = "{token_file}"
github_review_token_file = "{token_file}"
github_review_origin = "https://admin.test:18443"
'''
        self.config.write_text(config)
        self.start()
        alias = f'github-pr-{number}'
        marker = f'<!-- kaien-preview:{alias} -->'

        def event(action, pr, before=None, signed=True):
            body = {'action': action, 'number': number, 'repository': metadata, 'pull_request': pr}
            if before is not None:
                body['before'] = before
                body['after'] = pr['head']['sha']
            data = json.dumps(body).encode()
            signature = 'sha256=' + hmac.new(secret.encode(), data, hashlib.sha256).hexdigest()
            req = urllib.request.Request(self.base + '/webhooks/previews/github/github', data=data,
                headers={'Content-Type':'application/json', 'X-Github-Event':'pull_request',
                         'X-Hub-Signature-256': signature if signed else 'sha256=' + '0'*64})
            try:
                with self.opener.open(req, timeout=20) as result:
                    return result.status
            except urllib.error.HTTPError as error:
                return error.code

        def preview(sha):
            rows = self.api()['previews']
            return next((row for row in rows if row['source'] == alias and row['commit'] == sha and row['status'] == 'ready'), None)

        def comment(text, preview_id=None):
            rows = github(token, f'{root}/issues/{number}/comments?per_page=100')
            rows = [r for r in rows if r['user']['id'] == account['id'] and r['body'].startswith(marker)]
            require(len(rows) <= 1, 'Duplicate GitHub comment created')
            return rows[0] if rows and text in rows[0]['body'] and (
                preview_id is None or (preview_id in rows[0]['body'] and 'Open review in Kaien' in rows[0]['body'])) else None

        require(event('opened',p,signed=False)==401,'Unsigned GitHub event accepted')
        require(event('opened',p)==202,'Signed GitHub open event not accepted')
        sha = p['head']['sha']
        wait_for(lambda: preview(sha), 300)
        first = preview(sha)
        self.ids.add(first['id'])
        require(event('opened',p)==200,'Replay not ignored')
        wait_provider(lambda: comment(sha, first['id']), 120)
        initial = comment(sha, first['id'])
        require('Open review in Kaien' in initial['body'] and first['id'] in initial['body'], 'Wrong review link')
        print('PASS real GitHub private PR ref, exact revision, signed open and one review comment', flush=True)
        if browser_dir:
            browser_dir.mkdir(parents=True, exist_ok=True)
            info = browser_dir / 'ready.json'
            info.write_text(json.dumps({'id':first['id'], 'commit':sha, 'password':password,
                                       'origin':f'https://{first["id"]}.preview.test:18444'}))
            info.chmod(0o600)
            wait_for(lambda: (browser_dir/'browser-passed').exists(), 180)
        # Mutate only the owned synthetic fixture, then read the current PR head.
        branch = p['head']['ref']
        old_file = github(token, f'{root}/contents/site/fixture-label.txt?ref={branch}')
        import base64
        github(token, f'{root}/contents/site/fixture-label.txt', 'PUT', {
            'message':'Synthetic preview revision two','content':base64.b64encode(b'second fixture revision\n').decode(),
            'sha':old_file['sha'],'branch':branch})
        def changed():
            row=github(token,pr_path)
            return row if row['head']['sha']!=sha else None
        wait_provider(changed,60)
        second_pr=changed()
        new_sha=second_pr['head']['sha']
        require(event('synchronize',second_pr,before=sha)==202,'GitHub update not accepted')
        self.api(first['url'],expected=400)
        require(event('opened',p)==200,'Stale GitHub event was accepted')
        wait_for(lambda: preview(new_sha),300)
        second=preview(new_sha)
        self.ids.add(second['id'])
        require(first['id']!=second['id'],'Preview ID reused across revisions')
        wait_provider(lambda: comment(new_sha, second['id']),120)
        updated=comment(new_sha, second['id'])
        require(updated['id']==initial['id'] and second['id'] in updated['body'] and first['id'] not in updated['body'], 'GitHub review comment did not update in place')
        print('PASS actual GitHub branch update, stale link revoked and same comment updated',flush=True)
        dockerfile = github(token, f'{root}/contents/Dockerfile?ref={branch}')
        github(token, f'{root}/contents/Dockerfile', 'PUT', {
            'message':'Synthetic failing preview build',
            'content':base64.b64encode(b'FROM scratch\nCOPY missing-fixture-file /missing\n').decode(),
            'sha':dockerfile['sha'],'branch':branch})

        def failed_revision():
            row=github(token,pr_path)
            return row if row['head']['sha']!=new_sha else None
        wait_provider(failed_revision,60)
        broken=failed_revision()
        failed_sha=broken['head']['sha']
        require(event('synchronize',broken,before=new_sha)==202,'Failing GitHub update not accepted')
        self.api(second['url'],expected=400)
        wait_provider(lambda: comment(failed_sha) and 'Preview unavailable' in comment(failed_sha)['body'],300)
        failed=comment(failed_sha)
        require(failed['id']==initial['id'] and 'Open review in Kaien' not in failed['body'],
                'Failed preview left a valid review link')
        require(not preview(failed_sha),'Failing build produced a ready preview')
        print('PASS failed GitHub revision removes previous access and reports unavailable',flush=True)
        closed=github(token,pr_path,'PATCH',{'state':'closed'})
        require(event('closed',closed)==202,'GitHub close not accepted')
        self.api(second['url'],expected=400)
        wait_provider(lambda: comment('Preview closed.'),120)
        final=comment('Preview closed.')
        require(final['id']==initial['id'] and 'Open review in Kaien' not in final['body'],'Closed comment retained access link')
        require(event('synchronize',second_pr,before=sha)==200, 'Closed preview accepted stale event')
        wait_for(lambda: not run('docker','ps','-aq','--filter','name=kaien-preview-'),90)
        print('PASS actual GitHub close, replay denial, comment link removal and container cleanup',flush=True)


if __name__ == '__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary',type=Path)
    parser.add_argument('--repo',required=True)
    parser.add_argument('--pr',type=int,required=True)
    parser.add_argument('--token-file',type=Path,required=True)
    parser.add_argument('--browser-dir',type=Path)
    args=parser.parse_args()
    require(sys.platform.startswith('linux') and os.geteuid()==0,'Use a disposable Linux host')
    require(os.getenv('KAIEN_TEST_DISPOSABLE')=='1' and not Path('/etc/kaien/kaien.toml').exists(),'Require isolated fixture')
    require(not run('docker','ps','-aq'),'Refusing nonempty Docker host')
    require(os.getenv('KAIEN_BUILDKIT_HOST', '').startswith('unix:///'), 'Configure the dedicated local BuildKit socket')
    require(re.fullmatch(r'[A-Za-z0-9-]+/kaien-release-lifecycle-[a-f0-9]{8}',args.repo), 'Unexpected private fixture name')
    require(args.token_file.is_file() and args.token_file.stat().st_mode & 0o077==0,'Private credential file required')
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture=GitHubFixture(Path(tmp),args.binary.resolve())
        try:
            fixture.prepare()
            fixture.exercise(args.repo,args.pr,args.token_file.read_text().strip(),args.browser_dir)
        finally:
            fixture.close()
