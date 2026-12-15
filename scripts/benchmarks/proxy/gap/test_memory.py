"""Run from scripts/benchmarks/proxy with python3 -m unittest gap.test_memory."""
import io
import json
import os
from pathlib import Path
import sys
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from gap.memory import breakdown


ROLLUP = (b"1000-ffff ---p 00000000 00:00 0 [rollup]\n"
          b"Rss: 79 kB\nPss: 58 kB\nPrivate_Dirty: 10 kB\n")


def mapping(name, pss, dev=b"00:00 0", perms=b"rw-p"):
    return (b"abcdef00-abcdef10 " + perms + b" 00000000 " + dev + b" " + name +
            b"\nPss: %d kB\nPrivate_Dirty: 1 kB\nVmFlags: rd wr\n" % pss)


def sample(smaps, rollup=ROLLUP):
    exe = SimpleNamespace(st_dev=os.makedev(8, 10), st_ino=4321)
    with patch("gap.memory.Path.stat", return_value=exe), \
         patch("gap.memory.Path.open", side_effect=[io.BytesIO(rollup), io.BytesIO(smaps)]):
        return breakdown(99999)


class MemoryTests(unittest.TestCase):
    def test_device_and_inode_identify_all_executable_segments(self):
        path = b"/private name/kaien (deleted)"
        maps = b"".join([
            mapping(path, 1, b"08:0a 4321", b"r-xp"),
            mapping(path, 2, b"08:0a 4321"),
            mapping(path, 3, b"09:0a 4321"),
            mapping(b"/private/\xff", 4, b"08:0a 4322", b"r-xp"),
            mapping(b"[heap]", 5),
            mapping(b"", 6),
            mapping(b"[anon:secret]", 7),
            mapping(b"[vdso]", 8),
            mapping(b"[stack]", 9),
            mapping(b"[stack:12345]", 10),
        ])
        fields = b"Pss_Anon: 49 kB\nPss_File: 8 kB\nPss_Shmem: 1 kB\n"
        result = sample(maps, ROLLUP + fields)
        self.assertEqual(json.loads(json.dumps(result)), dict(
            pss_kib=58, rss_kib=79, private_dirty_kib=10,
            pss_anon_kib=49, pss_file_kib=8, pss_shmem_kib=1,
            pss_by_mapping_kib=dict(executable=3, other_files=7, heap=5,
                                    anonymous=21, stacks=19),
            private_dirty_by_mapping_kib=dict(executable=2, other_files=2, heap=1,
                                              anonymous=3, stacks=2),
            pss_rollup_delta_kib=3))

    def test_separate_snapshots_can_have_negative_delta(self):
        result = sample(mapping(b"", 60))
        self.assertEqual(result["pss_rollup_delta_kib"], -2)
        self.assertEqual(result["pss_kib"], 58)
        self.assertNotIn("pss_anon_kib", result)

    def test_reject_incomplete_or_corrupt_samples(self):
        good = mapping(b"", 4)
        for data in (b"", good + b"Pss: 4 kB\n", good.replace(b"Pss:", b"SwapPss:"),
                     good.replace(b"kB", b"B"), good + b"1234-5678 rw-p 0 00:00 0\n"):
            with self.assertRaises(ValueError):
                sample(data)
        with self.assertRaises(ValueError):
            sample(good, ROLLUP.replace(b"Pss:", b"SwapPss:"))

    def test_live_process(self):
        native = os.environ.get("KAIEN_REQUIRE_NATIVE_PROCFS") == "1"
        if sys.platform != "linux" and not native:
            self.skipTest("requires Linux procfs")
        self.assertEqual(sys.platform, "linux")
        pid = os.getpid()
        rollup = Path("/proc") / str(pid) / "smaps_rollup"
        if not rollup.exists():
            # No estimate or zero PSS may be reported for a missing rollup.
            self.assertFalse(native, "native benchmark requires smaps_rollup")
            with self.assertRaises(FileNotFoundError) as error:
                breakdown(pid)
            self.assertEqual(error.exception.filename, str(rollup))
            return
        result = breakdown(pid)
        self.assertGreater(result["pss_kib"], 0)
        self.assertGreaterEqual(result["rss_kib"], result["pss_kib"])
        self.assertGreater(sum(result["pss_by_mapping_kib"].values()), 0)
