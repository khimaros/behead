#!/usr/bin/env python3
"""end-to-end tests for the Flipper Zero port: retro H.264 splash, no_std TLS 1.2
(ECDSA P-256 and RSA-2048), AAP session, and live car telemetry capture."""

import json
import pathlib
import re
import socket
import struct
import subprocess
import tempfile
import time
import unittest

import fakehu
from test_session import ROOT, SPS, PPS

ANNEXB_START = b"\x00\x00\x01"

SPLASH_TOOL = ROOT / "tools/make-flipper-splash.py"
FLIPPER_DIR = ROOT / "flipper"
FLIPPER_CORE = FLIPPER_DIR / "core"
FLIPPER_SIM = FLIPPER_CORE / "target/release/flipper-sim"
SPLASH_WIDTH, SPLASH_HEIGHT = 800, 480
MAX_SPLASH_BYTES = 24 * 1024
# Flipper Zero idle free heap is ~160+ KB; keep splash-only .fap SRAM under 52 KB for generous headroom
MAX_FAP_SRAM_BYTES = 52 * 1024
SHF_ALLOC = 0x2
IDR = 5


def make_ecdsa_cert(directory: pathlib.Path, name: str):
    cert, key = directory / f"{name}.crt", directory / f"{name}.key"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/O=behead-flipper",
            "-keyout",
            str(key),
            "-out",
            str(cert),
        ],
        check=True,
        stderr=subprocess.DEVNULL,
    )
    return cert, key


def make_rsa_cert(directory: pathlib.Path, name: str):
    cert, key = directory / f"{name}.crt", directory / f"{name}.key"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/O=behead-flipper-rsa",
            "-keyout",
            str(key),
            "-out",
            str(cert),
        ],
        check=True,
        stderr=subprocess.DEVNULL,
    )
    return cert, key


def decode_h264_rgb(h264_bytes: bytes, tmp: pathlib.Path) -> bytes:
    path = tmp / "frame.h264"
    path.write_bytes(h264_bytes)
    proc = subprocess.run(
        [
            "ffmpeg",
            "-loglevel",
            "error",
            "-i",
            str(path),
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ],
        check=True,
        capture_output=True,
    )
    return proc.stdout


def count_flipper_palette(rgb: bytes):
    orange = 0
    dark = 0
    for i in range(0, len(rgb), 3):
        r, g, b = rgb[i], rgb[i + 1], rgb[i + 2]
        if r > 210 and 95 <= g <= 165 and b < 40:
            orange += 1
        elif r < 25 and g < 25 and b < 25:
            dark += 1
    return orange, dark


def count_oled_launcher_palette(rgb: bytes):
    blue = 0
    dark = 0
    for i in range(0, len(rgb), 3):
        r, g, b = rgb[i], rgb[i + 1], rgb[i + 2]
        if b > 180 and b - r > 100:
            blue += 1
        elif r < 30 and g < 30 and b < 35:
            dark += 1
    return blue, dark


