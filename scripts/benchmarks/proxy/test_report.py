import copy
from pathlib import Path
import unittest

from report import analyze, read_run
from runner import validate_hosts
from study import audit_window, profile


class Evidence(unittest.TestCase):
    def setUp(self):
        self.meta, self.summary, self.rows = read_run(Path(__file__).parent / "rehearsal")

    def test_real_rehearsal_never_compares(self):
        result = analyze(self.meta, self.summary, self.rows)
        self.assertNotIn("medians_by_rate", result)
        self.assertEqual(result["valid"], 7136)
        self.assertEqual(result["rejected"], [["pingora-auto", 0, 500]])
        for row in self.rows:
            if row["name"] == "pingora":
                self.assertEqual(row["new_sockets"], 0)
                a, b = [row[side]["pingora"] for side in ("before", "after")]
                self.assertEqual(b["upstream_reused"] - a["upstream_reused"], row["load"]["valid"])

    def test_unknown_virtual_shared_or_mismatched_machines(self):
        a = dict(self.meta["server"], virtualization="none")
        for b in [a, dict(a, machine="other", virtualization="kvm"),
                  dict(a, machine="other", virtualization=""),
                  dict(a, machine="other", hashes={})]:
            with self.assertRaises(ValueError):
                validate_hosts(a, b, False)

    def test_incomplete_or_duplicate_records(self):
        for rows in [self.rows[:-1], self.rows + self.rows[:1]]:
            with self.assertRaises(ValueError):
                analyze(self.meta, self.summary, rows)

    def test_warm_hits_require_independent_origin_silence(self):
        row = copy.deepcopy(self.rows[0])
        row["name"] = "pingora-cache"
        count = row["load"]["scheduled"]
        row["after"]["pingora"]["cache_hits"] = count
        self.assertIn("cache", audit_window(row, 2))
        row["after"]["origin"]["requests"] = row["before"]["origin"]["requests"]
        self.assertEqual(audit_window(row, 2), [])
        row["after"]["pingora"]["cache_hits"] -= 1
        self.assertIn("cache", audit_window(row, 2))

    def test_profile_separation(self):
        self.meta["profile"] = "stress"
        with self.assertRaises(ValueError):
            analyze(self.meta, self.summary, self.rows)
        with self.assertRaises(ValueError):
            profile("baseline", self.meta, self.summary, self.rows)

    def test_synthetic_complete_run_and_hidden_failures(self):
        m, s = self.meta, self.summary
        m.update(rehearsal=False, seconds=30, rounds=10, rates=[1000, 5000])
        m["build"] = dict(profile="release", sha256=m["binaries"]["proxy_bench"])
        s.update(rehearsal=False, windows=120, rejected=0)
        m["server"].update(virtualization="none")
        m["client"].update(machine="different", virtualization="none")
        rows = []
        for i in range(10):
            for source in self.rows:
                row = copy.deepcopy(source)
                rate = row["load"]["rate"] * 10
                row.update(trial=i, issues=[], host_busy=0.1)
                row["load"].update(rate=rate, valid=rate*30, scheduled=rate*30, missed=0,
                                   errors=0, client_cores=0.3, seconds=30)
                row["after"]["origin"]["requests"] = row["before"]["origin"]["requests"] + rate*30
                rows.append(row)
        self.assertIn("medians_by_rate", analyze(m, s, rows))
        rows[0]["load"]["missed"] = 1
        self.assertNotIn("medians_by_rate", analyze(m, s, rows))
        m["build"]["profile"] = "debug"
        with self.assertRaises(ValueError):
            analyze(m, s, rows)


if __name__ == "__main__":
    unittest.main()
