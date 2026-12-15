#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ $(hostname) == "lima-kaien-bench-$1" && $(id -u) == 0 ]]
export DOCKER_HOST=unix:///var/run/docker.sock
unset DOCKER_CONTEXT
[[ $(docker ps -a --format '{{.Names}}') == bench-registry ]]
docker start bench-registry >/dev/null
openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
  -subj '/CN=app.test' -addext "subjectAltName=DNS:app.test,DNS:admin.test$(printf ',DNS:bench%d.test' {1..49})" \
  -keyout data/certs/default.key -out data/certs/default.crt -days 2
case "$1" in
  compose) ;;
  coolify) bash matched/coolify.sh ;;
  dokku)
    mkdir -m 0755 -p /var/lib/dokku
    tar -C data/certs -cf data/certs/tls.tar --transform=s/default/server/ default.crt default.key
    docker run -d --name bench-dokku --publish 80:80 --publish 443:443 \
      -e DOKKU_HOSTNAME=dokku.test -e DOKKU_HOST_ROOT=/var/lib/dokku/home/dokku \
      -e DOKKU_LIB_HOST_ROOT=/var/lib/dokku/var/lib/dokku \
      -v /var/lib/dokku:/mnt/dokku -v /var/run/docker.sock:/var/run/docker.sock \
      "dokku/dokku@$(awk '/^dokku\//{print $2}' matched/images.lock)"
    for i in {1..90}; do
      if docker exec bench-dokku pgrep -x nginx >/dev/null && docker exec bench-dokku dokku version | grep -q 0.38.34; then exit 0; fi
      sleep 1
    done
    exit 1 ;;
  kaien) KAIEN_BENCH_VERSION=${KAIEN_BENCH_VERSION:-0.7.6-rc.1} bash fixture.sh kaien ;;
  dokploy)
    bash fixture.sh dokploy
    for i in {1..90}; do
      if [[ -s /etc/dokploy/traefik/traefik.yml ]] && curl -fsS localhost:3000 >/dev/null; then break; fi
      sleep 1
    done
    bash fixture.sh ingress ;;
  *) exit 1 ;;
esac
