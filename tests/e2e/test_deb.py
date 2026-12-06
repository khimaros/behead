"""end-to-end: rootless deterministic arm64 .deb packaging"""

import os
import pathlib
import re
import subprocess
import tempfile
import unittest

from test_session import ROOT, run

BUILD_DEB = ROOT / "tools/build-deb.sh"
CARGO_TOML = ROOT / "Cargo.toml"
BINS = ("behead", "behead-demo", "behead-launcher")
SOURCE_DATE = "1700000000"


def workspace_version():
    match = re.search(r'^version\s*=\s*"([^"]+)"', CARGO_TOML.read_text(), re.MULTILINE)
    assert match, "no version in Cargo.toml"
    return match.group(1)


class DebArm64Test(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.bins = self.dir / "bins"
        self.bins.mkdir()
        for name in BINS:
            binary = self.bins / name
            binary.write_text(f"#!/bin/sh\necho {name}\n")
            binary.chmod(0o755)

    def build(self, output):
        env = {**os.environ, "SOURCE_DATE_EPOCH": SOURCE_DATE}
        subprocess.run(
            [BUILD_DEB, "--bin-dir", self.bins, "--out", output, "--version", workspace_version(), "--arch", "arm64"],
            check=True,
            capture_output=True,
            env=env,
        )

    def test_make_deb_arm64_targets_the_expected_package(self):
        version = workspace_version()
        planned = subprocess.run(
            ["make", "-n", "-C", ROOT, "deb-arm64"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        self.assertIn("build-deb.sh", planned)
        self.assertIn(f"behead_{version}_arm64.deb", planned)

    def test_builds_a_deterministic_rootless_arm64_deb_with_expected_layout(self):
        first = self.dir / "first.deb"
        second = self.dir / "second.deb"
        self.build(first)
        self.build(second)
        self.assertEqual(first.read_bytes(), second.read_bytes(), "two builds of the same inputs differed")

        fields = {}
        for field in ("Package", "Version", "Architecture", "Depends"):
            fields[field] = subprocess.run(
                ["dpkg-deb", "--field", first, field], check=True, capture_output=True, text=True
            ).stdout.strip()
        self.assertEqual(fields["Package"], "behead")
        self.assertEqual(fields["Version"], workspace_version())
        self.assertEqual(fields["Architecture"], "arm64")
        self.assertIn("ffmpeg", fields["Depends"])

        listing = subprocess.run(["dpkg-deb", "--contents", first], check=True, capture_output=True, text=True).stdout
        entries = {}
        for line in listing.splitlines():
            parts = line.split()
            mode, owner, path = parts[0], parts[1], parts[5]
            self.assertEqual(owner, "root/root", f"{path} is owned by {owner}, not root/root")
            entries[path] = mode

        for name in BINS:
            path = f"./usr/local/bin/{name}"
            self.assertIn(path, entries, f"missing binary {path}")
            self.assertEqual(entries[path], "-rwxr-xr-x")

        expected_sessions = sorted(
            path.name for pattern in ("*.sh", "*.py") for path in (ROOT / "sessions").glob(pattern)
        )
        for name in expected_sessions:
            path = f"./usr/local/lib/behead/sessions/{name}"
            self.assertIn(path, entries, f"missing session script {path}")
            self.assertEqual(entries[path], "-rwxr-xr-x")

        for helper in ("ensure-certs.sh", "behead-functionfs.sh"):
            path = f"./usr/local/lib/behead/{helper}"
            self.assertIn(path, entries, f"missing helper {path}")
            self.assertEqual(entries[path], "-rwxr-xr-x")

        for expected in (
            "./etc/behead/behead.env",
            "./etc/behead/certs/",
            "./etc/geoclue/conf.d/90-behead.conf",
            "./lib/systemd/system/behead.service",
        ):
            self.assertIn(expected, entries, f"missing {expected}")

        self.assertFalse([p for p in entries if p.endswith(".key")], "private key baked into .deb")

        control_dir = self.dir / "control"
        run("dpkg-deb", "--control", first, control_dir)
        conffiles = (control_dir / "conffiles").read_text().splitlines()
        self.assertIn("/etc/behead/behead.env", conffiles)
        self.assertIn("/etc/geoclue/conf.d/90-behead.conf", conffiles)
        postinst = control_dir / "postinst"
        self.assertTrue(postinst.exists())
        self.assertTrue(postinst.stat().st_mode & 0o111, "postinst is not executable")

        # verify extracted helper scripts
        root_dir = self.dir / "root"
        run("dpkg-deb", "--extract", first, root_dir)
        ensure_certs = root_dir / "usr/local/lib/behead/ensure-certs.sh"
        functionfs_hook = root_dir / "usr/local/lib/behead/behead-functionfs.sh"
        run("sh", "-n", ensure_certs)
        run("sh", "-n", functionfs_hook)

        certs_dir = self.dir / "certs"
        subprocess.run([ensure_certs, certs_dir], check=True, capture_output=True)
        self.assertTrue((certs_dir / "90-self-signed.crt").is_file())
        self.assertTrue((certs_dir / "90-self-signed.key").is_file())
        self.assertEqual((certs_dir / "90-self-signed.key").stat().st_mode & 0o777, 0o600)
        original = (certs_dir / "90-self-signed.crt").read_bytes()
        subprocess.run([ensure_certs, certs_dir], check=True, capture_output=True)
        self.assertEqual((certs_dir / "90-self-signed.crt").read_bytes(), original, "existing cert was overwritten")

        # systemd defaults must precede EnvironmentFile so behead.env can override them
        unit = (root_dir / "lib/systemd/system/behead.service").read_text()
        env_file_pos = unit.index("EnvironmentFile=/etc/behead/behead.env")
        for default in ("Environment=WEB=", "Environment=BEHEAD_HOME=", "Environment=TRANSPORT="):
            self.assertIn(default, unit)
            self.assertLess(unit.index(default), env_file_pos, f"{default} must come before EnvironmentFile")

        # functionfs helper must pass custom certs dir, system certs dir, and --web
        stub = self.dir / "stub-behead"
        stub.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\"\n")
        stub.chmod(0o755)
        fake_home = self.dir / "home"
        result = subprocess.run(
            [functionfs_hook, "/run/ffs-test"],
            check=True,
            capture_output=True,
            text=True,
            env={
                **os.environ,
                "BEHEAD_BIN": str(stub),
                "BEHEAD_CERT_DIR": str(certs_dir),
                "BEHEAD_HOME": str(fake_home),
                "BEHEAD_ENSURE_CERTS": str(ensure_certs),
            },
        )
        args = result.stdout.splitlines()
        self.assertEqual(args[:6], [
            "--functionfs", "/run/ffs-test",
            "--cert-dir", str(fake_home / "certs"),
            "--cert-dir", str(certs_dir),
        ])
        self.assertIn("--web", args)


if __name__ == "__main__":
    unittest.main()
