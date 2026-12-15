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
