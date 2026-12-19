#!/usr/bin/env python3
"""static checks on .github/workflows/release.yml and release hygiene."""

import os
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/release.yml"
MISE_TOML = ROOT / "mise.toml"
BUILD_RS = ROOT / "build.rs"
MAKEFILE = ROOT / "Makefile"
BUMP_SCRIPT = ROOT / "scripts/bump.py"

SHA_USES = re.compile(r"^\s*-?\s*uses:\s*([^\s#]+)")
FULL_SHA = re.compile(r"^[^@]+@[0-9a-f]{40}$")
BAD_TAG_GLOB = re.compile(r"v\[0-9\]\+")
PINNED_RUST = re.compile(r'^\s*rust\s*=\s*"\d+\.\d+\.\d+"', re.MULTILINE)


class ReleaseWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text(encoding="utf-8")

    def test_exists_and_ascii(self):
        self.assertTrue(WORKFLOW.is_file())
        self.assertTrue(self.text.isascii(), "workflow must be ASCII only")

    def test_tag_glob_has_no_regex_plus(self):
        top = self.text.split("\njobs:", 1)[0]
        self.assertIsNone(
            BAD_TAG_GLOB.search(top),
            "github actions tag filters use glob syntax, not regex '+'",
        )
        self.assertIn("v[0-9]*.[0-9]*.[0-9]*", top)
        self.assertIn(r"^v[0-9]+\.[0-9]+\.[0-9]+$", self.text)

    def test_manifest_version_matches_tag(self):
        self.assertIn(
            "GITHUB_REF_NAME#v",
            self.text,
            "check job must verify Cargo.toml version == tag",
        )
        self.assertIn("Cargo.toml", self.text)

    def test_no_build_rs_version_override(self):
        self.assertFalse(
            BUILD_RS.exists(),
            "do not override CARGO_PKG_VERSION via build.rs git-describe",
        )

    def test_actions_pinned_to_full_sha(self):
        uses = [
            m.group(1)
            for line in self.text.splitlines()
            if (m := SHA_USES.match(line))
        ]
        self.assertTrue(uses, "expected at least one uses: step")
        for ref in uses:
            self.assertRegex(ref, FULL_SHA, f"action not pinned to 40-char sha: {ref}")

    def test_concurrency_and_least_privilege(self):
        self.assertIn("cancel-in-progress: false", self.text)
        # top-level permissions must be read-only (write belongs only on publish)
        top = self.text.split("\njobs:", 1)[0]
        self.assertIn("contents: read", top)
        self.assertNotIn("contents: write", top)
        self.assertIn("contents: write", self.text)
        self.assertIn("actions: read", self.text)

    def test_no_workflow_level_secrets(self):
        top = self.text.split("\njobs:", 1)[0]
        self.assertNotIn(
            "secrets.", top, "scope secrets to individual steps, not workflow env"
        )

    def test_mise_toolchain_pinned(self):
        self.assertTrue(MISE_TOML.is_file(), "mise.toml must pin rust toolchain")
        mise_text = MISE_TOML.read_text(encoding="utf-8")
        self.assertRegex(mise_text, PINNED_RUST, "mise.toml must pin exact rust version")
        self.assertIn('MISE_AUTO_INSTALL: "0"', self.text)
        self.assertIn("jdx/mise-action@", self.text)
        self.assertIn("install_args: rust", self.text)

    def test_uses_gh_release_and_checksums(self):
        self.assertNotIn("softprops/action-gh-release", self.text)
        self.assertIn("gh release create", self.text)
        self.assertIn("--verify-tag", self.text)
        self.assertIn("--clobber", self.text)
        self.assertIn("LC_ALL=C sha256sum", self.text)
        self.assertIn("SHA256SUMS", self.text)

    def test_cargo_build_locked_and_remapped(self):
        build_text = self.text + "\n" + MAKEFILE.read_text(encoding="utf-8")
        self.assertIn("--locked", build_text)
        self.assertIn("--remap-path-prefix", self.text)

    def test_bump_target_and_script(self):
        makefile_text = MAKEFILE.read_text(encoding="utf-8")
        self.assertIn("\nbump:", makefile_text, "Makefile must define a bump target")
        self.assertTrue(BUMP_SCRIPT.is_file(), "scripts/bump.py must exist")
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp) / "repo"
            empty_cargo_home = pathlib.Path(tmp) / "cargo_home"
            root.mkdir()
            empty_cargo_home.mkdir()
            env = {**os.environ, "CARGO_HOME": str(empty_cargo_home)}
            (root / "Cargo.toml").write_text(
                '[package]\nname = "hrns"\nversion = "0.3.2"\nedition = "2021"\n'
                '[workspace]\nmembers = ["hrns-core"]\n'
                '[dev-dependencies]\nassert_cmd = "2.2"\n',
                encoding="utf-8",
            )
            (root / "hrns-core").mkdir()
            (root / "hrns-core/Cargo.toml").write_text(
                '[package]\nname = "hrns-core"\nversion = "0.3.2"\nedition = "2021"\n',
                encoding="utf-8",
            )
            (root / "Cargo.lock").write_text(
                'version = 4\n\n'
                '[[package]]\nname = "assert_cmd"\nversion = "2.2.2"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                'checksum = "2aa3a22042e45de04255c7bf3626e239f450200fd0493c1e382263544b20aea6"\n\n'
                '[[package]]\nname = "hrns"\nversion = "0.3.2"\n'
                'dependencies = [\n "assert_cmd",\n "hrns-core",\n]\n\n'
                '[[package]]\nname = "hrns-core"\nversion = "0.3.2"\n',
                encoding="utf-8",
            )
            # default level is minor (patch resets to 0), even with an empty CARGO_HOME
            res = subprocess.run(
                [sys.executable, str(BUMP_SCRIPT), "--root", str(root)],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn('version = "0.4.0"', (root / "Cargo.toml").read_text(encoding="utf-8"))
            self.assertIn(
                'version = "0.4.0"',
                (root / "hrns-core/Cargo.toml").read_text(encoding="utf-8"),
            )
            lock_text = (root / "Cargo.lock").read_text(encoding="utf-8")
            self.assertIn('name = "hrns"\nversion = "0.4.0"', lock_text)
            self.assertIn('name = "hrns-core"\nversion = "0.4.0"', lock_text)
            self.assertIn('name = "assert_cmd"\nversion = "2.2.2"', lock_text)
            self.assertIn("git tag v0.4.0", res.stdout)
            # patch bump
            subprocess.run(
                [sys.executable, str(BUMP_SCRIPT), "--root", str(root), "--level", "patch"],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn('version = "0.4.1"', (root / "Cargo.toml").read_text(encoding="utf-8"))
            self.assertIn(
                'name = "hrns"\nversion = "0.4.1"',
                (root / "Cargo.lock").read_text(encoding="utf-8"),
            )
            # major bump
            subprocess.run(
                [sys.executable, str(BUMP_SCRIPT), "--root", str(root), "--level", "major"],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn('version = "1.0.0"', (root / "Cargo.toml").read_text(encoding="utf-8"))
            # explicit version
            subprocess.run(
                [sys.executable, str(BUMP_SCRIPT), "--root", str(root), "--version", "2.3.4"],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertIn('version = "2.3.4"', (root / "Cargo.toml").read_text(encoding="utf-8"))
            self.assertIn(
                'version = "2.3.4"',
                (root / "hrns-core/Cargo.toml").read_text(encoding="utf-8"),
            )
            self.assertIn(
                'name = "hrns-core"\nversion = "2.3.4"',
                (root / "Cargo.lock").read_text(encoding="utf-8"),
            )


if __name__ == "__main__":
    unittest.main()
