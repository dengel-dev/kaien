#!/usr/bin/env python3
"""Validate inert template metadata and Dockerfile FROM pins using the stdlib."""

import argparse
import datetime
import json
from pathlib import Path, PurePosixPath
import re
import sys

SLUG = r"[a-z0-9]+(?:-[a-z0-9]+)*"
NAME = r"[A-Za-z_][A-Za-z0-9_.-]*"
IMAGE = r"(?:localhost|[a-z0-9]+(?:[.-][a-z0-9]+)+)(?::[0-9]+)?/[a-z0-9]+(?:[._-]+[a-z0-9]+)*(?:/[a-z0-9]+(?:[._-]+[a-z0-9]+)*)*(?::[A-Za-z0-9_][A-Za-z0-9_.-]{0,127})?@sha256:[a-f0-9]{64}"
SECRET = re.compile(
    r"(?i)(?:\b(?:[\w-]*(?:password|passwd|secret|token|api[_-]?key|private[_-]?key))\s*[:=]\s*"
    r"[\"']?([^\s\"';,]+)|-----BEGIN [A-Z ]*PRIVATE KEY-----|"
    r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|AKIA[A-Z0-9]{16}|sk-[A-Za-z0-9_-]{20,}))"
)


def require(condition, where, reason):
    if not condition:
        raise ValueError(f"{where}: {reason}")


def fields(value, expected, where):
    require(isinstance(value, dict), where, "expected object")
    require(set(value) == set(expected.split()), where,
            f"expected exact fields: {expected}")


def string(value, where):
    require(isinstance(value, str) and bool(value.strip()), where, "expected nonempty text")
    return value


def pattern(value, regex, where):
    require(isinstance(value, str) and re.fullmatch(regex, value), where,
            f"invalid value; expected pattern {regex}")


def inert_text(value, where):
    string(value, where)
    for match in SECRET.finditer(value):
        assigned = match.group(1)
        if assigned and re.fullmatch(r"(?:\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*|<[A-Za-z_][A-Za-z0-9_ -]*>|\{\{[A-Za-z_][A-Za-z0-9_]*\}\}|\*+)", assigned):
            continue
        raise ValueError(f"{where}: possible literal credential; declare secret names only")


def relative_path(root, value, where, directory=False):
    string(value, where)
    path = PurePosixPath(value)
    require(not path.is_absolute() and "\\" not in value and
            all(part not in ("", ".", "..") for part in value.split("/")),
            where, "expected normalized repository-relative path")
    current = root
    for part in path.parts:
        current = current / part
        require(not current.is_symlink(), where, "symlink paths are prohibited")
    require(current.is_dir() if directory else current.is_file(), where,
            "referenced path must exist")
    return current


def pinned_dockerfile(path, where):
    if not path.exists() and not path.is_symlink():
        return
    require(not path.is_symlink() and path.is_file(), where, "Dockerfile must be a regular file")
    stages = set()
    stage_count = 0
    for number, line in enumerate(path.read_text().splitlines(), 1):
        location = f"{where}:{number}"
        if re.match(r"^\s*FROM\b", line, re.I):
            match = re.fullmatch(r"\s*FROM\s+(?:--platform=\S+\s+)?(\S+)(?:\s+AS\s+(\S+))?\s*", line, re.I)
            require(match, location, "unsupported FROM syntax; use explicit digest-pinned images")
            image, stage = match.groups()
            if image.lower() != "scratch" and image.lower() not in stages:
                pattern(image, IMAGE, location)
            if stage:
                stages.add(stage.lower())
            stage_count += 1
        elif re.match(r"^\s*COPY\b", line, re.I):
            # COPY may name an external image instead of an earlier stage.
            for source in re.findall(r"(?:^|\s)--from=(\S+)", line, re.I):
                is_index = source.isascii() and source.isdigit() and int(source) < stage_count - 1
                if source.lower() not in stages and not is_index:
                    pattern(source, IMAGE, location)



