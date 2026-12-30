"""Google's Desktop Head Unit (DHU) in a window against whatever device is on
the USB cable (Flipper Zero, RPi4, ESP32-P4) or at BEHEAD_DEVICE_TCP=host:port.
its console takes live car commands such as `night`, `speed`, `fuel`, `tap`,
`dpad`, or `help`. `quit` or ctrl-c stops it."""

import os
import pathlib
import select
import signal
import socket
import subprocess
import sys
import threading

DEVICE_DIR = pathlib.Path(__file__).resolve().parent
REPO = DEVICE_DIR.parents[1]
DHU_CONFIG = REPO / "tests/dhu/headunit.ini"
POLL_SECONDS = 0.2
USB_READ_MS = 200
USB_WRITE_MS = 5000
CHUNK_BYTES = 65536

for tier in ("device", "e2e", "vm"):
    sys.path.insert(0, str(REPO / "tests" / tier))

import headunit as hu_mod
from test_device import parse_tcp_target


def start_usb_bridge(link):
    """expose a USB AOA link on a local TCP port so DHU --adb=localhost:PORT can drive it"""
    import usb.core

    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 0))
    srv.listen(1)
    port = srv.getsockname()[1]
    stop = threading.Event()

    def write_usb(data):
        view = memoryview(data)
        while view and not stop.is_set():
            try:
                written = link.write_endpoint.write(view, USB_WRITE_MS)
                view = view[written:]
            except usb.core.USBTimeoutError:
                continue

    def tcp_to_usb(conn):
        while not stop.is_set():
            ready, _, _ = select.select([conn], [], [], POLL_SECONDS)
            if not ready:
                continue
            try:
                data = conn.recv(CHUNK_BYTES)
                if not data:
                    break
                write_usb(data)
            except (OSError, usb.core.USBError):
                break
        stop.set()

    def usb_to_tcp(conn):
        while not stop.is_set():
            try:
                data = bytes(link.read_endpoint.read(CHUNK_BYTES, USB_READ_MS))
                if data:
                    conn.sendall(data)
            except usb.core.USBTimeoutError:
                continue
            except (OSError, usb.core.USBError):
                break
        stop.set()

    def accept_once():
        srv.settimeout(POLL_SECONDS)
        conn = None
        while not stop.is_set():
            try:
                conn, _ = srv.accept()
                break
            except TimeoutError:
                continue
            except OSError:
                return
        if conn is None:
            return
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        t_in = threading.Thread(target=tcp_to_usb, args=(conn,), daemon=True)
        t_out = threading.Thread(target=usb_to_tcp, args=(conn,), daemon=True)
        t_in.start()
        t_out.start()
        t_in.join()
        t_out.join()
        conn.close()

    thread = threading.Thread(target=accept_once, daemon=True)
    thread.start()
    return port, stop, srv, thread


def main():
    dhu_dir = pathlib.Path(os.environ.get("BEHEAD_DHU_DIR", ""))
    dhu_bin = dhu_dir / "desktop-head-unit"
    if not os.access(dhu_bin, os.X_OK):
        sys.exit(f"no DHU at {dhu_bin}: run `make dhu`")

    dhu_libs = os.environ.get("BEHEAD_DHU_LIBS", "")
    env = {**os.environ}
    if dhu_libs:
        existing = env.get("LD_LIBRARY_PATH", "")
        env["LD_LIBRARY_PATH"] = f"{dhu_libs}:{existing}" if existing else dhu_libs

    target = parse_tcp_target()
    link = stop = srv = thread = None
    if target is not None:
        adb_target = f"{target[0]}:{target[1]}"
    else:
        link = hu_mod.fresh_accessory()
        port, stop, srv, thread = start_usb_bridge(link)
        adb_target = f"localhost:{port}"

    cmd = [str(dhu_bin), f"--config={DHU_CONFIG}", f"--adb={adb_target}", *sys.argv[1:]]
    proc = subprocess.Popen(cmd, cwd=dhu_dir, env=env)

    def handle_sig(*_):
        if proc.poll() is None:
            proc.terminate()

    signal.signal(signal.SIGINT, handle_sig)
    signal.signal(signal.SIGTERM, handle_sig)
    try:
        rc = proc.wait()
    finally:
        if stop is not None:
            stop.set()
        if srv is not None:
            srv.close()
        if link is not None:
            link.close()
        if thread is not None:
            thread.join(timeout=2)
    sys.exit(rc)


if __name__ == "__main__":
    main()
