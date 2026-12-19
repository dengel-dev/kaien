#!/bin/bash
set -euo pipefail
umask 077
cd /tmp/kaien-p0
test "$(hostname)" = lima-kaien-footprint-p0
test ! -e /etc/kaien/kaien.toml
test -z "$(docker ps -aq)"
mkdir -p evidence
archive=kaien-0.10.0-linux-aarch64-bookworm.tar.gz
root=https://github.com/dengel-dev/kaien/releases/download/v0.10.0
for file in kaien-release.asc "$archive" "$archive.asc" "$archive.sha256" "$archive.sha256.asc"; do
  curl -qfsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$file" "$root/$file"
done
gpg --batch --dearmor --output release.gpg kaien-release.asc
echo '58c778fe1569d64caab856e87216cd16c2407f5b006158a58ae513756dedbf4b  release.gpg' | sha256sum -c -
gpgv --keyring "$PWD/release.gpg" "$archive.sha256.asc" "$archive.sha256"
gpgv --keyring "$PWD/release.gpg" "$archive.asc" "$archive"
test "$(sha256sum "$archive")" = "$(cat "$archive.sha256")"
tar -xzf "$archive"
install -m 755 kaien /usr/local/bin/kaien
test "$(kaien --version)" = "kaien 0.10.0"
{
  kaien --version
  uname -srmo
  cat /etc/os-release
  nproc
  docker version --format '{{.Server.Version}}'
  sha256sum "$archive" kaien
  cat /proc/meminfo | head -3
  df -k /
} > evidence/environment.txt
# Pull the same nginx digest used by the existing isolated comparison fixture.
docker pull nginx@sha256:15306c4d74667b1bc983f3683fd35331b2eceb1325c860df6905b568b3a0ebbb
docker tag nginx@sha256:15306c4d74667b1bc983f3683fd35331b2eceb1325c860df6905b568b3a0ebbb nginx:alpine
docker image inspect nginx:alpine --format '{{.Id}} {{json .RepoDigests}}' > evidence/sample-image.txt
sleep 30
python3 footprint.py docker_only > evidence/docker-only.jsonl
install -d -m 700 /etc/kaien /var/lib/kaien/certs
token="kaien_cli_$(openssl rand -hex 32)"
cat > /etc/kaien/kaien.toml <<CONFIG
domain = "admin.test"
admin_password_hash = ""
cli_token = "$token"
encryption_key = "$(openssl rand -base64 32)"
acme_email = "ops@example.test"
acme_staging = true
data_dir = "/var/lib/kaien"
docker_socket = "/var/run/docker.sock"
http_port = 80
https_port = 443
admin_port = 3900
CONFIG
chmod 600 /etc/kaien/kaien.toml
openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -subj '/CN=admin.test' -addext 'subjectAltName=DNS:admin.test,DNS:app.test' -keyout /var/lib/kaien/certs/default.key -out /var/lib/kaien/certs/default.crt -days 90 >/dev/null 2>&1
for name in admin.test app.test; do
  cp /var/lib/kaien/certs/default.crt "/var/lib/kaien/certs/$name.pem"
  cp /var/lib/kaien/certs/default.key "/var/lib/kaien/certs/$name.key"
done
kaien install-service
systemctl daemon-reload
systemctl start kaien
for i in {1..60}; do
  if curl -fsS --noproxy '*' --resolve admin.test:443:127.0.0.1 --cacert /var/lib/kaien/certs/default.crt https://admin.test/api/system/health >/dev/null 2>&1; then break; fi
  sleep 1
done
curl -fsS --noproxy '*' --resolve admin.test:443:127.0.0.1 --cacert /var/lib/kaien/certs/default.crt https://admin.test/api/system/health > evidence/health.json
sleep 30
python3 footprint.py controller_idle > evidence/controller-idle.jsonl
export KAIEN_FIXTURE_TOKEN="$token"
python3 - <<'PY2'
import json,os,urllib.request,time
base='http://127.0.0.1:3900/api'
headers={'Content-Type':'application/json','X-Kaien-CLI-Token':os.environ['KAIEN_FIXTURE_TOKEN']}
def call(path, body=None):
    req=urllib.request.Request(base+path, data=None if body is None else json.dumps(body).encode(),headers=headers)
    return json.load(urllib.request.urlopen(req,timeout=30))
app=call('/apps',{'name':'footprint','domain':'app.test','port':80,'source':{'type':'Image','image':'nginx','tag':'alpine'},'health_check':{'path':'/','retries':4,'timeout_secs':2,'interval_secs':1}})
key=app['id']
call('/apps/'+key+'/deploy',{})
for _ in range(60):
    rows=call('/apps/'+key+'/deployments')
    if rows and rows[0]['status']=='Success': break
    if rows and rows[0]['status']=='Failed': raise RuntimeError('Deploy failed')
    time.sleep(2)
else: raise RuntimeError('Deploy timed out')
PY2
unset KAIEN_FIXTURE_TOKEN
curl -fsS --noproxy '*' --resolve app.test:443:127.0.0.1 --cacert /var/lib/kaien/certs/default.crt https://app.test/ | grep '<title>' > evidence/app-https.txt
sleep 30
python3 footprint.py one_app_idle > evidence/one-app-idle.jsonl
curl -fsS --noproxy '*' --resolve app.test:443:127.0.0.1 --cacert /var/lib/kaien/certs/default.crt https://app.test/ | grep '<title>' >> evidence/app-https.txt
docker ps --format '{{.Image}} {{.Names}}' > evidence/containers.txt
df -k / >> evidence/environment.txt
echo completed
