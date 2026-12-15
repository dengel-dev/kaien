import unittest

if __package__:
    from .layout import order, touched
else:
    from layout import order, touched


class LayoutTests(unittest.TestCase):
    def test_only_executed_functions_in_link_order(self):
        profile = """Counters:
  local.cgu;helper:
    Hash: 0x10
    Counters: 1
    Block counts: [1]
  unused:
    Hash: 0x10
    Counters: 2
    Block counts: [0, 0]
  service:
    Block counts: [0, 1200]
  data:
    Block counts: [2]
"""
        active = touched(profile.splitlines())
        self.assertEqual(active, {"helper", "service", "data"})
        nm = ["0 T service", "1 d data", "2 t helper.llvm.42", "3 t unused",
              "4 T service", "U unknown", "5 t helper.llvm.43"]
        self.assertEqual(list(order(nm, active)), ["service", "helper.llvm.42", "helper.llvm.43"])
