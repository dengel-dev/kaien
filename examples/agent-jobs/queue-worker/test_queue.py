import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("queue.py")


class QueueTest(unittest.TestCase):
    def test_crash_replay_and_accounting(self):
        with tempfile.TemporaryDirectory() as root:
            env = dict(os.environ, QUEUE_ROOT=root)
            def run(*args, check=True):
                return subprocess.run([sys.executable, str(SCRIPT), *args], env=env,
                                      capture_output=True, text=True, check=check)
            items = [{"id": f"item-{n}", "payload": {"number": n}} for n in range(3)]
            run("enqueue", json.dumps(items))
            self.assertEqual(run("consume", "--crash-once", check=False).returncode, 7)
            first = json.loads(run("audit").stdout)
            self.assertTrue(first["crashed"])
            self.assertEqual(len(first["results"]), 1)
            proc = subprocess.Popen([sys.executable, str(SCRIPT), "consume", "--crash-once"],
                                    env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                import time
                end = time.monotonic() + 5
                while time.monotonic() < end:
                    result = json.loads(run("audit").stdout)
                    if len(result["results"]) == 3:
                        break
                    time.sleep(0.1)
                else:
                    self.fail("Consumer did not recover")
            finally:
                proc.terminate()
                proc.wait(timeout=5)
            run("enqueue", json.dumps(items))
            final = json.loads(run("audit").stdout)
            self.assertTrue(final["valid"])
            self.assertEqual(final["items"], sorted(final["results"]))
            changed = [{"id": "item-0", "payload": "different"}]
            self.assertNotEqual(run("enqueue", json.dumps(changed), check=False).returncode, 0)


if __name__ == "__main__":
    unittest.main()
