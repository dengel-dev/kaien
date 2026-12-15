#!/bin/bash
# Add one explicit command to a temporary copy. Refuse a changed baseline.
set -euo pipefail
test "$#" -eq 1
test ! -e "$1"
python3 - "$(dirname "$0")" "$1" <<'PY'
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

src = Path(sys.argv[1])
source = (src / "diagnostic.go").read_bytes()
if hashlib.sha256(source).hexdigest() != "917dea54855992540f98171d5677423704b32b13407b3467fe5060e75c450f6a":
    raise ValueError("review changes to diagnostic.go before building priming variant")
s = source.decode()
for old, new in [
    ('defer client.CloseIdleConnections()', 'defer client.CloseIdleConnections()\n\tpool := trackPool(client)'),
    ('for in.Scan() {', '''for in.Scan() {
        if in.Text() == "prime" {
            if err := json.NewEncoder(os.Stdout).Encode(pool.prime(client, url, bodies)); err != nil {
                panic(err)
            }
            continue
        }'''),
    ('Encode(run(client,', 'Encode(pool.measure(client,'),
]:
    if s.count(old) != 1:
        raise ValueError("unexpected generator entry point")
    s = s.replace(old, new)
with tempfile.TemporaryDirectory() as work:
    tmp = Path(work)
    (tmp / "diagnostic.go").write_text(s)
    shutil.copyfile(src / "primed.go", tmp / "primed.go")
    subprocess.run(["go", "build", "-trimpath", "-o", sys.argv[2], tmp / "diagnostic.go", tmp / "primed.go"],
                   env=dict(os.environ, CGO_ENABLED="0", GOOS="linux", GOARCH="amd64"), check=True)
PY
