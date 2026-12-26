"""Check the Rust and NSH toolchains before building the Panel."""

from pathlib import Path
import re
import shutil
import subprocess
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[2]


def read_toml(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


class NshVersionTests(unittest.TestCase):
    def test_build_instructions_match_the_pinned_toolchains(self):
        rust = read_toml(ROOT / "rust-toolchain.toml")["toolchain"]["channel"]
        packages = read_toml(ROOT / "Cargo.lock")["package"]
        nsh = next(p["version"] for p in packages if p["name"] == "nsh-core")
        for name in ("README.md", "README_CN.md"):
            with self.subTest(readme=name):
                text = (ROOT / name).read_text(encoding="utf-8")
                self.assertIn(f"Rust {rust}]", text)
                self.assertIn(f"NSH CLI {nsh}]", text)

    def test_platforms_panel_and_workflows_share_the_toolchain(self):
        lock = read_toml(ROOT / "Cargo.lock")
        packages = [p for p in lock["package"] if p["name"].startswith("nsh-")]
        version = next(p["version"] for p in packages if p["name"] == "nsh-core")
        for package in packages:
            with self.subTest(package=package["name"]):
                self.assertEqual(package["version"], version)
        for workflow in ("aleph-core-ci.yml", "aleph-app-release.yml"):
            with self.subTest(workflow=workflow):
                text = (ROOT / ".github/workflows" / workflow).read_text()
                self.assertEqual(re.findall(r"^\s*NSH_VERSION:\s*v(\S+)", text, re.M), [version])
        for folder in ("desktop/nsh-shell", "desktop/nsh-shell/packaged-panel", "interfaces/panel"):
            manifest = read_toml(ROOT / folder / "Cargo.toml")
            self.assertIn("nsh-core", manifest["dependencies"], folder)
            for section in (manifest, *manifest.get("target", {}).values()):
                for group in ("dependencies", "dev-dependencies", "build-dependencies"):
                    for name, spec in section.get(group, {}).items():
                        if name.startswith("nsh-"):
                            with self.subTest(folder=folder, package=name):
                                pin = spec if isinstance(spec, str) else spec.get("version")
                                self.assertEqual(pin, f"={version}")
        for package in packages:
            if "source" in package:
                continue
            with self.subTest(platform=package["name"]):
                vendor = ROOT / "vendor" / package["name"]
                self.assertEqual(read_toml(vendor / "Cargo.toml")["package"]["version"], version)
                entries = read_toml(vendor / "Cargo.lock")["package"]
                self.assertEqual({p["version"] for p in entries if p["name"].startswith("nsh-")}, {version})
        if cli := shutil.which("nsh"):
            with self.subTest(tool="nsh"):
                self.assertEqual(subprocess.check_output([cli, "--version"], text=True).split()[1], version)
