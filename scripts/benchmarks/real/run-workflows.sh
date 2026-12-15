#!/bin/bash
set -euo pipefail
umask 077
arm=$1
[[ $(cat tag) =~ ^kaien-perf-[0-9a-f]{12}$ ]] || exit 2
platform=${arm%?}
case "$platform" in kaien|dokploy|coolify|compose) ;; *) exit 2;; esac
[[ "$arm" =~ ^[a-z]+[0-9]$ && ! -f finish ]]
test "$(ssh -F ssh server 'hostname -s')" = "$(cat tag)-server"
test $(($(date +%s)-$(stat -f %m heartbeat))) -lt 50
test $(( $(cat deadline)-$(date +%s) )) -gt 600
base="/var/lib/nma-3062/work"
prefix="sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-$platform; cd $base; exec python3 -Bu /home/debian/scripts/benchmarks/real/workflow_guest.py $platform"
out="ux-$arm.jsonl"
shift
for action in "$@"; do
 case "$action" in
  reset)
   test ! -e "$out"
   ssh -F ssh server "sudo bash scripts/benchmarks/dedicated/node.sh reset $platform" >"ux-$arm.reset" 2>&1
   ssh -F ssh server "sudo -n cat $base/data/install-clock" |jq -c --arg platform "$platform" '{platform:$platform,stage:"installed",clock:.}' >"$out"
   ;;
  first|git|postgres|broken|diagnose|restore|candidate|check|rollback|verify)
   test -s "$out"
   echo "$(date -u) $arm $action"
   ssh -F ssh server "$prefix $action'" </dev/null 2>>"ux-$arm.err" | tee -a "$out"
   ;;
  *) exit 2;;
 esac
done
