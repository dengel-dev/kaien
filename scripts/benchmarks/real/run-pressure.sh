#!/bin/bash
# Operator side. Only for a prepared dedicated pair with the hostname,
# disposable fixture and ingress restrictions in dedicated/README.md.
set -euo pipefail
test "$#" = 2
label=$1
variant=$2
prime=
setting=
case "$label" in
  diagnostic[12]) client=sleep-probe;;
  control|original[12]) client=probe;;
  paced[12]) client=paced-probe;;
  earlier[12]|matched[12]|timed[12]) client="${label%?}-probe";;
  timed[456][12]) client=timed-probe; setting="env KAIEN_BENCH_WORKERS=${label:5:1}";;
  four[12]) client=probe; setting="env KAIEN_BENCH_WORKERS=4";;
  six[12]) client=probe; setting="env KAIEN_BENCH_WORKERS=6";;
  primed[12]) client=primed-probe; prime=--prime;;
  ordinary[12]) client=primed-probe;;
  spin) client=spin-probe;;
  *) exit 2;;
esac
case "$variant" in
  base) ref=kaien;;
  prior) ref=next-kaien;;
  inline) ref=inline-kaien;;
  *) exit 2;;
esac
name=$label-$variant
test ! -e "$name.jsonl" && test ! -e "$name.sha256" || exit 1
test -n "$BENCH_ID"
[[ "$BENCH_ID" =~ ^kaien-perf-[0-9a-f]{12}$ ]]
test "$(ssh -F ssh server 'hostname -s')" = "$BENCH_ID-server"
test "$(ssh -F ssh client 'hostname -s')" = "$BENCH_ID-client"
scp -q -F ssh "$client" client:probe/probe
ssh -F ssh client "chmod 700 probe/probe"
# Bind evidence to the exact binaries, including the copy on the independent client.
shasum -a 256 "$client" "$ref" >"$name.sha256"
test "$(ssh -F ssh client 'sha256sum probe/probe' | cut -d' ' -f1)" = "$(awk 'NR==1 {print $1}' "$name.sha256")"
test "$(ssh -F ssh server "sha256sum $ref" | cut -d' ' -f1)" = "$(awk 'NR==2 {print $1}' "$name.sha256")"
echo "$(date -u) $name start"
ssh -F ssh server "sha256sum -c $ref.sha256 && sudo -n install -m755 $ref /var/lib/nma-3062/template/kaien-0.9.0-linux-x86_64/kaien"
ssh -F ssh server "sudo -n $setting bash scripts/benchmarks/dedicated/node.sh reset kaien" >"$name.reset" 2>&1
for f in certs/default.crt body-1; do
  target=default.crt
  if [[ "$f" = body-1 ]];then target=body;fi
  ssh -F ssh server "sudo -n cat /var/lib/nma-3062/work/data/$f" |ssh -F ssh client "cat >probe/$target"
done
ssh -F ssh server "sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-kaien;cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/real/pressure.py $prime'" >"$name.jsonl" 2>"$name.err"
jq -es 'last.kind=="verified" and (map(select(.kind=="confirm"))|length)==10' "$name.jsonl"
echo "$(date -u) $name done"
