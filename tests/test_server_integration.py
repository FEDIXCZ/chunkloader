"""Check integration-runner cleanup using a small real subprocess, without Pumpkin."""
import io
from contextlib import nullcontext
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import server_integration


class StartupCleanupTests(unittest.TestCase):
    def check_cleanup(self, startup_error):
        children = []
        popen = subprocess.Popen

        def start_child(_command, **kwargs):
            code = "import sys\nprint('Server is now running', flush=True)\nfor line in sys.stdin:\n if line.strip() == 'stop': break\n"
            process = popen([sys.executable, "-u", "-c", code], **kwargs)
            children.append(process)
            return process

        temporary = tempfile.TemporaryDirectory()
        try:
            directory = temporary.name
            wait_context = mock.patch.object(server_integration.Server, "wait", side_effect=AssertionError("startup failed")) if startup_error else nullcontext()
            with wait_context:
                with mock.patch.object(server_integration.subprocess, "Popen", side_effect=start_child):
                    with self.assertRaisesRegex(AssertionError, "startup failed" if startup_error else "ChunkLoader did not load"):
                        server_integration.Server("unused", directory, io.StringIO())
                self.assertIsNotNone(children[0].poll(), "constructor failure must not leak its child process")
                self.assertEqual(children[0].returncode, 0)
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                    child.wait()
                child.stdin.close()
                child.stdout.close()
            temporary.cleanup()

    def test_missing_plugin_stops_child_before_constructor_raises(self):
        self.check_cleanup(False)

    def test_startup_failure_stops_child_before_constructor_raises(self):
        self.check_cleanup(True)


if __name__ == "__main__":
    unittest.main()
