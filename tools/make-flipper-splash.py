#!/usr/bin/env python3
"""generate a compact 800x480 retro Flipper-Zero-style H.264 Baseline splash
frame (splash.h264) and optional 10x10 Flipper menu icon (behead_10px.png)."""

import argparse
import pathlib
import struct
import subprocess
import zlib

WIDTH, HEIGHT = 800, 480
LCD_W, LCD_H = 128, 64
SCALE = 6
OFFSET_X = (WIDTH - LCD_W * SCALE) // 2
OFFSET_Y = (HEIGHT - LCD_H * SCALE) // 2

ORANGE = (255, 130, 0)
DARK = (9, 9, 11)
BEZEL = (18, 18, 21)

# 5x7 bitmap font (uppercase + lowercase for behead brand wordmark)
FONT = {
    " ": [".....", ".....", ".....", ".....", ".....", ".....", "....."],
    "-": [".....", ".....", ".....", "#####", ".....", ".....", "....."],
    "/": ["....#", "...#.", "...#.", "..#..", ".#...", ".#...", "#...."],
    ":": [".....", "..#..", "..#..", ".....", "..#..", "..#..", "....."],
    "0": [".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###."],
    "1": ["..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###."],
    "2": [".###.", "#...#", "....#", "..##.", ".#...", "#....", "#####"],
    "4": ["...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#."],
    "A": [".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
    "B": ["####.", "#...#", "#...#", "####.", "#...#", "#...#", "####."],
    "C": [".###.", "#...#", "#....", "#....", "#....", "#...#", ".###."],
    "D": ["####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####."],
    "E": ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
    "F": ["#####", "#....", "#....", "####.", "#....", "#....", "#...."],
    "G": [".###.", "#...#", "#....", "#.###", "#...#", "#...#", ".###."],
    "H": ["#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
    "I": [".###.", "..#..", "..#..", "..#..", "..#..", "..#..", ".###."],
    "K": ["#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#"],
    "L": ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
    "M": ["#...#", "##.##", "#.#.#", "#...#", "#...#", "#...#", "#...#"],
    "N": ["#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#"],
    "O": [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
    "P": ["####.", "#...#", "#...#", "####.", "#....", "#....", "#...."],
    "R": ["####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#"],
    "S": [".####", "#....", "#....", ".###.", "....#", "....#", "####."],
    "T": ["#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#.."],
    "U": ["#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
    "V": ["#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#.."],
    "W": ["#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#"],
    "Y": ["#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#.."],
    "Z": ["#####", "....#", "...#.", "..#..", ".#...", "#....", "#####"],
    "a": [".....", ".....", ".###.", "....#", ".####", "#...#", ".####"],
    "b": ["#....", "#....", "####.", "#...#", "#...#", "#...#", "####."],
    "d": ["....#", "....#", ".####", "#...#", "#...#", "#...#", ".####"],
    "e": [".....", ".....", ".###.", "#...#", "#####", "#....", ".###."],
    "h": ["#....", "#....", "####.", "#...#", "#...#", "#...#", "#...#"],
}

# 10x10 Flipper menu icon matching docs/media/icon.svg geometry
ICON_10PX = [
    ".######...",
    ".##...##..",
    ".##...###.",
    ".########.",
    "..........",
    ".########.",
    ".##....##.",
    ".######...",
    ".######.##",
    ".######.##",
]


def draw_text(lcd: list[bytearray], x: int, y: int, text: str, fg: int = 1) -> None:
    cx = x
    for ch in text:
        glyph = FONT.get(ch, FONT.get(ch.upper(), FONT[" "]))
        for row, line in enumerate(glyph):
            for col, px in enumerate(line):
                if px == "#" and 0 <= y + row < LCD_H and 0 <= cx + col < LCD_W:
                    lcd[y + row][cx + col] = fg
        cx += 6


def draw_behead_icon(lcd: list[bytearray], ox: int, oy: int) -> None:
    """render a minimal 32x32 monochrome version of docs/media/icon.svg."""
    # upper split-B lobe with chamfered top-right corner
    for y in range(1, 15):
        right = 29 if y >= 6 else 24 + (y - 1)
        for x in range(3, right + 1):
            lcd[oy + y][ox + x] = 1
    # upper screen cutout
    fill_rect(lcd, ox + 9, oy + 5, 15, 6, 0)
    # lower split-B lobe with stepped bottom-right notch
    fill_rect(lcd, ox + 3, oy + 17, 27, 9, 1)
    fill_rect(lcd, ox + 3, oy + 26, 21, 5, 1)
    # lower screen cutout
    fill_rect(lcd, ox + 9, oy + 21, 15, 5, 0)
    # bottom-right accent block
    fill_rect(lcd, ox + 25, oy + 27, 5, 4, 1)


def fill_rect(lcd: list[bytearray], x: int, y: int, w: int, h: int, val: int) -> None:
    for yy in range(max(0, y), min(LCD_H, y + h)):
        for xx in range(max(0, x), min(LCD_W, x + w)):
            lcd[yy][xx] = val


def stroke_rect(lcd: list[bytearray], x: int, y: int, w: int, h: int, val: int) -> None:
    fill_rect(lcd, x, y, w, 1, val)
    fill_rect(lcd, x, y + h - 1, w, 1, val)
    fill_rect(lcd, x, y, 1, h, val)
    fill_rect(lcd, x + w - 1, y, 1, h, val)


def render_lcd() -> list[bytearray]:
    # 0 = Flipper orange background, 1 = dark pixel ink (authentic Flipper LCD look)
    lcd = [bytearray(LCD_W) for _ in range(LCD_H)]
    stroke_rect(lcd, 0, 0, LCD_W, LCD_H, 1)
    # inverted top bar
    fill_rect(lcd, 1, 1, LCD_W - 2, 11, 1)
    draw_text(lcd, 4, 3, "behead", fg=0)
    draw_text(lcd, 83, 3, "AA LINK", fg=0)
    # minimal monochrome behead icon on left
    draw_behead_icon(lcd, 5, 16)
    # telemetry card on right (fits 12 chars = 71px with 4px inner padding)
    stroke_rect(lcd, 44, 15, 81, 34, 1)
    draw_text(lcd, 49, 18, "FLIPPER ZERO", fg=1)
    fill_rect(lcd, 46, 27, 77, 1, 1)
    draw_text(lcd, 49, 30, "USB AOA OK", fg=1)
    draw_text(lcd, 49, 39, "TELEMETRY ON", fg=1)
    # bottom footer bar
    fill_rect(lcd, 1, 52, LCD_W - 2, 11, 1)
    draw_text(lcd, 13, 54, "CHECK FLIPPER LCD", fg=0)
    return lcd


def lcd_to_rgb800x480(lcd: list[bytearray]) -> bytes:
    buf = bytearray(WIDTH * HEIGHT * 3)
    # dark OLED outer frame + subtle bezel ring
    for y in range(HEIGHT):
        row = y * WIDTH * 3
        for x in range(WIDTH):
            if OFFSET_X - 6 <= x < OFFSET_X + LCD_W * SCALE + 6 and OFFSET_Y - 6 <= y < OFFSET_Y + LCD_H * SCALE + 6:
                c = BEZEL
            else:
                c = DARK
            buf[row + x * 3 : row + x * 3 + 3] = bytes(c)

    for ly in range(LCD_H):
        for lx in range(LCD_W):
            col = bytes(DARK if lcd[ly][lx] else ORANGE)
            py0 = OFFSET_Y + ly * SCALE
            px0 = OFFSET_X + lx * SCALE
            for dy in range(SCALE):
                base = (py0 + dy) * WIDTH * 3 + px0 * 3
                buf[base : base + SCALE * 3] = col * SCALE
    return bytes(buf)


def encode_h264(rgb: bytes, out_path: pathlib.Path) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [
            "ffmpeg",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            f"{WIDTH}x{HEIGHT}",
            "-r",
            "30",
            "-i",
            "-",
            "-frames:v",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-profile:v",
            "baseline",
            "-level",
            "3.1",
            "-crf",
            "28",
            "-preset",
            "slow",
            "-x264-params",
            "repeat-headers=1:annexb=1",
            "-f",
            "h264",
            str(out_path),
        ],
        input=rgb,
        capture_output=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(proc.stderr.decode(errors="replace"))


def png_chunk(kind: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def write_icon_10px(path: pathlib.Path) -> None:
    rows = bytearray()
    for line in ICON_10PX:
        rows.append(0)
        for ch in line:
            rows.append(0 if ch == "#" else 255)
    ihdr = struct.pack(">IIBBBBB", 10, 10, 8, 0, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=9)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + png_chunk(b"IDAT", idat) + png_chunk(b"IEND", b""))


def main() -> int:
    parser = argparse.ArgumentParser(description="generate retro Flipper Zero H.264 splash")
    parser.add_argument("--out-dir", type=pathlib.Path, required=True)
    parser.add_argument("--icon", type=pathlib.Path)
    args = parser.parse_args()
    rgb = lcd_to_rgb800x480(render_lcd())
    splash = args.out_dir / "splash.h264"
    encode_h264(rgb, splash)
    if args.icon:
        write_icon_10px(args.icon)
    print(f"wrote {splash} ({splash.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
