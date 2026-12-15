#!/usr/bin/env bash
# Run only on a fresh isolated Linux VM. Destroy the VM after the comparison.
set -euo pipefail
umask 077
cd "$(dirname "$0")"
[[ $(id -u) == 0 && $(uname -m) == aarch64 && $(hostname) =~ ^(lima-)?kaien-(bench|accept)-[a-z0-9-]+$ ]]
[[ -f /sys/fs/cgroup/cgroup.controllers && ! -e /etc/kaien/kaien.toml ]]
export DOCKER_HOST=unix:///var/run/docker.sock
unset DOCKER_CONTEXT
image() {
  local tag="$1" digest
  digest=$(awk -v tag="$tag" '$1==tag {print $2}' images.lock)
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]]
  printf '%s@%s' "${tag%:*}" "$digest"
}
version=${KAIEN_BENCH_VERSION:-0.6.0}
[[ $version == 0.6.0 || $version == 0.7.6-rc.1 || $version == 0.9.0 ]]
binary="$PWD/kaien-$version-linux-arm64/kaien"
case "${1:-}" in
  prepare)
    [[ ! -e data && ! -e /etc/dokploy && -z $(docker ps -aq) ]]
    [[ $(docker info --format '{{.Swarm.LocalNodeState}}') == inactive ]]
    mkdir -p data/certs
    while read -r tag _; do
      ref=$(image "$tag")
      docker image inspect "$ref" >/dev/null 2>&1 || docker pull "$ref"
    done < images.lock
    openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
      -subj '/CN=app.test' -addext 'subjectAltName=DNS:app.test,DNS:admin.test' \
      -keyout data/certs/default.key -out data/certs/default.crt -days 2
    docker run -d --name bench-registry -p 127.0.0.1:5000:5000 "$(image registry:2)"
    for i in {1..30}; do
      if curl -fsS --noproxy '*' http://127.0.0.1:5000/v2/; then break; fi
      sleep 1
    done
    mkdir data/context
    printf 'FROM %s\nCOPY index.html /usr/share/nginx/html/index.html\n' "$(image nginx:alpine)" > data/context/Dockerfile
    for i in 0 1 2 3; do
      printf 'benchmark-release-%04d:%01000d\n' "$i" 0 > data/context/index.html
      chmod 644 data/context/index.html
      cp data/context/index.html "data/body-$i"
      ref=127.0.0.1:5000/benchmark:v$i
      DOCKER_BUILDKIT=0 docker build --network none --pull=false -t "$ref" data/context
      docker push "$ref"
    done
    ;;
  dokploy)
    [[ -d data && ! -e /etc/dokploy && $(docker info --format '{{.Swarm.LocalNodeState}}') == inactive ]]
    [[ $(docker ps -a --format '{{.Names}}') == bench-registry ]]
    mkdir -m0755 /etc/dokploy
    addr=$(ip route get 192.0.2.1 |awk '{for(i=1;i<=NF;i++) if($i=="src") print $(i+1)}')
    docker swarm init --advertise-addr "$addr" >/dev/null
    docker info --format '{{.Swarm.Cluster.ID}}' > data/swarm-id
    docker network create --driver overlay --attachable dokploy-network
    for name in dokploy_postgres_password dokploy_auth_secret; do
      openssl rand -hex 32 | docker secret create "$name" - >/dev/null
    done
    docker service create --detach=false --name dokploy-postgres --network dokploy-network \
      --constraint node.role==manager --env POSTGRES_USER=dokploy --env POSTGRES_DB=dokploy \
      --secret source=dokploy_postgres_password,target=/run/secrets/postgres_password \
      --env POSTGRES_PASSWORD_FILE=/run/secrets/postgres_password \
      --mount type=volume,source=dokploy-postgres,target=/var/lib/postgresql/data "$(image postgres:16)"
    docker service create --detach=false --name dokploy --network dokploy-network \
      --constraint node.role==manager --publish published=3000,target=3000,mode=host \
      --mount type=bind,source=/var/run/docker.sock,target=/var/run/docker.sock \
      --mount type=bind,source=/etc/dokploy,target=/etc/dokploy \
      --mount type=volume,source=dokploy,target=/root/.docker \
      --secret source=dokploy_postgres_password,target=/run/secrets/postgres_password \
      --secret source=dokploy_auth_secret,target=/run/secrets/dokploy_auth_secret \
      --env POSTGRES_PASSWORD_FILE=/run/secrets/postgres_password \
      --env BETTER_AUTH_SECRET_FILE=/run/secrets/dokploy_auth_secret \
      --env RELEASE_TAG=latest "$(image dokploy/dokploy:v0.31.12)"
    ;;
  ingress)
    d=/etc/dokploy/traefik
    [[ -f "$d/traefik.yml" && -d "$d/dynamic" ]]
    # Local TLS only. Do not attempt public certificate issuance for .test.
    sed '/^      tls:$/c\      tls: {}' "$d/traefik.yml" | sed '/^        certResolver: letsencrypt$/d' > data/traefik.yml
    cat > "$d/dynamic/bench-tls.yml" <<'YAML'