def validate_entry(entry, root, where):
    fields(entry, "id title summary kind maintainer version source resources permissions health_check setup teardown verification", where)
    pattern(entry["id"], SLUG, f"{where}.id")
    for key in ("title", "summary", "maintainer", "health_check"):
        inert_text(entry[key], f"{where}.{key}")
    pattern(entry["version"], r"v?[0-9]+(?:\.[0-9]+)*(?:[-+][A-Za-z0-9.-]+)*", f"{where}.version")
    require(entry["kind"] in ("app", "job", "worker", "service"), f"{where}.kind", "invalid kind")
    source = entry["source"]
    require(isinstance(source, dict), f"{where}.source", "expected object")
    if source.get("type") == "image":
        fields(source, "type image", f"{where}.source")
        pattern(source["image"], IMAGE, f"{where}.source.image")
        if entry["kind"] == "app":
            repository = source["image"].split("@sha256:", 1)[0]
            require(":" not in repository.rsplit("/", 1)[-1], f"{where}.source.image",
                    "Score app images require a digest without a version tag; record the version separately")
    elif source.get("type") == "example":
        fields(source, "type path image_input", f"{where}.source")
        path = relative_path(root, source["path"], f"{where}.source.path", directory=True)
        require(path.relative_to(root).parts[0] == "examples" and path != root / "examples",
                f"{where}.source.path", "expected directory under examples/")
        require(type(source["image_input"]) is bool, f"{where}.source.image_input", "expected boolean")
        if entry["kind"] in ("job", "worker"):
            require(source["image_input"], f"{where}.source.image_input", "job and worker examples require a runtime image digest input")
        pinned_dockerfile(path / "Dockerfile", str(path / "Dockerfile"))
    else:
        raise ValueError(f"{where}.source.type: expected image or example")
    resources = entry["resources"]
    fields(resources, "memory_mb cpu_millis pids", f"{where}.resources")
    for key, value in resources.items():
        require(type(value) is int and value > 0, f"{where}.resources.{key}", "expected positive integer")
    permissions = entry["permissions"]
    fields(permissions, "network secrets volumes", f"{where}.permissions")
    require(permissions["network"] in ("none", "bridge"), f"{where}.permissions.network", "invalid network")
    for key in ("secrets", "volumes"):
        values = permissions[key]
        require(isinstance(values, list), f"{where}.permissions.{key}", "expected array")
        for value in values:
            pattern(value, NAME, f"{where}.permissions.{key}")
        require(len(set(values)) == len(values), f"{where}.permissions.{key}", "duplicate names")
    for key in ("setup", "teardown"):
        values = entry[key]
        require(isinstance(values, list) and bool(values), f"{where}.{key}", "expected nonempty array")
        for index, value in enumerate(values):
            inert_text(value, f"{where}.{key}[{index}]")
    verification = entry["verification"]
    fields(verification, "status tested_version tested_at evidence", f"{where}.verification")
    if verification["status"] == "candidate":
        require(all(verification[key] is None for key in ("tested_version", "tested_at", "evidence")),
                f"{where}.verification", "candidate must not claim verification evidence")
    elif verification["status"] == "verified":
        string(verification["tested_version"], f"{where}.verification.tested_version")
        date = verification["tested_at"]
        pattern(date, r"[0-9]{4}-[0-9]{2}-[0-9]{2}", f"{where}.verification.tested_at")
        datetime.date.fromisoformat(date)
        relative_path(root, verification["evidence"], f"{where}.verification.evidence")
    else:
        raise ValueError(f"{where}.verification.status: expected candidate or verified")


def unique_object(items):
    result = {}
    for key, value in items:
        require(key not in result, "JSON", f"duplicate object key {key}")
        result[key] = value
    return result


def validate(root, catalog):
    data = json.loads(catalog.read_text(), object_pairs_hook=unique_object)
    fields(data, "schema_version templates", "catalog")
    require(type(data["schema_version"]) is int and data["schema_version"] == 1, "catalog.schema_version", "expected 1")
    require(isinstance(data["templates"], list), "catalog.templates", "expected array")
    ids = set()
    for index, entry in enumerate(data["templates"]):
        where = f"catalog.templates[{index}]"
        validate_entry(entry, root, where)
        require(entry["id"] not in ids, where, "duplicate template ID")
        ids.add(entry["id"])
    return len(ids)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--catalog", type=Path, default=Path("templates/catalog.json"))
    args = parser.parse_args()
    root = args.root.resolve()
    try:
        count = validate(root, root / args.catalog)
    except (ValueError, OSError) as exc:
        print(f"Template validation failed: {exc}", file=sys.stderr)
        return 1
    print(f"Validated {count} templates")
    return 0


if __name__ == "__main__":
    sys.exit(main())
