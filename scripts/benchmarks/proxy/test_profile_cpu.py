import unittest
import xml.etree.ElementTree as ET

from flame import read_folded, render
from profile_cpu import stacks


class ProfileTests(unittest.TestCase):
    def test_stack_order_symbols_privacy_and_duplicates(self):
        sample = ["proxy 123 cpu-clock:", "  fff000 sys_send+0x9 ([kernel.kallsyms])",
                  "  abc12 proxy::send::h1234567890abcdef (/tmp/fixture/proxy_bench)", ""]
        paths = stacks(sample + sample[:-1])
        self.assertEqual(paths, {("proxy::send", "kernel sys_send"): 2})

    def test_render_escapes_symbols_and_preserves_totals(self):
        paths = read_folded(["start;A<&> 7", "start;A<&> 1", "start;B 2"])
        root = ET.fromstring(render(paths, "A < B"))
        labels = [e.text for e in root.findall(".//{*}title")]
        self.assertIn("start (10 samples, 100.00%)", labels)
        self.assertIn("A<&> (8 samples, 80.00%)", labels)
        for invalid in [[], ["a -3"], ["a 0"]]:
            with self.assertRaises(ValueError):
                read_folded(invalid)


if __name__ == "__main__":
    unittest.main()
