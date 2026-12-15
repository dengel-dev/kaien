"""Read-only local Docker image inventory and conservative retention dry run."""

import argparse
import http.client
import json
import re
import socket
from collections import Counter
from pathlib import Path
from urllib.parse import urlencode

ALL = "/images/json?all=1"
CONTAINERS = "/containers/json?all=1"
DANGLING = "/images/json?" + urlencode({"filters": '{"dangling":["true"]}'})
USAGE = "/system/df?type=image"


def _require(ok, message):
    if not ok:
        raise ValueError(message)


def _identity(value):
    _require(
        isinstance(value, str) and re.fullmatch("sha256:[0-9a-f]{64}", value),
        "expected an exact Docker image ID",
    )
    return value


def _count(value):
    _require(type(value) is int and value >= 0, "missing or invalid counter")
    return value


def _get(path):
    # Ignore Docker contexts and remote daemon configuration. Never echo the
    # raw responses, which may contain local paths, command lines or labels.
    client = http.client.HTTPConnection("localhost", timeout=60)
    with socket.socket(socket.AF_UNIX) as sock:
        try:
            sock.settimeout(60)
            sock.connect("/var/run/docker.sock")
            client.sock = sock
            client.request("GET", path)
            response = client.getresponse()
            _require(response.status == 200, "Docker inventory read failed")
            return json.load(response)
        finally:
            client.close()


def _images(rows):
    _require(isinstance(rows, list), "missing image list")
    result = {_identity(row["Id"]): row for row in rows}
    _require(len(result) == len(rows), "duplicate image IDs")
    return result


def _refs(names):
    # Older Docker versions return null for untagged images.
    if names is None:
        return ()
    _require(
        isinstance(names, list) and all(isinstance(n, str) and n for n in names),
        "invalid repository references",
    )
    return tuple(sorted(names))


def _metadata(key, row):
    if not {"ParentId", "RepoTags", "RepoDigests"} <= row.keys():
        # Some daemons omit fields on the list endpoint. Never infer that
        # omission means no tags. Require confirmed metadata for this ID.
        detail = _get(f"/images/{key}/json")
        _require(detail["Id"] == key, "image changed during inspection")
        parent = detail["Parent"]
        tags, digests = detail["RepoTags"], detail["RepoDigests"]
    else:
        parent = row["ParentId"]
        tags, digests = row["RepoTags"], row["RepoDigests"]
    return (
        None if parent == "" else _identity(parent),
        _count(row["Size"]),
        _refs(tags),
        _refs(digests),
    )


def _graph():
    images = {key: _metadata(key, row) for key, row in _images(_get(ALL)).items()}
    # Count stopped and paused containers as well as running ones.
    rows = _get(CONTAINERS)
    containers = {r["Id"]: _identity(r["ImageID"]) for r in rows}
    _require(
        len(rows) == len(containers) and set(containers.values()) <= images.keys(),
        "unresolved Docker container identity",
    )
    return images, containers


def inventory():
    """Fetch sanitized counters for every local image, including intermediates."""
    graph, containers = _graph()
    counts = Counter(containers.values())
    dangling = _images(_get(DANGLING))
    usage = _get(USAGE)
    sizes = _images(usage["Images"])
    _require(
        dangling.keys() <= graph.keys()
        and sizes.keys() <= graph.keys()
        and (graph, containers) == _graph(),
        "Docker inventory changed during scan",
    )
    images = {}
    for key, (parent, size, tags, digests) in graph.items():
        row = sizes.get(key, {})
        shared = row.get("SharedSize", -1)
        if shared == -1:
            shared = None
        else:
            _require(
                _count(shared) <= size and row["Size"] == size,
                "invalid Docker layer accounting",
            )
        if row.get("Containers", -1) != -1:
            _require(
                _count(row["Containers"]) == counts[key],
                "container count changed during scan",
            )
        images[key] = {
            "parent": parent,
            "size_bytes": size,
            "shared_bytes": shared,
            "unique_bytes": size - shared if shared is not None else None,
            "containers": counts[key],
            "tags": len(tags),
            "digests": len(digests),
            "dangling": key in dangling,
        }
    snap = {"layer_bytes": _count(usage["LayersSize"]), "images": images}
    _validate(snap)
    return snap


