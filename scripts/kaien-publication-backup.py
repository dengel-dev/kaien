"""Private helper for the controller backup and restore scripts."""
import hashlib
import json
import os
from contextlib import closing
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import sys
import tarfile
import uuid

DIRECTORIES = ("publication-control", "publication-attempts")
MANIFEST = "publication-v1.json"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate publication field")
    return result


def validate(directory, data):
    obj = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    require(isinstance(obj, dict), "invalid publication record")
    if directory == "publication-control":
        require(set(obj) == {"paused", "generation"} and type(obj["paused"]) is bool,
                "invalid publication gate")
        ids = ["generation"]
    elif set(obj) == {"baseline", "candidates"}:
        require(isinstance(obj["candidates"], dict) and len(obj["candidates"]) <= 32,
                "invalid scheduled push candidates")
        for commit, job in obj["candidates"].items():
            require(re.fullmatch("[0-9a-f]{40}", commit) and commit != "0" * 40
                    and str(uuid.UUID(job)) == job, "invalid scheduled push candidate")
        ids = ["baseline"]
    else:
        require(set(obj) - {"independent"} == {"baseline", "commit", "job"}
                and type(obj.get("independent", False)) is bool
                and re.fullmatch("[0-9a-f]{40}", obj["commit"]), "invalid publication attempt")
        ids = ["baseline", "job"]
    for field in ids:
        require(str(uuid.UUID(obj[field])) == obj[field], "invalid publication identifier")


def inventory(root, destination=None, *, restoring=False):
    """Read only flat, bounded records. Neither follow links nor copy extra files."""
    result = {}
    for directory in DIRECTORIES:
        source = root / directory
        if destination:
            (destination / directory).mkdir(mode=0o700)
        try:
            mode = source.lstat().st_mode
        except FileNotFoundError:
            if restoring:
                raise
            continue  # never used on this installation
        require(stat.S_ISDIR(mode), "invalid publication directory")
        if restoring:
            require(stat.S_IMODE(mode) == 0o700, "unsafe publication directory mode")
        for path in source.iterdir():
            require(re.fullmatch(r"[0-9a-f]{64}\.json", path.name), "invalid publication filename")
            meta = path.lstat()
            require(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1 and meta.st_size <= 4096,
                    "invalid publication file")
            if restoring:
                require(stat.S_IMODE(meta.st_mode) == 0o600, "unsafe publication file mode")
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as stream:
                data = stream.read(4097)
            require(len(data) <= 4096, "oversize publication record")
            validate(directory, data)
            key = directory + "/" + path.name
            result[key] = hashlib.sha256(data).hexdigest()
            if destination:
                with (destination / key).open("xb") as out:
                    out.write(data)
    return result


def snapshot(live, staged):
    records = inventory(live, staged)
    # SQLite's online backup includes committed WAL data. A concurrently
    # changed marker must match both reads AND the snapshot's digest.
    with closing(sqlite3.connect((live / "kaien.db").as_uri() + "?mode=ro", uri=True)) as src, \
            closing(sqlite3.connect(staged / "kaien.db")) as db:
        src.backup(db)
        # Keep all subsequent edits in the portable file. Kaien switches
        # back to WAL when opening the restored database.
        require(db.execute("PRAGMA journal_mode=DELETE").fetchone() == ("delete",),
                "cannot consolidate snapshot")
        require(inventory(live) == records, "publication changed during backup, retry")
        if migrated(db):
            require(has_index(db), "missing publication index")
        db.execute("CREATE TABLE IF NOT EXISTS publication_files "
                   "(relative_path TEXT PRIMARY KEY NOT NULL, digest TEXT NOT NULL)")
        # Index older file-only records in the copy. Never replace a digest.
        db.executemany("INSERT OR IGNORE INTO publication_files VALUES(?,?)", records.items())
        require(index(db) == records, "publication evidence missing or changed")
        db.commit()
    (staged / MANIFEST).write_text(json.dumps(records, sort_keys=True) + "\n")


def migrated(db):
    return db.execute("SELECT 1 FROM sqlite_master WHERE name='schema_migrations'").fetchone() and \
        db.execute("SELECT 1 FROM schema_migrations WHERE version=12").fetchone()


def has_index(db):
    return db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='publication_files'").fetchone()


def index(db):
    return dict(db.execute("SELECT relative_path,digest FROM publication_files"))


def unpack(archive, root, legacy):
    # The caller has already checked GPG's exit status. Never recreate links,
    # ownership or special files from an archive, even for an inspection.
    seen = set()
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            parts = member.name.split("/")
            require(parts[0] in ("etc", "var") and not set(parts) & {"", ".", ".."}
                    and member.name not in seen and (member.isdir() or member.isfile()),
                    "unsafe or duplicate archive entry")
            # A portable snapshot is a standalone database. Never replay
            # journal pages supplied separately from the checked snapshot.
            require(member.name not in {"var/kaien.db-wal", "var/kaien.db-shm", "var/kaien.db-journal"},
                    "unexpected database journal")
            seen.add(member.name)
            path = root / member.name
            if len(parts) > 1 and parts[0] == "var" and parts[1] in (*DIRECTORIES, MANIFEST):
                require(member.mode == (0o700 if member.isdir() else 0o600),
                        "unsafe archived publication permissions")
                if parts[1] != MANIFEST:
                    require((len(parts) == 2 and member.isdir()) or
                            (len(parts) == 3 and member.isfile() and member.size <= 4096),
                            "unexpected publication entry")
            if member.isdir():
                path.mkdir(mode=0o700)
            else:
                with tar.extractfile(member) as src, path.open("xb") as out:
                    shutil.copyfileobj(src, out)
    var = root / "var"
    with closing(sqlite3.connect((var / "kaien.db").as_uri() + "?mode=ro", uri=True)) as db:
        if legacy:
            require(not any((var / name).exists() for name in (*DIRECTORIES, MANIFEST))
                    and not has_index(db) and not migrated(db),
                    "not a legacy archive")
            return
        records = inventory(var, restoring=True)
        manifest = json.loads((var / MANIFEST).read_text(), object_pairs_hook=unique)
        require(manifest == records == index(db), "publication inventory mismatch")
    (var / MANIFEST).unlink()  # archive metadata, not controller state


if __name__ == "__main__":
    os.umask(0o077)
    action, source, target = sys.argv[1:]
    try:
        if action == "snapshot":
            snapshot(Path(source).absolute(), Path(target).absolute())
        else:
            require(action in ("restore", "legacy"), "unknown restore mode")
            unpack(source, Path(target).absolute(), action == "legacy")
    except (OSError, sqlite3.Error, ValueError, TypeError, AttributeError, tarfile.TarError) as err:
        # Never echo record contents, filenames or database strings.
        sys.exit(f"kaien backup validation failed ({type(err).__name__}). Check archive format and publication evidence.")
