#!/usr/bin/env python3
"""checks on brand icons, docs/media/hero.png, and the deterministic make media target."""

import re
import struct
import subprocess
import unittest

from test_session import ROOT

MEDIA_DIR = ROOT / "docs/media"
ICON = MEDIA_DIR / "icon.svg"
ICON_MONO = MEDIA_DIR / "icon-mono.svg"
HERO = MEDIA_DIR / "hero.png"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
HERO_SIZE = (1280, 800)
MAX_ICON_BYTES = 10 * 1024
MAX_HERO_BYTES = 500 * 1024


class MediaTest(unittest.TestCase):
    def test_icons_exist_and_follow_brand_spec(self):
        for path in (ICON, ICON_MONO):
            self.assertTrue(path.is_file(), f"missing {path}")
            raw = path.read_bytes()
            self.assertLessEqual(len(raw), MAX_ICON_BYTES, f"{path.name} exceeds 10 KB")
            text = raw.decode("utf-8")
            self.assertTrue(text.isascii(), f"{path.name} must be ASCII only")
            self.assertIn('viewBox="0 0 48 48"', text)
            for forbidden in ("<text", "data:image", "<filter", "feGaussianBlur"):
                self.assertNotIn(forbidden, text, f"{path.name} must not contain {forbidden}")

        color = ICON.read_text(encoding="utf-8")
        self.assertNotIn('width="48" height="48"', color, "icon.svg must keep a transparent background")
        self.assertIn("#2563eb", color)
        self.assertIn("#4ade80", color)

        mono = ICON_MONO.read_text(encoding="utf-8")
        self.assertIn('fill="none"', mono)
        self.assertIn('stroke="currentColor"', mono)

    def test_hero_image_dimensions_and_budget(self):
        self.assertTrue(HERO.is_file(), f"missing {HERO}")
        raw = HERO.read_bytes()
        self.assertLessEqual(len(raw), MAX_HERO_BYTES, f"{HERO.name} exceeds 500 KB")
        self.assertEqual(raw[:8], PNG_MAGIC, f"{HERO.name} is not a PNG file")
        width, height = struct.unpack(">II", raw[16:24])
        self.assertEqual((width, height), HERO_SIZE)

    def test_makefile_exposes_media_target(self):
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        self.assertRegex(makefile, r"(?m)^media:.*\bbuild\b", "media target must depend on build")
        planned = subprocess.run(
            ["make", "-n", "-C", str(ROOT), "media"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(planned.returncode, 0, planned.stderr)
        self.assertIn("capture-media.py", planned.stdout)


if __name__ == "__main__":
    unittest.main()
