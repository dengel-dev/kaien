"""Offline cross-checks for the saved Web and TUI evidence."""

import base64
import hashlib
import json
import sys
from pathlib import Path

from observe import check, verify


# Fresh runs write PNGs. The text-only publication path wraps each original
# PNG in an SVG. Check the original bytes as well as the repository manifest.
def screenshots(root):
    originals = {
        "web-plan": "a78772f1dc9856b97b65222611b63c98235422d17e2977c555e617d0e011abd8",
        "web-published": "838110771a3664ed955d6c990f2446ac7d3522125414b408fa2b6abd83799d7b",
        "web-verified": "4d8e1d76c2e30e38cc9a2c8c898c5ad6d81f75e2fc2a22c13dd3abd04ec8625b",
    }
    for name, digest in originals.items():
        svg = root / (name + ".svg")
        if svg.exists():
            encoded = (
                svg.read_text()
                .split('href="data:image/png;base64,', 1)[1]
                .split('"', 1)[0]
            )
            data = base64.b64decode(encoded, validate=True)
            check(hashlib.sha256(data).hexdigest() == digest)
        else:
            data = (root / (name + ".png")).read_bytes()
        check(data.startswith(b"\x89PNG\r\n\x1a\n"))


root = Path(sys.argv[1])
reports = []
for side in ("web", "tui"):
    info = json.loads((root / (side + ".json")).read_text())
    r = info["receipt"]
    verify(r)
    check(
        r["app_name"] == side + "-accept" and r["domain"] == side + "-accept.localhost"
    )
    check(
        info["observed_image"] == r["image_digest"] and r["image_ref"] == "nginx:alpine"
    )
    check(
        info["cli_verification"]["receipt_id"] == r["id"]
        and info["cli_verification"]["signing_key_id"] == r["signing_key_id"]
        and info["cli_verification"]["verified"] is True
    )
    check(
        info["status"] == "Success"
        and info["http"] == 200
        and info["title"] == "Welcome to nginx!"
    )
    check(info["url"].startswith("https://" + r["domain"] + "/?probe="))
    check("GET /?" + info["url"].split("?")[1] + ' HTTP/1.1" 200 ' in info["request"])
    if side == "tui":
        check("Verified receipt " + r["id"] in (root / "tui-verified.txt").read_text())
    else:
        screenshots(root)
    reports.append(info)
    print(side, r["id"], "verified")
a, b = reports
check(a["receipt"]["signing_key_id"] == b["receipt"]["signing_key_id"])
check(a["container"] != b["container"] and a["receipt"]["id"] != b["receipt"]["id"])
check(a["request"] != b["request"])
