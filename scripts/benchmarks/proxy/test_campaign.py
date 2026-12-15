"""Campaign checks. The generated examples are synthetic, never performance results."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from campaign import (SUITES, cases, check_window, command_for, configure, modes,
                      physical_first, report, summarize, validate_options)

TOPOLOGY = [[cpu, 0, cpu // 2] for cpu in range(16)]
BUDGET = [0, 2, 4, 6]
ORIGIN = [8, 10, 12, 14]


def simulated():
    meta = dict(topology=TOPOLOGY, suites=SUITES, variants=["proxy_lto"], rounds=1,
                seconds=15, clock_ticks=100)
    rows = []
    for suite in SUITES:
        for name, binary, n, policy, cached in cases(suite, meta["variants"]):
            pin = physical_first(TOPOLOGY)[0][:n]
            for mode in modes(suite):
                rate = {"png": 1500, "scheduled": 5000, "closed": None}[mode]
                count = (rate or 70000) * 15
                load = dict(client_cores=.5, errors=0, valid=count, seconds=15, p95_us=900, p99_us=1100)
                if rate:
                    load.update(rate=rate, scheduled=count, missed=0)
                else:
                    load["slots"] = 64

                def snapshot(end):
                    return dict(
                        host=[50 * end, 0, 0, 50 * end], origin={"requests": 500 + end * count * (not cached)},
                        proxy=dict(ticks=end * 300, user_ticks=end * 200, system_ticks=end * 100,
                                   pss_kib=8192, members=["1"]),
                        origin_cpu=dict(ticks=end * 100, user_ticks=end * 60, system_ticks=end * 40, members=["2"]),
                        pingora=dict(available=True, workers=n, keepalive_pool=128, proxy_errors=0,
                                     responses_5xx=0, cache_hits=end * count * cached))

                cpus = list(range(16)) if policy == "normal" else sorted(pin)
                pinned = [[x] for x in pin] if policy == "pinned" else []
                rows.append(dict(suite=suite, name=name, binary=binary, mode=mode, trial=0, workers=n,
                                 cached=cached, pins=pinned, end_pins=pinned, cpu_mask=cpus, end_mask=cpus,
                                 origin_mask=ORIGIN if policy == "budget" else list(range(16)), before=snapshot(0),
                                 after=snapshot(1), warmup=dict(valid=100, errors=0), load=load,
                                 issues=[], host_busy=.5, proxy_cpu_s=3, origin_cpu_s=1))
    return meta, rows


class Campaign(unittest.TestCase):
    def test_smt_order_and_physical_budget(self):
        ordered, count = physical_first(TOPOLOGY)
        self.assertEqual(ordered[:8], BUDGET + ORIGIN)
        self.assertEqual(count, 8)
        self.assertEqual(ordered[8:], list(range(1, 16, 2)))
        self.assertEqual(physical_first([[x, x // 4, x % 4] for x in range(8)])[1], 8)
        with self.assertRaises(ValueError):
            physical_first(TOPOLOGY[:8])

    def test_variants(self):
        self.assertEqual([x[1] for x in cases("builds", ["proxy_jemalloc", "proxy_thin"])],
                         ["proxy_base", "proxy_bench", "proxy_jemalloc", "proxy_thin"])
        for bad in (["proxy_base"], ["proxy_bench"], ["./proxy_test"], ["proxy_a", "proxy_a"]):
            with self.assertRaises(ValueError):
                validate_options(["builds"], bad)
        with self.assertRaises(ValueError):
            validate_options(["image"], ["proxy_lto"])

    def test_fresh_comparisons_start_separate_processes(self):
        validate_options(["fresh", "scale", "efficiency"], [])
        self.assertEqual(modes("fresh"), ["scheduled"])
        self.assertEqual(modes("efficiency"), ["closed"])
        self.assertEqual(cases("fresh", []), cases("efficiency", []))
        self.assertEqual(len(cases("scale", [])), 8)
        self.assertEqual({x[2] for x in cases("scale", [])}, {4, 6, 8, 12})
        self.assertTrue(all(x[3] == "normal" for x in cases("scale", [])))

    def test_configuration(self):
        with TemporaryDirectory() as temp:
            path = Path(temp)
            commands = configure("10.10.0.2", path)
            for name in ("nginx", "proxy_bench"):
                command, env = command_for("10.10.0.2", path, commands, name, 4, True, BUDGET, "/dev/shm/t")
                self.assertEqual(command[:3], ["taskset", "-c", "0,2,4,6"])
                if name == "nginx":
                    config = Path(command[-1]).read_text()
                    self.assertIn("proxy_cache_path /dev/shm/t", config)
                    self.assertIn("location = /logo.png", config)
                    self.assertNotIn("proxy_cache", (path / "nginx.conf").read_text())
                else:
                    self.assertEqual(env["KAIEN_PROXY_CACHE_ASSETS"], "app.test/logo.png")
            self.assertEqual([case[1] for case in cases("image", []) if case[-1]], ["proxy_bench", "nginx"])

    def test_full_matrix_and_tamper(self):
        meta, rows = simulated()
        result = summarize(meta, rows)
        self.assertEqual(result["windows"], 32)
        self.assertEqual(result["rejected"], 0)
        self.assertEqual(result["groups"]["matched/proxy_bench/closed"]["median"]["rps"], 70000)
        measured = result["groups"]["matched/proxy_bench/scheduled"]["median"]
        self.assertAlmostEqual(measured["user_us"] + measured["system_us"], measured["cpu_us"])
        with self.assertRaises(ValueError):
            summarize(meta, rows[:-1])
        with self.assertRaises(ValueError):
            summarize(meta, rows + rows[:1])
        rows[-1]["after"]["proxy"]["ticks"] += 1
        with self.assertRaises(ValueError):
            summarize(meta, rows)

    def test_rejected_windows_do_not_contribute_medians(self):
        meta, rows = simulated()
        row = rows[-1]
        row["load"].update(errors=3, missed=2, valid=row["load"]["valid"] - 3)
        row["after"]["origin"]["requests"] += 1
        row["end_mask"] = []
        with self.assertRaises(ValueError):
            summarize(meta, rows)
        row["issues"] = check_window(row, 15, BUDGET)
        self.assertIn("missed starts", row["issues"])
        self.assertIn("origin count mismatch", row["issues"])
        self.assertIn("unexpected process affinity", row["issues"])
        result = summarize(meta, rows)
        group = result["groups"]["image/nginx-cache/png"]
        self.assertEqual(group["response_failures"], 1)
        self.assertNotIn("median", group)

    def test_replay_validates_isolation_and_published_summary(self):
        meta, rows = simulated()
        host = dict(affinity=list(range(16)), virtualization="none", hashes={"body": "same"})
        meta.update(client=dict(host, machine="a"), server=dict(host, machine="b"),
                    build=dict(profile="release", sha256="hash"), binaries=dict(proxy_bench="hash"),
                    rates=dict(closed=None, scheduled=5000, png=1500), warmup=3)
        with TemporaryDirectory() as temp, redirect_stdout(io.StringIO()):
            out = Path(temp)
            (out / "manifest.json").write_text(json.dumps(meta))
            (out / "windows.jsonl").write_text("\n".join(map(json.dumps, rows)))
            report(out, save=True)
            report(out)
            (out / "summary.json").write_text("{}")
            with self.assertRaisesRegex(ValueError, "summary mismatch"):
                report(out)
            meta["client"]["machine"] = "b"
            (out / "manifest.json").write_text(json.dumps(meta))
            with self.assertRaisesRegex(ValueError, "separate bare-metal"):
                report(out)

    def test_checks_against_dedicated_pingora_observations(self):
        data = Path(__file__).parent / "ovh-2026-12-13"
        for profile, mode, seconds, cached in (("closed", "closed", 15, False), ("image", "png", 10, True)):
            path = data / profile / "windows.jsonl"
            sample = next(x for x in map(json.loads, path.read_text().splitlines())
                          if x["name"] == ("pingora-cache" if cached else "pingora")
                          and x["load"].get("rate", 1500) == 1500)
            sample.update(mode=mode, cached=cached, binary="proxy_bench", workers=4, pins=[])
            self.assertFalse(check_window(sample, seconds, []))
            if cached:
                sample["after"]["pingora"]["cache_hits"] -= 1
                self.assertIn("incomplete cache hits", check_window(sample, seconds, []))
            else:
                sample["load"]["slots"] = 1
                self.assertIn("wrong concurrency", check_window(sample, seconds, []))


if __name__ == "__main__":
    unittest.main()
