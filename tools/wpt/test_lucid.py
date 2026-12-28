"""After running WPT, run from the Untitled Browser root with
PYTHONPATH=wpt wpt/_venv3/bin/python tools/wpt/test_lucid.py
"""

import importlib.util
import sys
from pathlib import Path
import unittest
from unittest.mock import Mock, call, patch

import tools.localpaths  # noqa: F401  Set up upstream wptrunner's imports.

# Load the source adapter, even if the WPT checkout contains an older copy.
spec = importlib.util.spec_from_file_location(
    "wptrunner.browsers.lucid", Path(__file__).with_name("lucid.py")
)
lucid = importlib.util.module_from_spec(spec)
spec.loader.exec_module(lucid)


class PortAnnouncementTests(unittest.TestCase):
    def setUp(self):
        self.browser = lucid.LucidBrowser(
            Mock(), webdriver_binary="webdriver", manager_number=0
        )
        self.cmd = self.browser.make_command()
        self.handler = self.browser.create_output_handler(self.cmd)
        self.browser._output_handler = self.handler

    def test_port_available_before_output_flush_and_reset_on_restart(self):
        self.assertEqual(self.cmd, ["webdriver", "--port", "0"])
        self.handler(b"webdriver listening on http://127.0.0.1:42123\r\n")
        self.assertEqual(self.browser.port, 42123)
        self.handler.after_process_start(123)
        self.handler.start()
        self.handler.logger.process_output.assert_called_once()
        self.browser._output_handler = self.browser.create_output_handler(self.cmd)
        self.browser._output_handler(b"webdriver listening on http://127.0.0.1:42124")
        self.assertEqual(self.browser.port, 42124)

    def test_invalid_output_does_not_signal_readiness(self):
        for address in [b"localhost:4444", b"127.0.0.1:0", b"127.0.0.1:65536", b"127.0.0.1:abc"]:
            self.handler(b"webdriver listening on http://" + address)
        self.assertFalse(self.handler.ready.is_set())
        self.browser.init_deadline = 0
        with self.assertRaises(TimeoutError):
            _ = self.browser.port

    def test_early_exit(self):
        self.browser.init_deadline = float("inf")
        with self.assertRaises(RuntimeError):
            _ = self.browser.port


class PytestShutdownTests(unittest.TestCase):
    def setUp(self):
        self.executor = lucid.LucidPytestExecutor(
            Mock(), Mock(pac=None, capabilities=None), Mock(), "webdriver", [], "linux",
            timeout_multiplier=0.25,
        )
        self.test = Mock(timeout=25, abs_path="test.py")

    def test_output_precedes_result(self):
        def pytest(path, timeout):
            print("report")
            print("warning", file=sys.stderr)
            return ("OK", None), [("example", "PASS", None, None)]

        queue = Mock()
        with patch.object(lucid.PytestExecutor, "do_pytest", side_effect=pytest) as run, \
             patch("sys.stdout", lucid.LoggingWrapper(queue)), \
             patch("sys.stderr", lucid.LoggingWrapper(queue)):
            result = self.executor.do_test(self.test)

        run.assert_called_once_with("test.py", 6.25 + self.executor.extra_timeout)
        queue.put.assert_not_called()
        self.assertEqual(self.executor.logger.info.call_args_list,
                         [call("STDOUT: report"), call("STDERR: warning")])
        self.assertEqual(result, (self.test.make_result.return_value,
                                  [self.test.make_subtest_result.return_value]))

    def test_expired_pytest_cannot_hold_worker_open(self):
        previous_tempdir = lucid.tempfile.tempdir
        self.executor.extra_timeout = 0
        self.test.timeout = 0
        with patch.object(lucid.threading, "Thread") as worker:
            result = self.executor.do_test(self.test)
        self.assertEqual(lucid.tempfile.tempdir, previous_tempdir)
        self.assertTrue(worker.call_args.kwargs["daemon"])
        worker.return_value.start.assert_called_once_with()
        self.test.make_result.assert_called_once_with("EXTERNAL-TIMEOUT", None)
        self.assertEqual(result, (self.test.make_result.return_value, []))


if __name__ == "__main__":
    unittest.main()