def pick_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class FlipperTest(unittest.TestCase):
    def test_retro_splash_generator_produces_valid_800x480_h264(self):
        self.assertTrue(SPLASH_TOOL.is_file(), f"missing {SPLASH_TOOL}")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = pathlib.Path(tmp)
            res = subprocess.run(
                ["python3", str(SPLASH_TOOL), "--out-dir", str(out_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            splash = out_dir / "splash.h264"
            self.assertTrue(splash.is_file(), "missing splash.h264")
            raw = splash.read_bytes()
            self.assertLessEqual(len(raw), MAX_SPLASH_BYTES, f"splash.h264 too large: {len(raw)}")
            nals = [n[0] & 0x1F for n in raw.split(ANNEXB_START)[1:] if n]
            self.assertIn(SPS, nals)
            self.assertIn(PPS, nals)
            self.assertIn(IDR, nals)

            rgb = decode_h264_rgb(raw, out_dir)
            self.assertEqual(len(rgb), SPLASH_WIDTH * SPLASH_HEIGHT * 3)
            orange, dark = count_flipper_palette(rgb)
            self.assertGreater(orange, 40_000, f"expected Flipper orange pixels, got {orange}")
            self.assertGreater(dark, 40_000, f"expected dark retro background pixels, got {dark}")

    def _run_sim_session(self, cert: pathlib.Path, key: pathlib.Path, splash: pathlib.Path, tmp: pathlib.Path):
        self.assertTrue(FLIPPER_SIM.is_file(), f"missing {FLIPPER_SIM}")
        port = pick_port()
        state_file = tmp / "telemetry.json"
        proc = subprocess.Popen(
            [
                str(FLIPPER_SIM),
                "--listen",
                f"127.0.0.1:{port}",
                "--cert",
                str(cert),
                "--key",
                str(key),
                "--splash",
                str(splash),
                "--state-out",
                str(state_file),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )

        def stop_proc():
            proc.terminate()
            try:
                proc.wait(timeout=5)
            finally:
                if proc.stderr:
                    proc.stderr.close()

        self.addCleanup(stop_proc)

        hu_cert, hu_key = make_rsa_cert(tmp, "headunit")
        deadline = time.monotonic() + fakehu.TIMEOUT
        sock = None
        while time.monotonic() < deadline:
            try:
                sock = socket.create_connection(("127.0.0.1", port), timeout=fakehu.TIMEOUT)
                break
            except OSError:
                self.assertIsNone(proc.poll(), f"flipper-sim exited early: {proc.stderr.read()}")
                time.sleep(0.05)
        self.assertIsNotNone(sock, "could not connect to flipper-sim")
        self.addCleanup(sock.close)

        headunit = fakehu.FakeHeadunit(sock, hu_cert, hu_key, trusted_phone=cert)
        headunit.handshake()
        headunit.run_until(lambda: headunit.config and headunit.frames)
        return headunit, state_file

    def test_flipper_core_ecdsa_session_streams_splash_and_collects_telemetry(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        tmp = pathlib.Path(td.name)
        subprocess.run(["python3", str(SPLASH_TOOL), "--out-dir", str(tmp)], check=True)
        cert, key = make_ecdsa_cert(tmp, "ecdsa")
        headunit, state_file = self._run_sim_session(cert, key, tmp / "splash.h264", tmp)

        rgb = decode_h264_rgb(headunit.config[0] + headunit.frames[0][1], tmp)
        self.assertEqual(len(rgb), SPLASH_WIDTH * SPLASH_HEIGHT * 3)
        orange, dark = count_flipper_palette(rgb)
        self.assertGreater(orange, 40_000, f"default SPLASH should show Flipper orange pixels, got {orange}")
        self.assertGreater(dark, 40_000, f"default SPLASH should show dark pixels, got {dark}")

        headunit.run_until(lambda: len(headunit.sensors_started) >= 4)
        frames_before = len(headunit.frames)
        # Location field 1 is timestamp; fields 2..7 are lat, lon, accuracy, altitude, speed, bearing
        headunit.sense(fakehu.SENSOR_LOCATION, None, 377749000, -1224194000, 5000, 1500, 12500, 90000000)
        headunit.sense(fakehu.SENSOR_SPEED, 20000)
        headunit.sense(fakehu.SENSOR_GEAR, 100)
        headunit.sense(fakehu.SENSOR_NIGHT, 1)
        headunit.sense(fakehu.SENSOR_PARKING_BRAKE, 0)
        headunit.touch(fakehu.TOUCH_DOWN, [(0, 400, 240)])
        headunit.touch(fakehu.TOUCH_UP, [(0, 400, 240)])
        headunit.button(fakehu.HOME, True)
        headunit.button(fakehu.HOME, False)

        deadline = time.monotonic() + fakehu.TIMEOUT
        snap = None
        while time.monotonic() < deadline:
            if state_file.is_file():
                try:
                    data = json.loads(state_file.read_text(encoding="utf-8"))
                    if data.get("touches", 0) >= 1 and data.get("last_button") == fakehu.HOME and data.get("has_location"):
                        snap = data
                        break
                except json.JSONDecodeError:
                    pass
            time.sleep(0.02)
        self.assertIsNotNone(snap, "telemetry snapshot did not capture sensors and inputs")
        self.assertTrue(snap["authenticated"])
        self.assertEqual(snap["video_width"], 800)
        self.assertEqual(snap["video_height"], 480)
        self.assertEqual(snap["speed_m_s_e3"], 20000)
        self.assertEqual(snap["gear"], 100)
        self.assertTrue(snap["night_mode"])
        self.assertFalse(snap["parking_brake"])
        self.assertEqual(snap["lat_e7"], 377749000)
        self.assertEqual(snap["lon_e7"], -1224194000)
        self.assertEqual(snap["last_touch_x"], 400)
        self.assertEqual(snap["last_touch_y"], 240)
        self.assertEqual(
            len(headunit.frames),
            frames_before,
            "telemetry in static SPLASH mode must not re-stream splash.h264 on every sensor packet",
        )

    def test_flipper_core_rsa_session_authenticates(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        tmp = pathlib.Path(td.name)
        subprocess.run(["python3", str(SPLASH_TOOL), "--out-dir", str(tmp)], check=True)
        cert, key = make_rsa_cert(tmp, "rsa")
        headunit, _ = self._run_sim_session(cert, key, tmp / "splash.h264", tmp)
        self.assertGreaterEqual(len(headunit.frames), 1)

    def test_flipper_app_manifest_and_makefile_targets(self):
        fam = FLIPPER_DIR / "application.fam"
        self.assertTrue(fam.is_file(), f"missing {fam}")
        text = fam.read_text(encoding="utf-8")
        self.assertTrue(text.isascii(), "application.fam must be ASCII only")
        self.assertIn('appid="behead"', text)
        self.assertIn("mbedtls", text)
        self.assertIn('fap_file_assets="assets"', text)
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        self.assertRegex(makefile, r"(?m)^build-flipper:")
        self.assertRegex(makefile, r"(?m)^flash-flipper:")
        self.assertRegex(makefile, r"(?m)^push-certs-flipper:")
        # certs-flipper must check cert expiry so an expired cached Google cert falls back to a valid RSA-2048 self-signed cert
        certs_rule = makefile.split("certs-flipper:", 1)[1].split("\n\n", 1)[0]
        self.assertIn("checkend 0", certs_rule, "certs-flipper must skip expired cached certs")
        self.assertIn("rsa:2048", certs_rule, "certs-flipper fallback should be RSA-2048 for broad car headunit compatibility")
        bundled_crt = FLIPPER_DIR / "assets/phone.crt"
        if bundled_crt.is_file():
            chk = subprocess.run(
                ["openssl", "x509", "-in", str(bundled_crt), "-noout", "-checkend", "0"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(chk.returncode, 0, f"bundled {bundled_crt} is expired; strict/date-checking cars will reject it")
        usb_c = (FLIPPER_DIR / "usb_aoa.c").read_text(encoding="utf-8")
        # Flipper Zero furi_hal_usb configures EP0 for 8-byte packets; claiming 64 breaks USB enumeration
        self.assertNotIn(".bMaxPacketSize0 = AOA_EP_SIZE", usb_c)
        self.assertRegex(usb_c, r"\.bMaxPacketSize0\s*=\s*(8|AOA_EP0_SIZE)\b")
        # support tools/release-usb.py (vendor request 0xbe / 0x6568 -> action 4) to restore USB CDC hands-free,
        # plus wIndex == AOA_RELEASE_REBOOT to hardware-reboot from USB EP0 ISR if app threads hang
        self.assertIn("action == 4", usb_c)
        self.assertIn("AOA_RELEASE_REBOOT", usb_c)
        self.assertIn("furi_hal_power_reset", usb_c)
        release_py = (ROOT / "tools/release-usb.py").read_text(encoding="utf-8")
        self.assertIn("--reboot", release_py)
        self.assertIn("RELEASE_REBOOT", release_py)
        # USB bulk IN transfers aligned to 64-byte packets must terminate with a ZLP so libusb read(65536) does not stall
        self.assertIn("len % AOA_EP_SIZE == 0", usb_c)
        # USB bus reset while in Accessory mode must signal session reset so reconnecting headunits start fresh
        self.assertIn("reset_pending", usb_c)
        # RX ring must hold bursty SENSOR_START_RESP + telemetry frames while splash streams,
        # and apply hardware USB NAK backpressure instead of dropping packets during drag bursts
        m = re.search(r"#define\s+AOA_RX_STREAM_SIZE\s+(\d+)", usb_c)
        self.assertIsNotNone(m, "AOA_RX_STREAM_SIZE missing")
        self.assertGreaterEqual(int(m.group(1)), 2048, "AOA_RX_STREAM_SIZE < 2048 drops bursty telemetry packets")
        self.assertIn("furi_stream_buffer_spaces_available", usb_c, "usb_aoa.c must apply USB NAK backpressure when rx_stream is full")
        self.assertIn("rx_paused", usb_c, "usb_aoa.c must resume paused EP_OUT once rx_stream drains")
        # TX timeout must survive slow headunit video decoder/window init (>500ms) without corrupting TLS framing
        m_tx = re.search(r"#define\s+AOA_TX_TIMEOUT_MS\s+(\d+)", usb_c)
        self.assertIsNotNone(m_tx, "AOA_TX_TIMEOUT_MS missing")
        self.assertGreaterEqual(int(m_tx.group(1)), 3000, "AOA_TX_TIMEOUT_MS < 3000 drops mid-frame chunks on GUI DHU")
        dhu_bridge = (ROOT / "tests/device/headunit_dhu.py").read_text(encoding="utf-8")
        self.assertIn("select.select", dhu_bridge, "headunit_dhu.py must not set short timeouts on blocking sendall")
        self.assertIn("USBTimeoutError", dhu_bridge, "headunit_dhu.py must handle USBTimeoutError without dropping the bridge")
        # preserve USB lock state on exit so Flipper OS USB/RPC stays intact
        self.assertIn("furi_hal_usb_is_locked", usb_c)
        app_c = (FLIPPER_DIR / "behead_app.c").read_text(encoding="utf-8")
        self.assertIn("usb_aoa_release_requested", app_c)
        # native Flipper Zero widgets and menu navigation; splash-only build (no live DASH or TOUCH mode)
        for api in ("view_dispatcher_alloc", "submenu_add_item", "widget_add_text_scroll_element"):
            self.assertIn(api, app_c, f"behead_app.c should use native Flipper widget API {api}")
        self.assertNotIn("Clear Touch", app_c)
        self.assertNotIn("BEHEAD_MODE_DASH", app_c, "Flipper build should use splash-only without live DASH")
        # NEVER overwrite a built-in module View's internal context pointer (corrupts Widget/GUI state on exit)
        self.assertNotIn("view_set_context(widget_get_view", app_c)
        self.assertNotIn("view_set_context(submenu_get_view", app_c)
        # splash.h264 must be streamed directly from storage in small chunks instead of malloc'ing 12 KB+ in SRAM
        self.assertNotIn("sync_splash_blob", app_c, "splash.h264 must not be loaded whole into heap RAM")
        self.assertIn("behead_fz_send_splash_stream", app_c, "behead_app.c must stream splash.h264 from storage")
        # Flipper storage_file_open MUST NOT be called twice on the same File* without storage_file_close,
        # and splash streaming should read sequentially without storage_file_seek on FAP asset virtual files
        splash_fn = app_c.split("stream_splash_file(", 1)[1].split("\n}\n", 1)[0]
        self.assertEqual(
            splash_fn.count("storage_file_open("),
            1,
            "stream_splash_file must call storage_file_open at most once per File*",
        )
        self.assertIn("storage_file_exists(", splash_fn)
        self.assertNotIn("storage_file_seek(", splash_fn)
        # persist and restore the user's selected/browsed certificate path across restarts
        self.assertIn("CERT_PREF_PATH", app_c)
        self.assertIn("save_selected_cert(", app_c)
        self.assertIn("restore_selected_cert(", app_c)
        self.assertFalse((FLIPPER_CORE / "src/h264_live.rs").exists(), "splash-only Flipper core must not include h264_live.rs")

    def test_flipper_core_splash_decodes_via_viewer_and_keeps_session_healthy_on_telemetry(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        tmp = pathlib.Path(td.name)
        subprocess.run(["python3", str(SPLASH_TOOL), "--out-dir", str(tmp)], check=True)
        cert, key = make_ecdsa_cert(tmp, "viewer_ecdsa")
        headunit, state_file = self._run_sim_session(cert, key, tmp / "splash.h264", tmp)

        import atexit
        import viewer as viewer_mod

        v = viewer_mod.Viewer(0)
        atexit.unregister(v.linger)
        try:
            v.feed(headunit.config[0])
            v.feed(headunit.frames[0][1])
            deadline = time.monotonic() + 3.0
            while not v.latest and time.monotonic() < deadline:
                time.sleep(0.05)
            jpg = v.latest
            self.assertTrue(
                jpg.startswith(b"\xff\xd8") and jpg.endswith(b"\xff\xd9"),
                f"viewer.py failed to decode Flipper splash IDR to JPEG (got {len(jpg)} bytes)",
            )
        finally:
            v.decoder.stdin.close()
            v.decoder.kill()
            v.decoder.wait(timeout=5)

        headunit.run_until(lambda: len(headunit.sensors_started) >= 4)
        frames_before = len(headunit.frames)
        headunit.sense(fakehu.SENSOR_SPEED, 29057)
        headunit.sense(fakehu.SENSOR_RPM, 3600)
        headunit.sense(fakehu.SENSOR_GEAR, 100)
        headunit.sense(fakehu.SENSOR_FUEL, 72, 340, 0)
        headunit.sense(fakehu.SENSOR_LOCATION, None, 377749000, -1224194000, 5000, 1500, 12500, 90000000)
        headunit.send(0, fakehu.PING_REQUEST, fakehu.field(1, 77))
        headunit.run_until(lambda: headunit.received(0, fakehu.PING_RESPONSE))
        self.assertEqual(len(headunit.frames), frames_before, "telemetry must not re-stream static splash")
        snap = json.loads(state_file.read_text(encoding="utf-8"))
        self.assertEqual(snap["speed_m_s_e3"], 29057)
        self.assertEqual(snap["gear"], 100)

    def test_flipper_fap_fits_sram_budget_and_has_no_host_paths(self):
        fap = FLIPPER_DIR / "dist/behead.fap"
        if not fap.is_file():
            self.skipTest("flipper/dist/behead.fap not built")
        raw = fap.read_bytes()
        # parse 32-bit little-endian ELF section headers to sum SHF_ALLOC SRAM footprint
        self.assertEqual(raw[:4], b"\x7fELF")
        shoff = struct.unpack_from("<I", raw, 32)[0]
        shentsize, shnum = struct.unpack_from("<HH", raw, 46)
        alloc_bytes = 0
        alloc_data = bytearray()
        for i in range(shnum):
            off = shoff + i * shentsize
            sh_type, sh_flags, _, sh_offset, sh_size = struct.unpack_from("<IIIII", raw, off + 4)
            if sh_flags & SHF_ALLOC:
                alloc_bytes += sh_size
                if sh_type != 8:  # SHT_NOBITS (.bss) has no file payload
                    alloc_data.extend(raw[sh_offset : sh_offset + sh_size])
        self.assertLessEqual(
            alloc_bytes,
            MAX_FAP_SRAM_BYTES,
            f"behead.fap allocates {alloc_bytes} bytes in SRAM (budget {MAX_FAP_SRAM_BYTES}); OOMs on Flipper Zero",
        )
        self.assertNotIn(b"/home/", alloc_data, "host path leaked into .fap SRAM")
        self.assertNotIn(b"/Users/", alloc_data, "host path leaked into .fap SRAM")
        # verify every __aeabi_mem* symbol in .symtab has the Cortex-M Thumb bit (LSB=1)
        symtab_hdr = None
        strtab_hdr = None
        for i in range(shnum):
            off = shoff + i * shentsize
            sh_type, _, _, sh_offset, sh_size, sh_link = struct.unpack_from("<IIIIII", raw, off + 4)
            if sh_type == 2:  # SHT_SYMTAB
                symtab_hdr = (sh_offset, sh_size)
                s_off = shoff + sh_link * shentsize
                _, _, _, st_offset, st_size = struct.unpack_from("<IIIII", raw, s_off + 4)
                strtab_hdr = (st_offset, st_size)
                break
        if symtab_hdr and strtab_hdr:
            strtab = raw[strtab_hdr[0] : strtab_hdr[0] + strtab_hdr[1]]
            for pos in range(symtab_hdr[0], symtab_hdr[0] + symtab_hdr[1], 16):
                st_name, st_value, _, st_info, _, st_shndx = struct.unpack_from("<IIIBBH", raw, pos)
                if st_shndx == 0:
                    continue
                end = strtab.find(b"\x00", st_name)
                name = strtab[st_name:end].decode("ascii", errors="ignore")
                if name.startswith("__aeabi_mem"):
                    self.assertEqual(st_value & 1, 1, f"{name} missing Cortex-M Thumb bit (would HardFault)")


if __name__ == "__main__":
    unittest.main()
