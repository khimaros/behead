"""end-to-end: tier 2 device tests running against a server over TCP"""

import os
import subprocess
import sys
import unittest

import test_session as tcp

DEVICE_DIR = tcp.ROOT / "tests/device"


class DeviceTcpTest(tcp.ServerTest):
    def run_device_test(self, *args):
        env = {**os.environ, "BEHEAD_DEVICE_TCP": f"127.0.0.1:{self.ready.group(1)}"}
        return subprocess.run(
            [sys.executable, "-m", "unittest", "-v", *args],
            cwd=DEVICE_DIR,
            env=env,
            capture_output=True,
            text=True,
        )

    def test_device_suite_runs_over_tcp_with_audio(self):
        self.stop_server()
        self.start_server(tcp.DEMO_CMD, options=["--audio-cmd", tcp.REALTIME_TONE_CMD])
        result = self.run_device_test("test_device")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertRegex(result.stderr, r"(?m)^Ran 5 tests in ")
        self.assertRegex(result.stderr, r"(?m)^OK$")
        self.assertNotIn("skipped", result.stderr)
        for name in (
            "test_streams_decodable_video_at_a_stable_rate",
            "test_serves_720p",
            "test_reconnects_after_a_bus_reset",
            "test_touch_to_picture",
            "test_streams_media_audio_at_real_time_rate",
        ):
            self.assertIn(f"{name} (test_device.DeviceTest.{name})", result.stderr)
        self.assertIn("touch to picture over", result.stderr)

    def test_audio_check_skips_when_device_offers_no_audio(self):
        self.stop_server()
        self.start_server(tcp.DEMO_CMD)
        result = self.run_device_test("test_device.DeviceTest.test_streams_media_audio_at_real_time_rate")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertIn("skipped", result.stderr)

    def test_make_test_device_passes_tcp_target(self):
        planned = subprocess.run(
            ["make", "-n", "-C", tcp.ROOT, "test-device", "DEVICE_TCP=192.168.1.50:5277"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        self.assertIn("BEHEAD_DEVICE_TCP=192.168.1.50:5277", planned)

    def test_make_headunit_passes_tcp_target_and_headunit_parses_ipv6(self):
        planned = subprocess.run(
            ["make", "-n", "-C", tcp.ROOT, "headunit", "OPEN=", "DEVICE_TCP=192.168.1.50:5277"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        self.assertIn("BEHEAD_DEVICE_TCP=192.168.1.50:5277", planned)
        self.assertNotIn("pyusb", planned)

        check = subprocess.run(
            [
                sys.executable,
                "-c",
                "import os, headunit; os.environ['BEHEAD_DEVICE_TCP'] = '[::1]:5277'; "
                "assert headunit.parse_tcp_target() == ('::1', 5277)",
            ],
            cwd=DEVICE_DIR,
            capture_output=True,
            text=True,
        )
        self.assertEqual(check.returncode, 0, check.stderr + check.stdout)


if __name__ == "__main__":
    unittest.main()
