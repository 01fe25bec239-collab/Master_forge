"""The two programs behind the tests are built and can be started."""

import os
import subprocess
import unittest


class Programs(unittest.TestCase):
    def test_they_end_when_the_input_ends(self):
        for name in ("MF_SDK_HELPER", "MF_PROPOSAL_HARNESS"):
            with self.subTest(name=name):
                done = subprocess.run(
                    [os.environ[name]], input=b"", capture_output=True, timeout=60, check=True
                )
                self.assertEqual(done.stdout, b"")


if __name__ == "__main__":
    unittest.main()
