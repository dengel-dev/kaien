#!/bin/sh
# Linux-only installer regression test. The candidate is never executed.
set -eu
installer=$(cd "$(dirname "$0")" && pwd)/install.sh
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/bin" "$dir/dist"
cd "$dir/dist"
printf '#!/bin/sh\nexit 91\n' > kaien
cp kaien kaien-agent
sha256sum kaien >kaien.sha256
sha256sum kaien-agent >kaien-agent.sha256
install_release() { "$installer" --bin-dir "$dir/bin" "$@" .; }
install_release
test -x "$dir/bin/kaien"
cmp kaien "$dir/bin/kaien"
install_release --agent
cmp kaien-agent "$dir/bin/kaien-agent"
if install_release --sha256 bad; then exit 1; fi
if "$installer" --bin-dir "$dir/bin" https://example.invalid; then exit 1; fi
printf 'modified\n' >>kaien
if install_release; then exit 1; fi
cmp kaien-agent "$dir/bin/kaien"
sha256sum kaien >kaien.sha256
echo 'extra line' >>kaien.sha256
if install_release; then exit 1; fi
echo 'PASS installer checks'

# Use non-executable data for both binaries. Exercise integrity failure
# before selection and never allow v3 over the one-pin HTTPS interface.
install_release --prefer-v3 && exit 1
cp kaien-agent kaien
sha256sum kaien >kaien.sha256
install_release --prefer-v3
cmp kaien "$dir/bin/kaien"
if install_release --agent --prefer-v3; then exit 1; fi
if install_release --prefer-v3 --sha256 bad; then exit 1; fi
if "$installer" --bin-dir "$dir/bin" --prefer-v3 https://example.invalid; then exit 1; fi
printf '#!/bin/sh\nexit 92\n' >kaien-v3
if install_release --prefer-v3; then exit 1; fi
sha256sum kaien-v3 >kaien-v3.sha256
install_release --prefer-v3
cmp kaien "$dir/bin/kaien"
printf 'modified\n' >>kaien-v3
if install_release --prefer-v3; then exit 1; fi
cmp kaien "$dir/bin/kaien"
rm kaien-v3
ln -s kaien kaien-v3
if install_release --prefer-v3; then exit 1; fi
echo 'PASS optimized selection integrity checks'

# A local archive supplies the entire backup toolset. Validation must finish
# before the first write, including during upgrades of an existing timer.
tools="kaien-publication-backup.py kaien-backup.sh kaien-restore-drill.sh kaien-backup-alert.sh"
for file in $tools; do
    printf 'fixture %s\n' "$file" > "$file"
    sha256sum "$file" > "$file.sha256"
done
if install_release --backup-tools --agent; then exit 1; fi
if install_release --backup-tools --prefer-v3; then exit 1; fi
if install_release --backup-tools --sha256 bad; then exit 1; fi
if "$installer" --bin-dir "$dir/bin" --backup-tools https://example.invalid; then exit 1; fi
install_release --backup-tools
for file in $tools; do
    cmp "$file" "$dir/bin/$file"
    case "$file" in *.sh) test -x "$dir/bin/$file" ;; *.py) test ! -x "$dir/bin/$file" ;; esac
done
helper=kaien-publication-backup.py
printf 'new helper\n' > "$helper"
sha256sum "$helper" > "$helper.sha256"
printf 'tamper\n' >> kaien-backup-alert.sh
if install_release --backup-tools; then exit 1; fi
test "$(cat "$dir/bin/$helper")" = "fixture $helper"
sha256sum kaien-backup-alert.sh > kaien-backup-alert.sh.sha256
mv "$helper" original
ln -s original "$helper"
if install_release --backup-tools; then exit 1; fi
unlink "$helper"
mv original "$helper"
mv "$dir/bin/kaien-backup-alert.sh" "$dir/bin/existing"
ln -s existing "$dir/bin/kaien-backup-alert.sh"
if install_release --backup-tools; then exit 1; fi
test "$(cat "$dir/bin/$helper")" = "fixture $helper"
test -L "$dir/bin/kaien-backup-alert.sh"
echo 'PASS backup tool integrity checks'
