#!/bin/bash
# This procedure is for a newly allocated, single-purpose server only.
set -euo pipefail
umask 077
cd /home/debian
id=$(cat /run/nma-3062)
[[ $(id -u) == 0 && $id =~ ^kaien-perf-[0-9a-f]{12}-server$ && $(hostname -s) = "$id" ]]
[[ $(uname -m) == x86_64 && ! -e /etc/kaien/kaien.toml && -z $(systemd-detect-virt -q && echo virtual || true) ]]
nft list table inet trial |grep -q drop
unset DOCKER_CONTEXT
export DOCKER_HOST=unix:///var/run/docker.sock
base=/var/lib/nma-3062
case "$1" in
 prepare)
  test ! -e "$base"
  test -z "$(docker ps -aq)"
  mkdir -m700 "$base"
  sha256sum -c kaien.sha256
  ./kaien --version |grep -Fx 'kaien 0.9.0'
  cp -a scripts/benchmarks "$base/template"
  cd "$base/template"
  sed -i -e 's/== aarch64/== x86_64/' -e 's/linux-arm64/linux-x86_64/g' fixture.sh
  mkdir kaien-0.9.0-linux-x86_64
  cp /home/debian/kaien kaien-0.9.0-linux-x86_64/
  unshare --uts bash -ec 'hostname lima-kaien-bench-seed; bash fixture.sh prepare'
  while read -r tag hash _config; do
    ref="${tag%:*}@$hash"
    docker pull "$ref"
    docker image inspect --format '{{.Id}}' "$ref"
  done <matched/images.lock
  pyref=python@sha256:b47659d21a60135f52f162f9a9234784dcef99bdbaf6cd57c8486bfd0eddb29d
  docker pull "$pyref"
  docker tag "$pyref" python:3.13-alpine
  docker inspect --format '{{index .RepoDigests 0}}' python:3.13-alpine > python.ref
  docker stop bench-registry
  systemctl stop docker.socket docker.service containerd.service
  mv /var/lib/docker "$base/docker"
  mv /var/lib/containerd "$base/containerd"
  touch "$base/ready"
  ;;
 reset)
  [[ $2 =~ ^(builder|kaien|compose|dokploy|dokku|coolify)$ && -f $base/ready ]]
  if test -e "$base/current"; then
    prev=$(cat "$base/current")
    [[ "$prev" =~ ^(builder|kaien|compose|dokploy|dokku|coolify)$ ]]
    if [[ $prev = kaien ]];then systemctl stop kaien-bench.service || true;fi
    if [[ $prev = dokploy && $(docker info --format '{{.Swarm.LocalNodeState}}') == active ]];then
      [[ $(docker node ls -q|wc -l) = 1 && $(docker info --format '{{.Swarm.Cluster.ID}}') = "$(cat "$base/work/data/swarm-id")" ]]
      docker swarm leave --force
    fi
    if [[ $prev = coolify && -s $base/work/data/ssh.pid ]];then
      pid=$(cat "$base/work/data/ssh.pid")
      if [[ $(cat "/proc/$pid/comm") = sshd ]];then kill "$pid";fi
    fi
    docker ps -aq | xargs -r docker rm -f >/dev/null
    docker network prune -f >/dev/null
    systemctl stop docker.socket docker.service containerd.service
    archive=$(mktemp -d "$base/$prev.XXXXXXXX")
    for p in /var/lib/docker /var/lib/containerd /etc/dokploy /var/lib/dokku /data/coolify /run/kaien-fixture* "$base/work"; do
      if [[ -e "$p" ]];then mv "$p" "$archive/";fi
    done
  fi
  test ! -e /var/lib/docker
  test ! -e /var/lib/containerd
  cp -a --reflink=auto "$base/docker" /var/lib/docker
  cp -a --reflink=auto "$base/containerd" /var/lib/containerd
  cp -a "$base/template" "$base/work"
  echo "$2" >"$base/current"
  installed_at=$(python3 -c 'import time; print(time.monotonic())')
  systemctl start containerd docker
  cd "$base/work"
  test "$(docker ps -a --format '{{.Names}}')" = bench-registry
  if [[ $2 = builder ]]; then docker rm bench-registry;exit;fi
  # Only the disposable work copy is modified for the worker crossover.
  if [[ -n ${KAIEN_BENCH_WORKERS:-} ]]; then
    [[ $2 = kaien && $KAIEN_BENCH_WORKERS =~ ^(4|5|6)$ ]]
    grep -q -- '--setenv=RUST_LOG=warn' fixture.sh
    sed -i "s/--setenv=RUST_LOG=warn/--setenv=KAIEN_PROXY_WORKERS=$KAIEN_BENCH_WORKERS --setenv=RUST_LOG=warn/" fixture.sh
  fi
  export KAIEN_BENCH_VERSION=0.9.0
  # The guest shell expands its own positional arguments.
  # shellcheck disable=SC2016
  unshare --uts bash -ec 'hostname "lima-kaien-bench-$1"; bash matched/install.sh "$1"' -- "$2"
  python3 -c 'import time,sys; print(time.monotonic()-float(sys.argv[1]))' "$installed_at" > data/install-clock
  sync
  echo 3 >/proc/sys/vm/drop_caches
  ;;
 *) exit 2 ;;
esac
