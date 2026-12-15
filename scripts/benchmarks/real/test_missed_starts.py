import tempfile
import unittest
from pathlib import Path

from missed_starts import HEADROOM, ORDER, PINNED, TIMED_HASH, crossover, explain
from test_qualification import encode, trial


class Crossover(unittest.TestCase):
    def test_matched_worker_order_and_pins(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for i, arm in enumerate(HEADROOM):
                rows = trial(True)
                rows[-1]["workers"] = int(arm[-2])
                for r in rows[2:-1]:
                    for field in ("start", "end"):
                        r[field]["t"] += 400 * i
                    r["paced"].update(
                        enqueue_expired=0,
                        dispatch_expired=0,
                        dispatch_wait_ns=66000 * r["scheduled"],
                        exchange_ns=100000 * r["scheduled"],
                        exchange_over_span=0,
                        longest_exchange_ns=100000,
                    )
                stem = folder / (arm + "-inline")
                stem.with_suffix(".jsonl").write_bytes(encode(rows))
                stem.with_suffix(".sha256").write_text(
                    f"{TIMED_HASH}  timed-probe\n{PINNED['inline-kaien']}  inline-kaien\n"
                )
            report = crossover(folder, headroom=True)
            self.assertEqual(
                [r["workers"] for r in report["trials"].values()], [4, 5, 6, 6, 5, 4]
            )
            rows[-1]["workers"] = 5
            stem.with_suffix(".jsonl").write_bytes(encode(rows))
            with self.assertRaisesRegex(ValueError, "fixture"):
                crossover(folder, headroom=True)
            manifest = stem.with_suffix(".sha256")
            manifest.write_text(manifest.read_text().replace(TIMED_HASH, "b" * 64))
            with self.assertRaisesRegex(ValueError, "executable"):
                crossover(folder, headroom=True)

    def test_exact_controls_and_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for i, arm in enumerate(ORDER):
                rows = trial(True)
                rows[-1]["workers"] = None
                for r in rows[2:-1]:
                    for field in ("start", "end"):
                        r[field]["t"] += 400 * i
                    if arm.startswith("timed"):
                        r["paced"].update(
                            enqueue_expired=0,
                            dispatch_expired=0,
                            dispatch_wait_ns=66000 * r["scheduled"],
                            exchange_ns=100000 * r["scheduled"],
                            exchange_over_span=0,
                            longest_exchange_ns=100000,
                        )
                stem = folder / (arm + "-inline")
                stem.with_suffix(".jsonl").write_bytes(encode(rows))
                name = arm[:-1] + "-probe"
                manifest = stem.with_suffix(".sha256")
                manifest.write_text(
                    f"{PINNED.get(name, 'a' * 64)}  {name}\n{PINNED['inline-kaien']}  inline-kaien\n"
                )
            data = crossover(folder)
            self.assertEqual(len(data["trials"]), 6)
            self.assertEqual(
                data["trials"]["timed1"]["windows"][-1]["starts"]["mean_exchange_us"],
                100,
            )
            original = manifest.read_text()
            manifest.write_text(original.replace(PINNED["earlier-probe"], "c" * 64))
            with self.assertRaisesRegex(ValueError, "executable"):
                crossover(folder)
            manifest.write_text(original)
            stem.with_suffix(".jsonl").write_bytes(
                (folder / "earlier1-inline.jsonl").read_bytes()
            )
            with self.assertRaisesRegex(ValueError, "order"):
                crossover(folder)


class Misses(unittest.TestCase):
    def setUp(self):
        self.row = trial(True)[2]
        r = self.row
        r.update(rate=48000, missed=3, errors=3, valid=r["scheduled"] - 3)
        self.p = r["paced"]
        self.p.update(
            queue_misses=1, late_misses=2, max_wake_us=2665, attempted=r["valid"]
        )

    def test_rounding_boundary(self):
        self.assertEqual(explain(self.row)["dispatch_expired"], 2)
        self.p["max_wake_us"] = 2666
        self.assertIsNone(explain(self.row)["dispatch_expired"])

    def test_timing(self):
        self.p.update(
            max_wake_us=4000,
            enqueue_expired=1,
            dispatch_expired=1,
            dispatch_wait_ns=self.p["late_1ms"] * 1000000,
            exchange_ns=5000000,
            exchange_over_span=1,
            longest_exchange_ns=4000000,
        )
        self.assertEqual(explain(self.row)["dispatch_expired"], 1)
        for key, value in (
            ("enqueue_expired", 2),
            ("max_wake_us", 731),
            ("exchange_over_span", 0),
            ("exchange_ns", 3999999),
        ):
            original = self.p[key]
            self.p[key] = value
            with self.assertRaises((ValueError, AssertionError)):
                explain(self.row)
            self.p[key] = original
        del self.p["exchange_ns"]
        with self.assertRaises((ValueError, AssertionError)):
            explain(self.row)

    def test_failed_attempt_is_separate(self):
        self.row["valid"] -= 1
        self.row["errors"] += 1
        self.p["transport_errors"] = 1
        self.assertEqual(explain(self.row)["failed_attempts"], 1)
