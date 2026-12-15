#!/bin/bash
# Called only from install.sh inside a fresh, disposable guest.
set -euo pipefail
umask 077
[[ $(hostname) == lima-kaien-bench-coolify && $(id -u) == 0 && ! -e /data/coolify ]]
root=/data/coolify
docker network create --attachable coolify >/dev/null
mkdir -p "$root"/{source,ssh/keys,applications,databases,services,backups,images,proxy/dynamic}
while read -r sum file; do
  curl -fsSL "https://raw.githubusercontent.com/coollabsio/coolify/v4.7.10/$file" > "$root/source/$file"
  echo "$sum  $root/source/$file" |sha256sum -c -
done <<'FILES'
2532ee9258e10ad4e86cb3c2b46c29fe9329f5a0dace0f7da410744feec279bd docker-compose.yml
96c2cdac4146ab8f62a607fb4902a764aa95392eef6079b896530cec955919d9 docker-compose.prod.yml
FILES
while read -r tag hash rest; do
  case "$tag" in
    coollabsio/*|redis:*|postgres:*) docker tag "${tag%:*}@$hash" "$tag" ;;
  esac
done <matched/images.lock
cat > "$root/source/.env" <<ENV
APP_ID=$(openssl rand -hex 16)
APP_NAME=Coolify
APP_KEY=base64:$(openssl rand -base64 32)
DB_USERNAME=coolify
DB_PASSWORD=$(openssl rand -hex 32)
REDIS_PASSWORD=$(openssl rand -hex 32)
PUSHER_APP_ID=$(openssl rand -hex 16)
PUSHER_APP_KEY=$(openssl rand -hex 16)
PUSHER_APP_SECRET=$(openssl rand -hex 32)
ROOT_USERNAME=Benchmark
ROOT_USER_EMAIL=bench@example.test
ROOT_USER_PASSWORD=Az!9$(openssl rand -hex 32)
LATEST_IMAGE=4.7.10
APP_PORT=8000
ENV
# Coolify manages Docker via SSH. Use a disposable key and a dedicated
# listener inside the guest, without modifying login keys or the host.
key="$root/ssh/keys/id.root@host.docker.internal"
ssh-keygen -q -t ed25519 -N '' -f "$key"
mv "$key.pub" "/run/kaien-fixture.pub"
ssh-keygen -q -t ed25519 -N '' -f "/run/kaien-fixture-host"
chown -R 9999:root "$root"
chmod 750 "$root" "$root/ssh" "$root/ssh/keys"
gateway=$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}')
/usr/sbin/sshd -f /dev/null -h "/run/kaien-fixture-host" -p 2222 \
  -o ListenAddress="$gateway" -o PidFile="$PWD/data/ssh.pid" \
  -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no \
  -o UsePAM=yes -o AllowUsers=root -o PermitRootLogin=prohibit-password \
  -o AuthorizedKeysFile="/run/kaien-fixture.pub"
(
 cd "$root/source"
 docker compose -p coolify -f docker-compose.yml -f docker-compose.prod.yml up -d --pull never
)
for i in {1..120}; do
  if curl -fsS localhost:8000/api/health >/dev/null 2>&1; then break; fi
  sleep 1
done
for i in {1..120}; do
  if [[ $(docker exec coolify-db psql -U coolify -Atc 'select count(*) from users where id=0' 2>/dev/null) == 1 ]]; then break; fi
  sleep 1
done
docker exec -i coolify php > data/cool-token <<'PHP'
<?php
require 'vendor/autoload.php';
$app=require 'bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();
$settings=instanceSettings();
$settings->is_api_enabled=true;
$settings->save();
$server=App\Models\Server::findOrFail(0);
$server->port=2222;
$server->save();
$server->settings->update(['is_reachable'=>true, 'is_usable'=>true]);
echo App\Models\User::findOrFail(0)->createToken('fixture',['read','write','deploy'],now()->addHours(3),0)->plainTextToken;
PHP
grep -Eq '^[0-9]+[|][[:alnum:]_-]+$' data/cool-token
docker network inspect coolify >/dev/null
cp data/certs/default.{key,crt} "$root/proxy/"
cat > "$root/proxy/dynamic/bench.yml" <<YAML
tls:
  certificates:
    - certFile: /traefik/default.crt
      keyFile: /traefik/default.key
YAML
docker run -d --name coolify-proxy --network coolify -p 80:80 -p 443:443 \
  -v "$root/proxy:/traefik" -v /var/run/docker.sock:/var/run/docker.sock:ro \
  "traefik@$(awk '/^traefik:/{print $2}' images.lock)" \
  --providers.docker=true --providers.docker.exposedbydefault=false \
  --providers.file.directory=/traefik/dynamic --entrypoints.http.address=:80 \
  --entrypoints.https.address=:443 --entrypoints.https.http.tls=true
