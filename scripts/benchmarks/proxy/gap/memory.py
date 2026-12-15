"""Post-window diagnostics for one Linux process. Keep the timed group PSS sample.

The kernel rollup and mapping totals are separate reads. Per-mapping PSS is
truncated to KiB, so even a quiet process can have a nonzero rollup delta.
Mapping names describe the VMA, not the physical page type: private copies of
executable data still belong to the executable here. Only labelled stacks are
identifiable. Unlabelled worker stacks and special mappings fall under anonymous.
"""
import os
from pathlib import Path
import re


_BUCKETS = ("executable", "other_files", "heap", "anonymous", "stacks")
_FIELDS = {b"Pss", b"Private_Dirty", b"Rss", b"Pss_Anon", b"Pss_File", b"Pss_Shmem"}
_HEADER = re.compile(rb"[0-9a-f]+-[0-9a-f]+ ")


def _records(lines):
    # Parse bytes because mapped paths need not be UTF-8. Never emit path names.
    header, values = None, {}
    for line in lines:
        if _HEADER.match(line):
            if header is not None:
                yield header, values
            header, values = line, {}
            continue
        key, _, tail = line.partition(b":")
        if key in _FIELDS:
            parts = tail.split()
            if (header is None or key in values or len(parts) != 2 or
                    not parts[0].isdigit() or parts[1] != b"kB"):
                raise ValueError("invalid smaps field")
            values[key] = int(parts[0])
    if header is None:
        raise ValueError("missing smaps header")
    yield header, values


def _bucket(header, exe):
    _, _, _, dev, inode, *label = header.strip().split(None, 5)
    if int(inode):
        major, minor = (int(x, 16) for x in dev.split(b":"))
        identity = (major, minor, int(inode))
        return "executable" if identity == exe else "other_files"
    if label == [b"[heap]"]:
        return "heap"
    if label and re.fullmatch(rb"\[stack(?::[0-9]+)?\]", label[0]):
        return "stacks"
    return "anonymous"


def breakdown(pid):
    """Return one process's rollup and disjoint mapping totals, all in KiB."""
    proc = Path("/proc") / str(pid)
    stat = (proc / "exe").stat()
    exe = (os.major(stat.st_dev), os.minor(stat.st_dev), stat.st_ino)
    with (proc / "smaps_rollup").open("rb") as stream:
        (_, totals), = _records(stream)
    if not {b"Pss", b"Private_Dirty", b"Rss"} <= totals.keys():
        raise ValueError("incomplete smaps rollup")
    pss = dict.fromkeys(_BUCKETS, 0)
    dirty = dict.fromkeys(_BUCKETS, 0)
    with (proc / "smaps").open("rb") as stream:
        for header, fields in _records(stream):
            if not {b"Pss", b"Private_Dirty"} <= fields.keys():
                raise ValueError("incomplete smaps mapping")
            category = _bucket(header, exe)
            pss[category] += fields[b"Pss"]
            dirty[category] += fields[b"Private_Dirty"]
    return {**{k.decode("ascii").lower() + "_kib": v for k, v in totals.items()},
            "pss_by_mapping_kib": pss, "private_dirty_by_mapping_kib": dirty,
            "pss_rollup_delta_kib": totals[b"Pss"] - sum(pss.values())}
