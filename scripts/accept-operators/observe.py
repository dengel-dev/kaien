import base64
import hashlib
import json
import re
import secrets
import subprocess
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey


def check(ok):
    if not ok:
        raise ValueError("Check failed")


def run(*a):
    return subprocess.check_output(a, text=True).strip()


def guest(cmd):
    return run("./guest", cmd)


def cli(*args):
    return json.loads(guest("sudo kaien apps " + " ".join(args) + " 2>/dev/null"))


def verify(r):
    from cryptography.exceptions import InvalidSignature

    payload = "kaien-receipt-v1"
    for label, key in zip(
        [
            "id",
            "app",
            "name",
            "domain",
            "commit",
            "source",
            "digest",
            "image",
            "prev",
            "at",
        ],
        [
            "id",
            "app_id",
            "app_name",
            "domain",
            "commit",
            "source",
            "image_digest",
            "image_ref",
            "previous_image_digest",
            "deployed_at",
        ],
    ):
        value = r[key] or "-"
        if key == "deployed_at":
            value = value.replace("Z", "+00:00")
        payload += "\n" + label + "=" + value
    pk = Ed25519PublicKey.from_public_bytes(bytes.fromhex(r["signing_key_id"]))
    sig = bytes.fromhex(r["signature"])
    pk.verify(sig, payload.encode())
    try:
        pk.verify(sig, payload.encode() + b"!")
    except InvalidSignature:
        return
    raise ValueError("Tampered payload accepted")


def observe():
    cert = x509.load_pem_x509_certificate(Path("default.crt").read_bytes())
    spki = cert.public_key().public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    pin = "sha256//" + base64.b64encode(hashlib.sha256(spki).digest()).decode()
    results = {}
    for side in ["web", "tui"]:
        name = side + "-accept"
        [d] = cli("deployments", name)
        [r] = cli("receipts", name)
        check(
            d["id"] == r["id"]
            and d["app_id"] == r["app_id"]
            and d["status"] == "Success"
            and r["app_name"] == name
            and r["domain"] == name + ".localhost"
        )
        v = cli("verify-receipt", name, r["id"])
        check(
            v["verified"]
            and v["receipt_id"] == r["id"]
            and v["signing_key_id"] == r["signing_key_id"]
        )
        verify(r)
        [cid] = d["new_containers"]
        check(re.fullmatch("[a-f0-9]{64}", cid))
        state = guest(
            "sudo docker inspect --format '{{.Image}} {{.State.Running}} {{.Name}}' "
            + cid
        )
        check(state == r["image_digest"] + " true /kaien-" + name + "-" + r["id"])
        token = secrets.token_hex(12)
        url = "https://" + r["domain"] + "/?probe=" + token
        response = run(
            "curl",
            "-fsSk",
            "--pinnedpubkey",
            pin,
            "--connect-to",
            r["domain"] + ":443:127.0.0.1:19443",
            "-w",
            "\n%{http_code}",
            url,
        )
        body, code = response.rsplit("\n", 1)
        check(code == "200" and "<title>Welcome to nginx!</title>" in body)
        results[side] = {
            "receipt": r,
            "cli_verification": v,
            "container": cid,
            "observed_image": state.split()[0],
            "status": d["status"],
            "tls_spki": pin,
            "url": url,
            "http": int(code),
            "title": "Welcome to nginx!",
        }
    for side, info in results.items():
        logs = guest("sudo docker logs " + info["container"] + " 2>&1")
        for other, s in results.items():
            probe = s["url"].split("?")[1]
            check((probe in logs) == (side == other))
        [line] = [l for l in logs.splitlines() if info["url"].split("?")[1] in l]
        check(" 200 " in line)
        info["request"] = line.split("] ")[1].split(' "-"')[0]
    for side, data in results.items():
        Path("evidence/" + side + ".json").write_text(
            json.dumps(data, indent=2, sort_keys=True) + "\n"
        )
        print(side, data["status"], data["receipt"]["id"], data["request"])


if __name__ == "__main__":
    observe()
