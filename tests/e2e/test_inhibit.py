"""end-to-end: logind sleep block inhibitor held while a headunit session is active"""

import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

import fakehu
import test_session as tcp

POLL = 0.05
WAIT_TIMEOUT = 5.0

FAKE_INHIBIT = """#!{python}
import os, pathlib, subprocess, sys
state = pathlib.Path(os.environ["BEHEAD_TEST_INHIBIT_DIR"])
with (state / "args.log").open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
held = state / "held"
held.write_text(str(os.getpid()))
command = [arg for arg in sys.argv[1:] if not arg.startswith("-")]
try:
    code = subprocess.call(command) if command else 0
finally:
    held.unlink(missing_ok=True)
    with (state / "events.log").open("a") as log:
        log.write("released\\n")
sys.exit(code)
"""


def wait_until(predicate, message, timeout=WAIT_TIMEOUT):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(POLL)
    raise AssertionError(message)


def logind_behead_inhibitors():
    out = subprocess.run(["systemd-inhibit", "--list", "--no-legend"], check=True, capture_output=True, text=True).stdout
    return [line for line in out.splitlines() if line.split()[:1] == ["behead"]]


def has_real_logind():
    if not shutil.which("systemd-inhibit"):
        return False
    return subprocess.run(["systemd-inhibit", "--list"], capture_output=True).returncode == 0


class InhibitTest(tcp.ServerTest):
    def setUp(self):
        self.state = pathlib.Path(tempfile.mkdtemp(dir=self.dir))
        self.addCleanup(shutil.rmtree, self.state, True)
        self.bin_dir = self.state / "bin"
        self.bin_dir.mkdir()
        self.server = None

    def start_with_env(self, env, video_cmd=None, options=()):
        env = {**os.environ, **env}
        self.server = subprocess.Popen(
            [tcp.SERVER, *self.TRANSPORT_ARGS, "--cert", self.phone[0], "--key", self.phone[1],
             "--video-cmd", video_cmd or f"cat {self.sample}", *options],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        self.addCleanup(self.stop_server)
        self.startup_log, self.ready = b"", None
        while not self.ready:
            line = self.server.stderr.readline()
            self.assertTrue(line, f"server did not start: {self.startup_log.decode()}")
            self.startup_log += line
            self.ready = tcp.re.search(self.READY, line.decode())

    def install_stub(self, content):
        stub = self.bin_dir / "systemd-inhibit"
        stub.write_text(content)
        stub.chmod(0o755)

    def test_holds_sleep_block_inhibitor_for_authenticated_session(self):
        self.install_stub(FAKE_INHIBIT.format(python=sys.executable))
        self.start_with_env({
            "PATH": f"{self.bin_dir}:{os.environ['PATH']}",
            "BEHEAD_TEST_INHIBIT_DIR": str(self.state),
        })
        held = self.state / "held"
        args_log = self.state / "args.log"
        events_log = self.state / "events.log"
        self.assertFalse(held.exists(), "inhibitor acquired before any headunit connected")

        # rejected auth must not hold a sleep inhibitor
        rejected = self.connect(auth_status=fakehu.AUTH_FAILURE)
        self.expect_closed(rejected)
        self.assertFalse(args_log.exists(), "inhibitor acquired for rejected headunit")

        # authenticated session acquires and holds inhibitor until disconnect
        headunit = self.connect()
        headunit.run_until(lambda: len(headunit.frames) >= 1)
        wait_until(held.exists, "sleep inhibitor was not acquired during session")
        invocations = args_log.read_text().splitlines()
        self.assertEqual(len(invocations), 1)
        self.assertIn("--what=sleep", invocations[0])
        self.assertIn("--mode=block", invocations[0])
        self.assertIn("--who=behead", invocations[0])
        self.assertIn("--why=", invocations[0])

        headunit.sock.close()
        wait_until(lambda: events_log.exists() and len(events_log.read_text().splitlines()) == 1,
                   "sleep inhibitor was not released after disconnect")
        self.assertFalse(held.exists(), "inhibitor marker left behind after disconnect")

        # second session acquires and releases cleanly too
        again = self.connect()
        again.run_until(lambda: len(again.frames) >= 1)
        wait_until(held.exists, "sleep inhibitor was not acquired on reconnect")
        again.sock.close()
        wait_until(lambda: len(events_log.read_text().splitlines()) == 2,
                   "second sleep inhibitor was not released after disconnect")

    def test_session_works_without_systemd_inhibit_on_path(self):
        for tool in ("sh", "cat"):
            target = shutil.which(tool)
            self.assertIsNotNone(target)
            (self.bin_dir / tool).symlink_to(target)
        self.start_with_env({"PATH": str(self.bin_dir)})
        headunit = self.connect()
        headunit.run_until(lambda: len(headunit.frames) == tcp.FRAME_COUNT)

    def test_session_works_when_systemd_inhibit_fails(self):
        self.install_stub("#!/bin/sh\nexit 1\n")
        self.start_with_env({"PATH": f"{self.bin_dir}:{os.environ['PATH']}"})
        headunit = self.connect()
        headunit.run_until(lambda: len(headunit.frames) == tcp.FRAME_COUNT)

    @unittest.skipUnless(has_real_logind(), "systemd-logind is not available")
    def test_real_logind_inhibitor(self):
        self.start_with_env({})
        headunit = self.connect()
        headunit.run_until(lambda: len(headunit.frames) >= 1)
        wait_until(lambda: any("sleep" in line and "block" in line for line in logind_behead_inhibitors()),
                   "behead sleep block inhibitor did not appear in systemd-inhibit --list")
        headunit.sock.close()
        wait_until(lambda: not logind_behead_inhibitors(),
                   "behead sleep block inhibitor lingered after disconnect")


if __name__ == "__main__":
    unittest.main()
