"""end-to-end: built-in web ui for live logs and phone certificate management"""

import http.client
import json
import re
import select
import socket
import ssl
import threading
import time
import unittest
import urllib.error
import urllib.request

import fakehu
from test_session import ROOT, ServerTest, make_cert, make_expired_cert

WEB_READY = r"web: serving on .*:(\d+)"
RPI_SERVICE = ROOT / "rpi/overlay/etc/systemd/system/behead.service"
RPI_PERSIST = ROOT / "rpi/overlay/etc/persist.d/behead"


class WebTest(ServerTest):
    def setUp(self):
        self.server = None

    def start_web(self, credentials=None, extra=()):
        self.start_server(credentials=credentials, options=("--web", "127.0.0.1:0", *extra))
        self.addCleanup(self.stop_server)
        match = re.search(WEB_READY, self.startup_log.decode())
        self.assertIsNotNone(match, f"web server did not announce its port: {self.startup_log.decode()}")
        self.web_port = int(match.group(1))

    def request(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        headers = {"Content-Type": "application/json"} if data is not None else {}
        req = urllib.request.Request(f"http://127.0.0.1:{self.web_port}{path}", data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=fakehu.TIMEOUT) as resp:
                return resp.status, resp.headers.get("Content-Type", ""), resp.read()
        except urllib.error.HTTPError as err:
            with err:
                return err.code, err.headers.get("Content-Type", ""), err.read()

    def get_json(self, path):
        status, ctype, raw = self.request("GET", path)
        self.assertEqual(status, 200, raw.decode(errors="replace"))
        self.assertIn("application/json", ctype)
        return json.loads(raw)

    def test_serves_launcher_styled_page_and_tracks_live_status(self):
        self.start_web()
        status, ctype, body = self.request("GET", "/")
        self.assertEqual(status, 200)
        self.assertIn("text/html", ctype)
        html = body.decode()
        for token in ("#09090b", "#121215", "#ececee", "#3b82f6", "#4ade80", "BEHEAD", "LOGS", "KEYS", "/logo.svg", "/favicon.svg"):
            self.assertIn(token, html)

        for asset in ("/logo.svg", "/favicon.svg"):
            status, ctype, svg = self.request("GET", asset)
            self.assertEqual(status, 200)
            self.assertIn("image/svg+xml", ctype)
            self.assertIn(b"<svg", svg)
            self.assertIn(b'viewBox="0 0 48 48"', svg)
            self.assertIn(b"#2563eb", svg)
            self.assertIn(b"#4ade80", svg)

        before = self.get_json("/api/status")
        self.assertEqual(before["transport"], "tcp")
        self.assertFalse(before["connected"])
        self.assertFalse(before["authenticated"])
        self.assertIsNone(before["video_mode"])
        self.assertIsNone(before["writable_cert_dir"])

        headunit = self.connect()
        headunit.run_until(lambda: headunit.frames)
        during = self.get_json("/api/status")
        self.assertTrue(during["connected"])
        self.assertTrue(during["authenticated"])
        self.assertEqual(during["video_mode"], "800x480@30")

        headunit.sock.close()
        deadline = time.monotonic() + fakehu.TIMEOUT
        while self.get_json("/api/status")["connected"]:
            self.assertLess(time.monotonic(), deadline, "status stayed connected after disconnect")
            time.sleep(0.05)

    def test_buffers_logs_streams_sse_and_separates_input_events(self):
        self.start_web()
        headunit = self.connect()
        headunit.run_until(lambda: headunit.received(fakehu.INPUT_CHANNEL, fakehu.BINDING_REQUEST))
        headunit.button(fakehu.HOME, True)
        self.read_output(self.server.stdout, b"button 3 down")

        server_logs = self.get_json("/api/logs")
        texts = [entry["text"] for entry in server_logs]
        self.assertTrue(any("tls: handshake complete" in line for line in texts), texts)
        self.assertTrue(any("headunit authenticated" in line for line in texts), texts)
        self.assertFalse(any("button 3 down" in line for line in texts), "events should be off unless requested")

        all_logs = self.get_json("/api/logs?events=1")
        self.assertTrue(any(entry["kind"] == "event" and entry["text"] == "button 3 down" for entry in all_logs))

        # live SSE stream receives new events as they happen
        last_id = all_logs[-1]["id"]
        received = []
        conn = http.client.HTTPConnection("127.0.0.1", self.web_port, timeout=fakehu.TIMEOUT)
        self.addCleanup(conn.close)
        conn.request("GET", f"/api/logs/stream?events=1&since={last_id}")
        resp = conn.getresponse()
        self.assertEqual(resp.status, 200)
        self.assertIn("text/event-stream", resp.getheader("Content-Type", ""))

        def read_one():
            while line := resp.readline():
                if line.startswith(b"data: "):
                    received.append(json.loads(line[6:]))
                    return

        reader = threading.Thread(target=read_one, daemon=True)
        reader.start()
        headunit.button(fakehu.BACK, True)
        reader.join(fakehu.TIMEOUT)
        self.assertEqual(len(received), 1, "sse client never received live event")
        self.assertEqual(received[0]["text"], "button 4 down")
        self.assertGreater(received[0]["id"], last_id)

        status, _, _ = self.request("POST", "/api/logs/clear")
        self.assertEqual(status, 200)
        self.assertEqual(self.get_json("/api/logs?events=1"), [])

    def test_manages_keys_across_writable_and_builtin_dirs_with_live_reload(self):
        custom = self.dir / "web-custom-certs"
        builtin = self.dir / "web-builtin-certs"
        staging = self.dir / "web-staging-certs"
        for d in (custom, builtin, staging):
            d.mkdir(exist_ok=True)
        base_cert, _ = make_cert(builtin, "90-self-signed")
        expired_cert, _ = make_expired_cert(builtin, "80-old")
        new_cert, new_key = make_cert(staging, "new-google")
        other_cert, other_key = make_cert(staging, "other")

        self.start_web(credentials=["--cert-dir", custom, "--cert-dir", builtin])

        listing = self.get_json("/api/keys")
        self.assertEqual(listing["writable_dir"], str(custom))
        self.assertEqual([k["name"] for k in listing["keys"]], ["80-old", "90-self-signed"])
        self.assertTrue(all(not k["removable"] for k in listing["keys"]))
        self.assertTrue(listing["keys"][0]["expired"])
        self.assertFalse(listing["keys"][1]["expired"])
        self.assertTrue(listing["keys"][0]["active"])

        # cannot delete built-in cert
        status, _, _ = self.request("DELETE", "/api/keys/90-self-signed")
        self.assertEqual(status, 400)

        # select built-in 90-self-signed immediately
        status, _, _ = self.request("POST", "/api/keys/1/select")
        self.assertEqual(status, 200)
        self.connect(trusted_phone=base_cert).sock.close()

        # reject invalid name, invalid pem, and mismatched cert/key
        for bad in (
            {"name": "../escape", "cert": new_cert.read_text(), "key": new_key.read_text()},
            {"name": "bad/name", "cert": new_cert.read_text(), "key": new_key.read_text()},
            {"name": "bad-pem", "cert": "not a cert", "key": new_key.read_text()},
            {"name": "mismatch", "cert": new_cert.read_text(), "key": other_key.read_text()},
        ):
            status, _, raw = self.request("POST", "/api/keys", bad)
            self.assertEqual(status, 400, f"expected 400 for {bad['name']}: {raw}")
            self.assertIn("error", json.loads(raw))

        # install valid new key into writable dir: takes priority immediately on next connection
        status, _, raw = self.request(
            "POST",
            "/api/keys",
            {"name": "10-carservice", "cert": new_cert.read_text(), "key": new_key.read_text()},
        )
        self.assertEqual(status, 201, raw.decode(errors="replace"))
        installed = json.loads(raw)
        self.assertEqual(installed["name"], "10-carservice")
        self.assertTrue(installed["active"])
        self.assertTrue(installed["removable"])
        self.assertEqual((custom / "10-carservice.key").stat().st_mode & 0o777, 0o600)

        # next headunit connection immediately gets the newly installed cert
        self.connect(trusted_phone=new_cert).sock.close()

        # delete custom key and verify live reload falls back
        status, _, _ = self.request("DELETE", "/api/keys/10-carservice")
        self.assertEqual(status, 200)
        self.assertFalse((custom / "10-carservice.crt").exists())
        self.assertFalse((custom / "10-carservice.key").exists())
        after = self.get_json("/api/keys")
        self.assertEqual([k["name"] for k in after["keys"]], ["80-old", "90-self-signed"])
        with self.assertRaises(ssl.SSLCertVerificationError):
            self.connect(trusted_phone=new_cert)

    def test_refuses_deleting_the_last_certificate_or_writing_without_cert_dir(self):
        solo = self.dir / "web-solo"
        solo.mkdir(exist_ok=True)
        make_cert(solo, "only")
        self.start_web(credentials=["--cert-dir", solo])
        status, _, raw = self.request("DELETE", "/api/keys/only")
        self.assertEqual(status, 400)
        self.assertIn("last", json.loads(raw)["error"])

        self.stop_server()
        self.start_web()
        status, _, raw = self.request(
            "POST",
            "/api/keys",
            {"name": "test", "cert": self.phone[0].read_text(), "key": self.phone[1].read_text()},
        )
        self.assertEqual(status, 400)
        self.assertIn("error", json.loads(raw))

    def test_empty_web_flag_disables_web_server(self):
        self.start_server(options=("--web", ""))
        self.addCleanup(self.stop_server)
        self.assertNotIn(b"web: serving", self.startup_log)
        self.connect().sock.close()

    def test_rpi_service_enables_web_on_hotspot_with_persisted_certs(self):
        unit = RPI_SERVICE.read_text()
        self.assertIn("Environment=WEB=0.0.0.0:80", unit)
        self.assertIn("--web ${WEB}", unit)
        self.assertIn("--cert-dir /var/lib/behead/certs --cert-dir /etc/behead/certs", unit)
        self.assertIn("/var/lib/behead", RPI_PERSIST.read_text())

    def test_handles_non_ascii_percent_paths_and_strict_json(self):
        self.start_web()
        with socket.create_connection(("127.0.0.1", self.web_port), timeout=fakehu.TIMEOUT) as sock:
            # raw UTF-8 multi-byte char after %a must not panic the handler
            sock.sendall(b"GET /%a\xc3\xa9 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            resp = sock.makefile("rb").read()
        self.assertTrue(resp.startswith(b"HTTP/1.1 404 "), resp)

        for bad_raw in (
            b'{"name":"a","cert":"\\u12","key":"k"}',
            b'{"name":"a","cert":"c","key":"k"} trailing',
        ):
            req = urllib.request.Request(
                f"http://127.0.0.1:{self.web_port}/api/keys",
                data=bad_raw,
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            with self.assertRaises(urllib.error.HTTPError) as ctx:
                urllib.request.urlopen(req, timeout=fakehu.TIMEOUT)
            with ctx.exception:
                self.assertEqual(ctx.exception.code, 400)

    def test_sse_honors_last_event_id_and_ignores_input_events_when_off(self):
        self.start_web()
        headunit = self.connect()
        headunit.run_until(lambda: headunit.received(fakehu.INPUT_CHANNEL, fakehu.BINDING_REQUEST))

        before = self.get_json("/api/logs")
        last_id = before[-1]["id"]

        # Last-Event-ID skips already seen entries and does not emit pings on input events
        sock = socket.create_connection(("127.0.0.1", self.web_port), timeout=fakehu.TIMEOUT)
        self.addCleanup(sock.close)
        sock.sendall(
            f"GET /api/logs/stream?events=0 HTTP/1.1\r\nHost: localhost\r\nLast-Event-ID: {last_id}\r\n\r\n".encode()
        )
        stream = sock.makefile("rb")
        status_line = stream.readline()
        self.assertTrue(status_line.startswith(b"HTTP/1.1 200 "), status_line)
        while stream.readline() not in (b"\r\n", b""):
            pass

        for _ in range(5):
            headunit.button(fakehu.HOME, True)
            headunit.button(fakehu.HOME, False)
        self.read_output(self.server.stdout, b"button 3 up")

        readable, _, _ = select.select([sock], [], [], 0.5)
        self.assertEqual(readable, [], "unexpected SSE output while events=0")

        # a real server log still arrives immediately
        status, _, _ = self.request("POST", "/api/keys/0/select")
        self.assertEqual(status, 200)
        received = None
        while line := stream.readline():
            if line.startswith(b"data: "):
                received = json.loads(line[6:])
                break
        self.assertIsNotNone(received)
        self.assertGreater(received["id"], last_id)
        self.assertIn("selected certificate", received["text"])

        # stale Last-Event-ID from before a server restart still replays current logs
        stale = http.client.HTTPConnection("127.0.0.1", self.web_port, timeout=fakehu.TIMEOUT)
        self.addCleanup(stale.close)
        stale.request("GET", "/api/logs/stream?events=0", headers={"Last-Event-ID": "999999"})
        stale_resp = stale.getresponse()
        self.assertEqual(stale_resp.status, 200)
        replayed = None
        while line := stale_resp.readline():
            if line.startswith(b"data: "):
                replayed = json.loads(line[6:])
                break
        self.assertIsNotNone(replayed)

    def test_key_install_rolls_back_key_if_cert_write_fails(self):
        custom = self.dir / "web-rollback-custom"
        builtin = self.dir / "web-rollback-builtin"
        staging = self.dir / "web-rollback-staging"
        for d in (custom, builtin, staging):
            d.mkdir(exist_ok=True)
        make_cert(builtin, "90-self-signed")
        new_cert, new_key = make_cert(staging, "broken")
        self.start_web(credentials=["--cert-dir", custom, "--cert-dir", builtin])
        # a directory at the destination .crt path makes rename fail after writing .key
        (custom / "broken.crt").mkdir()

        status, _, _ = self.request(
            "POST",
            "/api/keys",
            {"name": "broken", "cert": new_cert.read_text(), "key": new_key.read_text()},
        )
        self.assertEqual(status, 400)
        self.assertFalse((custom / "broken.key").exists(), "orphaned private key left behind after failed cert install")


if __name__ == "__main__":
    unittest.main()
