import unittest
from density import percentile
from regression import verify
from test_four_report import simulate


class Regression(unittest.TestCase):
    def test_matched_phases(self):
        for target in ['kaien', 'coolify', 'dokploy']:
            rows = simulate(target)
            first = next(i for i, row in enumerate(rows) if row['kind'] == 'traffic')
            rows = rows[:26] + rows[first:]
            self.assertEqual(verify(rows, target)['equal']['windows'], 10)
            for missing in (4, 17, -2):
                bad = rows.copy()
                bad.pop(missing)
                with self.assertRaises((ValueError, AssertionError)):
                    verify(bad, target)

    def test_latency(self):
        self.assertIsNone(percentile([], 95))
        self.assertEqual(percentile(list(reversed(range(1, 101))), 95), 95)


class Density(unittest.TestCase):
    def sample(self):
        import copy
        row = simulate("kaien")[2]
        start = row["start"]
        end = dict(start, t=start["t"] + 10)
        before = dict(platform="kaien", kind="always_on", running=3, start=start, end=end)
        after = dict(before, kind="asleep", running=1, start=end, end=dict(end, t=end["t"] + 10))
        loads = [copy.deepcopy(row) for _ in range(4)]
        for i, sample in enumerate(loads):
            sample.update(kind="neighbour" if i else "warmup", trial=max(i - 1, 0))
            sample["start"]["t"] += 30 + 6 * i
            sample["end"]["t"] = sample["start"]["t"] + 6
        burst = dict(platform="kaien", kind="wake", attempts=2, errors=0,
                     rows=[dict(app=i, result="valid", milliseconds=i) for i in [1, 2]],
                     percentiles_ms=[1, 2, 2])
        return [before, after, *loads, burst, dict(platform="kaien", kind="complete", clean=True)]

    def test_idle_wake(self):
        from regression import density_report
        rows = self.sample()
        self.assertEqual(density_report(rows)["neighbour"]["windows"], 3)
        rows.insert(3, rows.pop(-2))
        self.assertEqual(density_report(rows)["wake_ms"], [1, 2, 2])
        rows[3]["rows"][1]["app"] = 1
        with self.assertRaises(ValueError):
            density_report(rows)

    def test_invalid(self):
        from regression import density_report
        for index, change in [(1, dict(running=3)), (0, dict(running=2)), (4, dict(trial=0)),
                              (-2, dict(errors=1)), (-2, dict(percentiles_ms=[1, 1, 1])),
                              (-1, dict(clean=False))]:
            rows = self.sample()
            rows[index].update(change)
            with self.assertRaises(ValueError):
                density_report(rows)
