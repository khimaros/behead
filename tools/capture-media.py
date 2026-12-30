#!/usr/bin/env python3
"""deterministically capture docs/media/hero.png (1280x800) from behead-launcher."""

import argparse
import pathlib
import struct
import subprocess
import sys
import tempfile
import wave
import zlib

WIDTH, HEIGHT, FPS = 1280, 800, 30
FRAME_BYTES = WIDTH * HEIGHT * 3
SAMPLE_RATE = 44100
FIXTURE_TRACKS = (
    "01 Night Drive.wav",
    "02 Coastline.wav",
    "03 Highway 1.wav",
    "04 Midnight Run.wav",
)
FOCUS_RGB = bytes((59, 130, 246))
PLAYING_RGB = bytes((74, 222, 128))
MAX_WAIT_FRAMES = 90
KEY_ENTER = 23
ROTARY_CODE = 65536


def write_fixture_wav(path: pathlib.Path) -> None:
    with wave.open(str(path), "wb") as wav:
        wav.setparams((1, 2, SAMPLE_RATE, 0, "NONE", "NONE"))
        wav.writeframes(b"\x00\x00" * (SAMPLE_RATE // 2))


def png_chunk(kind: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def encode_png(rgb: bytes, width: int, height: int) -> bytes:
    stride = width * 3
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        start = y * stride
        rows.extend(rgb[start : start + stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=9)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + png_chunk(b"IDAT", idat) + png_chunk(b"IEND", b"")


def read_frame(stream) -> bytes:
    buf = bytearray()
    while len(buf) < FRAME_BYTES:
        chunk = stream.read(FRAME_BYTES - len(buf))
        if not chunk:
            raise RuntimeError("behead-launcher ended before producing a full frame")
        buf.extend(chunk)
    return bytes(buf)


def send_key(proc: subprocess.Popen, code: int) -> None:
    proc.stdin.write(f"button {code} down\nbutton {code} up\n".encode("ascii"))
    proc.stdin.flush()


def capture(launcher: pathlib.Path, out: pathlib.Path) -> None:
    with tempfile.TemporaryDirectory(prefix="behead-media-") as tmp:
        music = pathlib.Path(tmp) / "music"
        music.mkdir()
        for name in FIXTURE_TRACKS:
            write_fixture_wav(music / name)

        proc = subprocess.Popen(
            [str(launcher), "--width", str(WIDTH), "--height", str(HEIGHT), "--fps", str(FPS), "--music", str(music)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            # wait for background library scan, open music, start track 1, move focus to track 2
            for _ in range(5):
                read_frame(proc.stdout)
            send_key(proc, KEY_ENTER)
            for _ in range(3):
                read_frame(proc.stdout)
            send_key(proc, KEY_ENTER)
            for _ in range(3):
                read_frame(proc.stdout)
            proc.stdin.write(f"relative {ROTARY_CODE} 1\n".encode("ascii"))
            proc.stdin.flush()

            frame = None
            for _ in range(MAX_WAIT_FRAMES):
                candidate = read_frame(proc.stdout)
                if FOCUS_RGB in candidate and PLAYING_RGB in candidate:
                    frame = candidate
                    break
            if frame is None:
                raise RuntimeError("timed out waiting for launcher music screen with playing bar")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()

        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(encode_png(frame, WIDTH, HEIGHT))


def main() -> int:
    root = pathlib.Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser(description="capture deterministic hero screenshot for behead")
    parser.add_argument("--launcher", type=pathlib.Path, default=root / "target/release/behead-launcher")
    parser.add_argument("--out", type=pathlib.Path, default=root / "docs/media/hero.png")
    args = parser.parse_args()
    if not args.launcher.is_file():
        print(f"missing launcher binary: {args.launcher} (run `make build` first)", file=sys.stderr)
        return 1
    capture(args.launcher, args.out)
    print(f"wrote {args.out} ({args.out.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