tls:
  certificates:
    - certFile: /bench/default.crt
      keyFile: /bench/default.key
YAML
    docker run -d --name dokploy-traefik --network dokploy-network \
      -v "$PWD/data/traefik.yml:/etc/traefik/traefik.yml" -v "$d/dynamic:/etc/dokploy/traefik/dynamic" \
      -v "$PWD/data/certs:/bench:ro" -v /var/run/docker.sock:/var/run/docker.sock:ro \
      -p 80:80 -p 443:443 -p 443:443/udp "$(image traefik:v3.8.0)"
    ;;
  switch)
    # This is deliberately limited to the single-node swarm just created above.
    [[ -s data/swarm-id && -s dokploy.json && -s data/dokploy-name ]]
    [[ $(docker info --format '{{.Swarm.Cluster.ID}}') == "$(cat data/swarm-id)" ]]
    [[ $(docker node ls -q | wc -l) == 1 ]]
    app=$(cat data/dokploy-name)
    [[ $(docker service ls --format '{{.Name}}' | sort) == "$(printf '%s\n' dokploy dokploy-postgres "$app" | sort)" ]]
    docker service rm "$app" dokploy dokploy-postgres
    docker rm -f dokploy-traefik
    for i in {1..60}; do
      [[ $(docker ps --format '{{.Names}}') == bench-registry ]] && break
      sleep 1
    done
    [[ $(docker ps --format '{{.Names}}') == bench-registry ]]
    docker swarm leave --force
    ;;
  kaien)
    [[ $(docker ps --format '{{.Names}}') == bench-registry ]]
    [[ $(docker info --format '{{.Swarm.LocalNodeState}}') == inactive ]]
    [[ $("$binary" --version) == "kaien $version" && ! -e kaien.toml ]]
    mkdir -p data/kaien/certs
    cp data/certs/default.{key,crt} data/kaien/certs/
    printf 'kaien_cli_%s' "$(openssl rand -hex 32)" > data/cli-token
    cat > kaien.toml <<TOML
domain = "admin.test"
admin_password_hash = ""
cli_token = "$(cat data/cli-token)"
encryption_key = "$(openssl rand -base64 32)"
acme_email = "ops@example.test"
acme_staging = true
data_dir = "$PWD/data/kaien"
docker_socket = "/var/run/docker.sock"
http_port = 80
https_port = 443
admin_port = 13900
TOML
    systemd-run --unit=kaien-bench --collect --working-directory="$PWD" \
      --property=UMask=0077 --setenv=RUST_LOG=warn "$binary" start
    for i in {1..60}; do
      curl -fsS --noproxy '*' --resolve admin.test:443:127.0.0.1 --cacert data/certs/default.crt \
        https://admin.test/api/system/health >/dev/null && exit 0
      sleep 1
    done
    exit 1
    ;;
  stop)
    [[ -s kaien.json && -s data/kaien-id && -s data/swarm-id ]]
    [[ $(systemctl show kaien-bench.service -p WorkingDirectory --value) == "$PWD" ]]
    [[ $(docker inspect bench-registry -f '{{.Image}}') == "$(docker image inspect "$(image registry:2)" -f '{{.Id}}')" ]]
    "$binary" apps delete benchmark --yes
    systemctl stop kaien-bench.service
    docker rm -f bench-registry
    [[ -z $(docker ps -aq) ]]
    ;;
  *) echo "Use prepare, dokploy, ingress, switch, kaien or stop" >&2; exit 2 ;;
esac
