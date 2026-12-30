"""an interactive headunit in the browser, for a device on a usb cable: the
device's video shows on a page, the mouse on the picture is a finger on the
car's screen, its wheel a rotary knob, and the keyboard the car's buttons.
ctrl-c stops it. needs access to the usb device nodes: see
70-behead.rules."""

import atexit
import os
import pathlib
import queue
import signal
import socket
import sys
import tempfile

# the page is the viewer the headed tests use
os.environ.setdefault("BEHEAD_HEADED", "1")
for tier in ("e2e", "vm"):
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / tier))
import fakehu
from test_device import parse_tcp_target
import test_session as tcp
import viewer

ACTIONS = {"down": fakehu.TOUCH_DOWN, "move": fakehu.TOUCH_MOVED, "up": fakehu.TOUCH_UP}
# what the page's keys and wheel become, and a place typed into it: a fix
# from the car's location sensor, with no time and nothing but the place
CONTROLS = {"button": fakehu.FakeHeadunit.button, "turn": fakehu.FakeHeadunit.turn,
            "location": lambda headunit, latitude, longitude: headunit.sense(
                fakehu.SENSOR_LOCATION, None, latitude, longitude),
            "sensor": fakehu.FakeHeadunit.sense}


def waiting(events):
    """everything the page has queued so far"""
    try:
        while True:
            yield events.get_nowait()
    except queue.Empty:
        pass


def stop(*_):
    raise KeyboardInterrupt


def fresh_accessory():
    """the device as an accessory with no session under way. one left in
    accessory mode by a run that was killed still has its old session, which
    a bus reset ends. it stays an accessory through the reset"""
    import usb.core
    import usb.util
    import test_usb as usb_tier

    stale = usb_tier.find(usb_tier.ACCESSORY_ID)
    if stale:
        try:
            stale.reset()
        except usb.core.USBError:
            pass  # already off the bus
        usb.util.dispose_resources(stale)
    link = usb_tier.UsbLink(usb_tier.switch_to_accessory())
    # discard any stale bulk IN packet left in the device TX FIFO from a prior session
    link.settimeout(0.05)
    try:
        while link.recv(65536):
            pass
    except TimeoutError:
        pass
    link.settimeout(usb_tier.USB_TIMEOUT)
    return link


def open_link():
    target = parse_tcp_target()
    if target is not None:
        sock = socket.create_connection(target, timeout=10)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        return sock
    return fresh_accessory()


def main():
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory() as directory:
        car = tcp.make_v1_cert(pathlib.Path(directory), "car")
        link = open_link()
        try:
            headunit = fakehu.FakeHeadunit(link, *car, keycodes=viewer.KEYCODES)
            # the tests keep their last picture up for a while; this should just stop
            atexit.unregister(headunit.viewer.linger)
            headunit.handshake()
            while True:
                # short poll between messages so touches and telemetry reach
                # low-fps devices (such as Flipper Zero) promptly without timing out
                try:
                    headunit.step(idle_timeout=0.2)
                except TimeoutError:
                    pass
                for action, x, y in waiting(headunit.viewer.touches):
                    headunit.touch(ACTIONS[action], [(0, x, y)])
                for kind, *args in waiting(headunit.viewer.controls):
                    CONTROLS[kind](headunit, *args)
        except KeyboardInterrupt:
            pass
        finally:
            try:
                headunit.send(0, fakehu.SHUTDOWN_REQUEST, fakehu.field(1, 1))
                for _ in range(4):
                    if headunit.step(idle_timeout=0.25)[1] == fakehu.SHUTDOWN_RESPONSE:
                        break
            except Exception:
                pass
            link.close()


if __name__ == "__main__":
    main()