def _validate(snap):
    _require(
        isinstance(snap, dict) and set(snap) == {"images", "layer_bytes"},
        "invalid snapshot",
    )
    _count(snap["layer_bytes"])
    images = snap["images"]
    _require(isinstance(images, dict) and images, "empty inventory")
    for key, row in images.items():
        _identity(key)
        _require(
            isinstance(row, dict)
            and set(row)
            == {
                "parent",
                "size_bytes",
                "shared_bytes",
                "unique_bytes",
                "containers",
                "tags",
                "digests",
                "dangling",
            },
            "invalid metadata",
        )
        for field in ("tags", "digests", "size_bytes", "containers"):
            _count(row[field])
        _require(type(row["dangling"]) is bool, "unknown dangling status")
        _require(row["parent"] is None or row["parent"] in images, "missing parent")
        shared, unique = row["shared_bytes"], row["unique_bytes"]
        if shared is None:
            _require(unique is None, "unknown shared size")
        else:
            _require(
                _count(shared) + _count(unique) == row["size_bytes"],
                "invalid layer accounting",
            )


def plan(snap, *, owned, current, rollback, preview, in_flight, pinned, shared):
    """Require the caller to account for every protection class explicitly."""
    _validate(snap)
    images = snap["images"]

    def ids(values):
        _require(
            isinstance(values, (list, tuple, set, frozenset)),
            "expected an explicit ID list",
        )
        keys = {_identity(v) for v in values}
        _require(keys <= images.keys(), "referenced image missing from inventory")
        return keys

    owned = ids(owned)
    protections = {
        "current": ids(current),
        "rollback": ids(rollback),
        "preview": ids(preview),
        "in_flight": ids(in_flight),
        "pinned": ids(pinned),
        "shared": ids(shared),
        "parent": {r["parent"] for r in images.values()},
        "unknown_owner": images.keys() - owned,
    }
    _require(
        protections["current"]
        and protections["rollback"]
        and protections["current"].isdisjoint(protections["rollback"]),
        "current and rollback evidence required",
    )
    protected = {}
    candidates = []
    for key, row in sorted(images.items()):
        reasons = [why for why, keys in protections.items() if key in keys]
        if row["containers"]:
            reasons.append("container")
        if row["tags"]:
            reasons.append("tagged")
        if row["digests"] > 1:
            reasons.append("multiple_manifests")
        if not row["dangling"]:
            reasons.append("not_dangling")
        if reasons:
            protected[key] = reasons
        else:
            candidates.append(key)
    sizes = [images[key]["unique_bytes"] for key in candidates]
    return {
        "dry_run": True,
        "candidates": candidates,
        "protected": protected,
        "candidate_unique_bytes": None if None in sizes else sum(sizes),
    }


def _read(path):
    def strict(pairs):
        data = dict(pairs)
        _require(len(data) == len(pairs), "duplicate JSON key")
        return data

    return json.loads(path.read_text(), object_pairs_hook=strict)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--snapshot",
        type=Path,
        help="read an offline inventory instead of local Docker",
    )
    parser.add_argument(
        "--ledger",
        type=Path,
        help="supply reviewed ownership and protections to plan retention",
    )
    args = parser.parse_args()
    try:
        snap = _read(args.snapshot) if args.snapshot else inventory()
        if args.ledger:
            result = plan(snap, **_read(args.ledger))
        else:
            _validate(snap)
            result = snap
    except (ValueError, TypeError, KeyError, OSError, http.client.HTTPException):
        parser.error(
            "Incomplete Docker inventory or protection evidence. No plan generated."
        )
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
