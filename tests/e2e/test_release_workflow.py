#!/usr/bin/env python3
"""static checks on .github/workflows/release.yml and end-to-end --version check."""

import os
import re
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from test_session import ROOT, SERVER

WORKFLOW = ROOT / ".github/workflows/release.yml"
BUMP_SCRIPT = ROOT / "tools/bump.py"
SERVER_BUILD_RS = ROOT / "crates/server/build.rs"
SHA_USES = re.compile(r"^\s*-?\s*uses:\s*([^\s#]+)")
FULL_SHA = re.compile(r"^[^@]+@[0-9a-f]{40}$")
BAD_TAG_GLOB = re.compile(r"v\[0-9\]\+")


class ReleaseWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text(encoding="utf-8") if WORKFLOW.is_file() else ""

    def test_exists_and_ascii(self):
        self.assertTrue(WORKFLOW.is_file(), f"missing {WORKFLOW}")
        self.assertTrue(self.text.isascii(), "workflow must be ASCII only")

    def test_tag_glob_has_no_regex_plus(self):
        top = self.text.split("\njobs:", 1)[0]
        self.assertIsNone(
            BAD_TAG_GLOB.search(top),
            "github actions tag filters use glob syntax, not regex '+'",
        )
        self.assertIn("v[0-9]*.[0-9]*.[0-9]*", top)

    def test_actions_pinned_to_full_sha(self):
        uses = [m.group(1) for line in self.text.splitlines() if (m := SHA_USES.match(line))]
        self.assertTrue(uses, "expected at least one uses: step")
        for ref in uses:
            self.assertRegex(ref, FULL_SHA, f"action not pinned to 40-char sha: {ref}")

    def test_concurrency_and_least_privilege(self):
        self.assertIn("cancel-in-progress: false", self.text)
        # top-level permissions must be read-only (write belongs only on publish)
        top = self.text.split("\njobs:", 1)[0]
        self.assertIn("contents: read", top)
        self.assertNotIn("contents: write", top)

    def test_no_workflow_level_secrets(self):
        top = self.text.split("\njobs:", 1)[0]
        self.assertNotIn("secrets.", top, "scope secrets to individual steps, not workflow env")

    def test_manifest_version_matches_tag(self):
        self.assertIn("GITHUB_REF_NAME#v", self.text, "check job must verify manifest version == tag")
        self.assertIn("Cargo.toml", self.text, "check job must read Cargo.toml version")
        self.assertFalse(SERVER_BUILD_RS.exists(), "do not override CARGO_PKG_VERSION with build.rs")

    def test_uses_gh_release_and_checksums(self):
        self.assertNotIn("softprops/action-gh-release", self.text)
        self.assertIn("gh release create", self.text)
        self.assertIn("--verify-tag", self.text)
        self.assertIn("--generate-notes", self.text)
        self.assertIn("SHA256SUMS", self.text)

    def test_cargo_build_locked_and_native_musl_matrix(self):
        self.assertIn("cargo build", self.text)
        self.assertIn("--locked", self.text)
        self.assertIn("--package behead", self.text)
        self.assertIn("--remap-path-prefix=", self.text)
        self.assertIn('MISE_AUTO_INSTALL: "0"', self.text)
        self.assertIn("install_args: rust", self.text)
        self.assertIn("musl-tools", self.text)
        self.assertIn("x86_64-unknown-linux-musl", self.text)
        self.assertIn("aarch64-unknown-linux-musl", self.text)
        self.assertIn("ubuntu-latest", self.text)
        self.assertIn("ubuntu-24.04-arm", self.text)

    def test_binary_reports_version_flag(self):
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        expected = f"behead {manifest['workspace']['package']['version']}"
        for flag in ("--version", "-V"):
            result = subprocess.run([SERVER, flag], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), expected)

    def test_make_bump_updates_manifest_and_lockfile(self):
        planned = subprocess.run(
            ["make", "-n", "-C", ROOT, "bump"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        self.assertIn("tools/bump.py", planned)

        with tempfile.TemporaryDirectory() as tmp:
            box = Path(tmp)
            (box / "src").mkdir()
            (box / "src/main.rs").write_text("fn main() {}\n", encoding="utf-8")
            (box / "Cargo.toml").write_text(
                '[package]\nname = "demo"\nversion = "0.9.6"\nedition = "2021"\n',
                encoding="utf-8",
            )
            subprocess.run(
                ["cargo", "metadata", "--offline", "--format-version", "1"],
                cwd=box,
                stdout=subprocess.DEVNULL,
                check=True,
            )

            def run_bump(*args):
                return subprocess.run(
                    ["python3", str(BUMP_SCRIPT), "--root", str(box), *args],
                    check=True,
                    capture_output=True,
                    text=True,
                ).stdout

            out = run_bump()
            self.assertIn("0.9.6 -> 0.10.0", out)
            self.assertIn('git commit -am "release v0.10.0" && git tag v0.10.0', out)
            self.assertIn('version = "0.10.0"', (box / "Cargo.toml").read_text(encoding="utf-8"))
            self.assertIn('version = "0.10.0"', (box / "Cargo.lock").read_text(encoding="utf-8"))

            self.assertIn("0.10.0 -> 0.10.1", run_bump("--level", "patch"))
            self.assertIn("0.10.1 -> 1.0.0", run_bump("--level", "major"))
            self.assertIn("1.0.0 -> 2.3.4", run_bump("--version", "v2.3.4"))
            self.assertIn('version = "2.3.4"', (box / "Cargo.lock").read_text(encoding="utf-8"))

    def test_bump_patches_workspace_lock_with_empty_cargo_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            box = Path(tmp) / "ws"
            empty_cargo_home = Path(tmp) / "cargo-home"
            empty_cargo_home.mkdir()
            (box / "crates/alpha/src").mkdir(parents=True)
            (box / "crates/beta/src").mkdir(parents=True)
            (box / "crates/alpha/src/lib.rs").write_text("", encoding="utf-8")
            (box / "crates/beta/src/lib.rs").write_text("", encoding="utf-8")
            (box / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["crates/alpha", "crates/beta"]\n\n'
                '[workspace.package]\nversion = "0.9.6"\nedition = "2021"\n',
                encoding="utf-8",
            )
            (box / "crates/alpha/Cargo.toml").write_text(
                '[package]\nname = "alpha"\nversion.workspace = true\n\n'
                '[dependencies]\nuncached-ext = "1.2.3"\n',
                encoding="utf-8",
            )
            (box / "crates/beta/Cargo.toml").write_text(
                '[package]\nname = "beta"\nversion.workspace = true\n',
                encoding="utf-8",
            )
            (box / "Cargo.lock").write_text(
                'version = 4\n\n'
                '[[package]]\nname = "alpha"\nversion = "0.9.6"\ndependencies = [\n "uncached-ext",\n]\n\n'
                '[[package]]\nname = "beta"\nversion = "0.9.6"\n\n'
                '[[package]]\nname = "uncached-ext"\nversion = "1.2.3"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n',
                encoding="utf-8",
            )

            env = {**os.environ, "CARGO_HOME": str(empty_cargo_home)}
            result = subprocess.run(
                ["python3", str(BUMP_SCRIPT), "--root", str(box)],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("0.9.6 -> 0.10.0", result.stdout)
            lock = (box / "Cargo.lock").read_text(encoding="utf-8")
            self.assertIn('name = "alpha"\nversion = "0.10.0"\n', lock)
            self.assertIn('name = "beta"\nversion = "0.10.0"\n', lock)
            self.assertIn('name = "uncached-ext"\nversion = "1.2.3"\n', lock)

    def test_makefile_exposes_standard_core_targets(self):
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        for target in ("build", "lint", "test", "test-e2e", "precommit", "bump", "clean", "clean-intermediates"):
            self.assertRegex(makefile, rf"(?m)^{re.escape(target)}:", f"missing make target {target}")


if __name__ == "__main__":
    unittest.main()
