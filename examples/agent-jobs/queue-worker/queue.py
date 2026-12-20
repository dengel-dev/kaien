"""Synthetic single-consumer queue on a Kaien-owned volume."""
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time

ROOT = Path(os.environ.get("QUEUE_ROOT", "/work"))


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic_json(path, value):
    temp = path.with_suffix(".tmp")
    with temp.open("w") as stream:
        json.dump(value, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temp, path)
    sync_dir(path.parent)


def directories():
    for name in ("items", "results"):
        (ROOT / name).mkdir(exist_ok=True)


def enqueue(items):
    directories()
    for item in items:
        ident = item["id"]
        if not re.fullmatch(r"[a-z0-9-]{1,63}", ident):
            raise ValueError("Invalid item ID")
        path = ROOT / "items" / (ident + ".json")
        if path.exists():
            if json.loads(path.read_text()) != item:
                raise ValueError("Item ID reused with different content")
        else:
            atomic_json(path, item)


def result_for(item):
    payload = json.dumps(item["payload"], sort_keys=True, separators=(",", ":"))
    return {"id": item["id"], "sha256": hashlib.sha256(payload.encode()).hexdigest()}


def consume(crash):
    directories()
    while True:
        for path in sorted((ROOT / "items").glob("*.json")):
            item = json.loads(path.read_text())
            result = ROOT / "results" / path.name
            expected = result_for(item)
            if result.exists():
                if json.loads(result.read_text()) != expected:
                    raise ValueError("Conflicting result")
                continue
            atomic_json(result, expected)
            # Simulate a crash after durable commit and before the next scan.
            marker = ROOT / "crashed.json"
            if crash and not marker.exists():
                atomic_json(marker, True)
                os._exit(7)
        time.sleep(0.25)


def audit():
    items = {p.stem: json.loads(p.read_text()) for p in (ROOT / "items").glob("*.json")}
    results = {p.stem: json.loads(p.read_text()) for p in (ROOT / "results").glob("*.json")}
    return {"items": sorted(items), "results": results,
            "valid": all(k in items and v == result_for(items[k]) for k, v in results.items()),
            "crashed": (ROOT / "crashed.json").exists()}


if __name__ == "__main__":
    action = sys.argv[1]
    if action == "consume":
        consume("--crash-once" in sys.argv[2:])
    elif action == "enqueue":
        enqueue(json.loads(sys.argv[2]))
    elif action == "audit":
        print(json.dumps(audit(), sort_keys=True))
    else:
        raise ValueError("Unknown action")
