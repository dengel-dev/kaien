#!/bin/bash
# Run only against the fully prepared disposable pair in dedicated/README.md.
# Each individual invocation replaces all Docker state on the named fixture.
set -euo pipefail
test "$#" = 1
case "$1" in compose[123]|kaien[123]|dokploy[123]|coolify[123]) ;; *) exit 2;; esac
label=$1
flag=
if [[ "$label" = *3 ]]; then flag=--fixed; fi
platform=${label%?}
test ! -e "$label.jsonl"
test ! -e "$label.sha256"
[[ ${BENCH_ID:-} =~ ^kaien-perf-[0-9a-f]{12}$ ]]
for role in server client; do
  test "$(ssh -F ssh "$role" 'hostname -s')" = "$BENCH_ID-$role"
done
test ! -f finish
shasum -a 256 probe kaien >"$label.sha256"
test "$(ssh -F ssh client 'sha256sum probe/probe'|cut -d' ' -f1)" = "$(awk 'NR==1 {print $1}' "$label.sha256")"
test "$(ssh -F ssh server 'sudo -n sha256sum /var/lib/nma-3062/template/kaien-0.9.0-linux-x86_64/kaien'|cut -d' ' -f1)" = "$(awk 'NR==2 {print $1}' "$label.sha256")"
echo "$(date -u) $label start"
ssh -F ssh server "sudo -n bash scripts/benchmarks/dedicated/node.sh reset $platform" >"$label.reset" 2>&1
for f in certs/default.crt body-1; do
  target=default.crt
  if [[ "$f" = body-1 ]];then target=body;fi
  ssh -F ssh server "sudo -n cat /var/lib/nma-3062/work/data/$f" |ssh -F ssh client "cat >probe/$target"
done
ssh -F ssh server "sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-$platform;cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/real/four.py $platform $flag'" >"$label.jsonl" 2>"$label.err"
if [[ "$flag" = --fixed ]]; then
  jq -es 'last.kind=="complete" and (map(select(.kind=="sustained"))|length)==1' "$label.jsonl"
else
  jq -es 'last.kind=="complete" and (map(select(.kind=="change"))|length)==30 and (map(select(.kind=="bracket"))|length)==1' "$label.jsonl"
fi
echo "$(date -u) $label done"
