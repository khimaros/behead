"""laptop as headunit, against a real device on a usb cable or over TCP. the
device runs the behead service; this plays the car through pyusb or a TCP
socket (BEHEAD_DEVICE_TCP=host:port). usb needs access to the usb device nodes:
see 70-behead.rules."""

import os
import pathlib
import socket
import statistics
import sys
import tempfile
import time
import unittest

for tier in ("e2e", "vm"):
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / tier))
import fakehu
import latency
import test_session as tcp

TCP_TARGET_ENV = "BEHEAD_DEVICE_TCP"
DEFAULT_TCP_PORT = 5277
FRAME_COUNT = 150
FRAME_RATE = 30
RATE_TOLERANCE = 3
# no gap between two frames reaching the car may exceed this many frame periods
MAX_GAP_PERIODS = 2
# nor may frames bunch up: this share of the gaps must be at least half a period
MIN_SPACED_SHARE = 0.95
STREAM_TIMEOUT = 30
MICROSECONDS = 1_000_000
# a regression guard; the figure is printed
LATENCY_LIMIT = 0.5
AUDIO_SETTLE = 2.0
AUDIO_LISTEN = 3.0
AUDIO_RATE_TOLERANCE = 0.1
MEDIA_BYTES_PER_SECOND = fakehu.MEDIA_RATE * fakehu.MEDIA_CHANNELS * fakehu.SAMPLE_BITS // 8


def parse_tcp_target():
    """host and port from BEHEAD_DEVICE_TCP (or DEVICE_HOST), or None for usb"""
    raw = (os.environ.get(TCP_TARGET_ENV) or os.environ.get("DEVICE_HOST") or "").strip()
    if not raw:
        return None
    if raw.startswith("["):
        host, _, rest = raw[1:].partition("]")
        port = int(rest[1:]) if rest.startswith(":") else DEFAULT_TCP_PORT
        return host, port
    if ":" in raw:
        host, port = raw.rsplit(":", 1)
        return host, int(port)
    return raw, DEFAULT_TCP_PORT


class DeviceTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.dir = pathlib.Path(cls.tmp.name)
        cls.car = tcp.make_v1_cert(cls.dir, "car")

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def connect(self, **options):
        target = parse_tcp_target()
        if target is not None:
            link = socket.create_connection(target, timeout=fakehu.TIMEOUT)
            link.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        else:
            import test_usb as usb_tier
            link = usb_tier.UsbLink(usb_tier.switch_to_accessory())
        self.addCleanup(link.close)
        headunit = fakehu.FakeHeadunit(link, *self.car, **options)
        headunit.handshake()
        return headunit

    def stream(self, **options):
        headunit = self.connect(**options)
        headunit.run_until(lambda: len(headunit.frames) >= FRAME_COUNT, timeout=STREAM_TIMEOUT)
        return headunit

    def test_streams_decodable_video_at_a_stable_rate(self):
        headunit = self.stream()
        timestamps = [timestamp for timestamp, _ in headunit.frames]
        rate = (len(timestamps) - 1) * MICROSECONDS / (timestamps[-1] - timestamps[0])
        self.assertAlmostEqual(rate, FRAME_RATE, delta=RATE_TOLERANCE)

        period = 1 / FRAME_RATE
        gaps = [later - earlier for earlier, later in zip(headunit.arrivals, headunit.arrivals[1:])]
        self.assertLess(max(gaps), MAX_GAP_PERIODS * period, "a frame arrived late")
        spaced = sum(gap >= period / 2 for gap in gaps) / len(gaps)
        self.assertGreaterEqual(spaced, MIN_SPACED_SHARE, "frames arrived in bursts")

        received = self.dir / "received.h264"
        received.write_bytes(headunit.config[0] + b"".join(data for _, data in headunit.frames))
        self.assertEqual(tcp.count_frames(received), len(headunit.frames))

    def test_serves_720p(self):
        headunit = self.stream(resolution=fakehu.RESOLUTION_1280X720)
        self.assertGreaterEqual(len(headunit.frames), FRAME_COUNT)

    def test_reconnects_after_a_bus_reset(self):
        self.stream().sock.close()
        self.stream()

    def test_touch_to_picture(self):
        """needs the image's default video command, the pipe demo"""
        trips = latency.measure(self.stream())
        self.assertNotIn(None, trips, "a tap never showed")
        print("\n" + latency.summary("device", trips), file=sys.stderr, flush=True)
        self.assertLess(statistics.median(trips), LATENCY_LIMIT)

    def test_streams_media_audio_at_real_time_rate(self):
        """when the device exposes media audio and plays sound, verify it streams
        at real-time PCM rate alongside steady video"""
        headunit = self.connect()
        headunit.run_until(lambda: len(headunit.frames) >= FRAME_RATE, timeout=STREAM_TIMEOUT)
        if not headunit.received(fakehu.MEDIA_AUDIO_CHANNEL, fakehu.SETUP_REQUEST):
            self.skipTest("device offers no media audio channel")
        deadline = time.monotonic() + AUDIO_SETTLE
        headunit.run_until(
            lambda: any(any(data) for _, data in headunit.audio) or time.monotonic() >= deadline,
            timeout=STREAM_TIMEOUT,
        )
        if not any(any(data) for _, data in headunit.audio):
            self.skipTest("no media audio playing")
        packets, pictures = len(headunit.audio), len(headunit.frames)
        latency.pause(headunit, AUDIO_LISTEN)
        pcm = b"".join(data for _, data in headunit.audio[packets:])
        audio_seconds = len(pcm) / MEDIA_BYTES_PER_SECOND
        video_rate = (len(headunit.frames) - pictures) / AUDIO_LISTEN
        self.assertAlmostEqual(audio_seconds, AUDIO_LISTEN, delta=AUDIO_LISTEN * AUDIO_RATE_TOLERANCE)
        self.assertAlmostEqual(video_rate, FRAME_RATE, delta=RATE_TOLERANCE)


if __name__ == "__main__":
    unittest.main()
