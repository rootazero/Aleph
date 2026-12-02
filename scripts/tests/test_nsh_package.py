"""Packages the app with scripts/nsh_package.sh and checks what ships.

The macOS integration tests inspect the signed bundle and archive. The
Windows regression uses stub tools to exercise installer replacement.
"""

import hashlib
import json
import os
import platform
import plistlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "nsh_package.sh"
MANIFEST_SCRIPT = ROOT / "scripts" / "nsh_update_manifest.sh"
VERSION = (ROOT / "VERSION").read_text().strip()


def tiny_executable(path: Path) -> None:
    """Build a native stand-in for a release executable."""
    subprocess.run(
        ["cc", "-x", "c", "-", "-o", str(path)],
        input=b"int main(void) { return 0; }\n",
        check=True,
    )


@unittest.skipUnless(sys.platform in ("darwin", "linux"), "requires the Unix installer")
class StandaloneStaging(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "linux", "requires native ELF stripping")
    def test_linux_release_stages_stripped_gateway_without_changing_cargo_output(self):
        with tempfile.TemporaryDirectory(prefix="aleph-compact-") as work:
            server = Path(work) / "aleph-server"
            tiny_executable(server)
            original_bytes = server.read_bytes()
            staged = Path(subprocess.check_output(
                ["bash", "-euo", "pipefail", "-c", '''
                    source "$1"
                    release_server_path linux "$2"
                ''', "release-server", str(ROOT / "scripts" / "build_release_binaries.sh"),
                 str(server)], text=True,
            ).strip())
            self.assertNotEqual(staged, server)
            self.assertEqual(server.read_bytes(), original_bytes)
            self.assertLess(staged.stat().st_size, len(original_bytes))
            subprocess.run([staged], check=True)

    def test_provider_downloads_do_not_collide_with_staging_directories(self):
        with tempfile.TemporaryDirectory(prefix="aleph-install-") as work:
            dest = Path(work) / "installed"
            dest.mkdir()
            for kind in ("webhook", "graph", "feishu", "browser", "skills", "subagents", "voice"):
                downloaded = Path(work) / kind
                downloaded.write_text(kind)
                subprocess.run(
                    ["bash", "-euo", "pipefail", "-c", '''
                        source "$1"
                        digest="$(sha256_file "$4")"
                        stage_provider "$2" "$3" "$4" macos-aarch64 "$5" 1 "$digest" "$6"
                        select_provider "$2" "$3" "$6"
                    ''', "stage-provider", str(ROOT / "scripts" / "install.sh"),
                     str(dest), work, str(downloaded), VERSION, kind],
                    check=True,
                )
                provider = dest / "aleph-providers" / kind
                self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
                self.assertEqual((provider / VERSION / f"aleph-{kind}-provider").read_text(), kind)

    def test_installer_accepts_legacy_manifests_and_rejects_corrupt_sandbox(self):
        triple = {
            ("Darwin", "arm64"): "aarch64-apple-darwin",
            ("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
        }.get((platform.system(), platform.machine()))
        if triple is None:
            self.skipTest("requires a supported Unix release platform")
        with tempfile.TemporaryDirectory(prefix="aleph-standalone-") as directory:
            root = Path(directory).resolve()
            assets = root / "assets"
            assets.mkdir()
            kinds = ("terminal", "webhook", "graph", "sandbox")
            for count in (2, 3, 4):
                revision = f"26.9.{count}"
                metadata = [revision + " 1" * count]
                for name in ("aleph-server", *(f"aleph-{kind}-provider" for kind in kinds[:count])):
                    asset = f"{name}-{triple}"
                    content = f"{revision} {name}\n"
                    (assets / asset).write_text(content)
                    metadata.append(f"{hashlib.sha256(content.encode()).hexdigest()} {asset}")
                (assets / f"aleph-checksums-{triple}.txt").write_text("\n".join(metadata) + "\n")
                destination = root / f"install-{count}"
                argv = ["bash", "-euo", "pipefail", "-c", '''
                    source "$1"
                    curl() { cp -- "$ALEPH_QA_ASSETS/${2##*/}" "$4"; }
                    install_main
                ''', "install-fixture", str(ROOT / "scripts" / "install.sh")]
                env = {
                    **os.environ,
                    "ALEPH_QA_ASSETS": str(assets),
                    "ALEPH_INSTALL_DIR": str(destination),
                    "ALEPH_VERSION": f"v{revision}",
                    "ALEPH_AUTOSTART": "0",
                }
                subprocess.run(argv, env=env, check=True, capture_output=True)
                providers = destination / "aleph-providers"
                self.assertEqual({p.name for p in providers.iterdir()}, set(kinds[:count]))
                for kind in kinds[:count]:
                    path = providers / kind
                    self.assertEqual((path / "default-revision").read_text().strip(), revision)
                    self.assertEqual((path / revision / f"aleph-{kind}-provider").read_text(),
                                     f"{revision} aleph-{kind}-provider\n")
                if count == len(kinds):
                    (assets / f"aleph-sandbox-provider-{triple}").write_text("bad digest\n")
                    result = subprocess.run(argv, env=env, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("sandbox SHA-256 mismatch", result.stderr)
                    self.assertEqual((providers / "sandbox" / "default-revision").read_text().strip(), revision)
                    self.assertEqual((destination / "aleph-server").read_text(), f"{revision} aleph-server\n")


@unittest.skipUnless(shutil.which("bash") and shutil.which("cargo") and shutil.which("node"),
                     "requires Bash, Cargo metadata and Node")
class SandboxStaging(unittest.TestCase):
    def test_local_stage_selects_the_digest_and_preserves_the_previous_revision(self):
        with tempfile.TemporaryDirectory(prefix="aleph-sandbox-stage-") as work:
            target = Path(work)
            profile = target / "debug"
            profile.mkdir()
            suffix = ".exe" if sys.platform == "win32" else ""
            executable = profile / f"aleph-sandbox-provider{suffix}"
            install = profile / "aleph-providers" / "sandbox"
            for payload in (b"first sandbox artifact", b"second sandbox artifact"):
                executable.write_bytes(payload)
                digest = hashlib.sha256(payload).hexdigest()
                revision = f"dev-{digest}"
                result = subprocess.run(
                    ["bash", (ROOT / "scripts" / "stage_dev_provider.sh").as_posix(),
                     "debug", "sandbox"],
                    cwd=ROOT, env={**os.environ, "CARGO_TARGET_DIR": target.as_posix()},
                    capture_output=True, text=True, check=False,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual((install / "default-revision").read_text().strip(), revision)
                manifest = json.loads((install / revision / "manifest.json").read_text())
                self.assertEqual(manifest["revision"], revision)
                self.assertEqual(manifest["sha256"], digest)
                self.assertEqual((install / revision / executable.name).read_bytes(), payload)
            self.assertEqual(sum(path.is_dir() for path in install.iterdir()), 2)

    def test_release_stage_rejects_invalid_revision_and_digest(self):
        with tempfile.TemporaryDirectory(prefix="aleph-sandbox-invalid-") as work:
            root = Path(work)
            install = root / "install"
            install.mkdir()
            artifact = root / "sandbox-provider"
            payload = b"sandbox release fixture"
            artifact.write_bytes(payload)
            digest = hashlib.sha256(payload).hexdigest()
            platform, suffix = ("windows-x86_64", ".exe") if sys.platform == "win32" else ("linux-x86_64", "")
            script = '''
                source "$1"
                stage_provider "$2" "$3" "$4" "$7" "$5" 1 "$6" sandbox
                select_provider "$2" "$3" sandbox
            '''
            stages = (
                (VERSION, digest, None),
                ("../untrusted", digest, "invalid release revision"),
                ("99.0.0", "0" * 64, "provider SHA-256 mismatch"),
            )
            for index, (revision, checksum, error) in enumerate(stages):
                with self.subTest(revision=revision, error=error):
                    stage = root / f"stage-{index}"
                    stage.mkdir()
                    result = subprocess.run(
                        ["bash", "-euo", "pipefail", "-c", script, "stage-sandbox-fixture",
                         (ROOT / "scripts" / "install.sh").as_posix(), install.as_posix(),
                         stage.as_posix(), artifact.as_posix(), revision, checksum, platform],
                        capture_output=True, text=True, check=False,
                    )
                    if error is None:
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    else:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(error, result.stderr)
                    sandbox = install / "aleph-providers" / "sandbox"
                    self.assertEqual((sandbox / "default-revision").read_text().strip(), VERSION)
                    installed = sandbox / VERSION / f"aleph-sandbox-provider{suffix}"
                    self.assertEqual(installed.read_bytes(), payload)

    def test_package_rejects_a_missing_sandbox_artifact_before_creating_output(self):
        with tempfile.TemporaryDirectory(prefix="aleph-sandbox-missing-") as work:
            root = Path(work)
            out = root / "output"
            args = ["bash", SCRIPT.as_posix(), "--target", "linux", "--out", out.as_posix()]
            for option in ("server", "provider", "computer-use-provider", "webhook-provider",
                           "graph-provider", "a2a-provider", "feishu-provider", "browser-provider",
                           "skills-provider", "subagents-provider", "voice-provider"):
                artifact = root / option
                artifact.write_bytes(b"fixture")
                args.extend((f"--{option}", artifact.as_posix()))
            result = subprocess.run(
                [*args, "--sandbox-provider", (root / "missing-provider").as_posix()],
                cwd=ROOT, capture_output=True, text=True, check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("aleph-sandbox-provider not found", result.stderr)
            self.assertFalse(out.exists())


    def test_declared_provider_metadata_is_required(self):
        triples = {("Darwin", "arm64"): "aarch64-apple-darwin",
                   ("Linux", "x86_64"): "x86_64-unknown-linux-gnu"}
        triple = triples.get((platform.system(), platform.machine()))
        if triple is None:
            self.skipTest("platform unsupported by standalone installer")
        with tempfile.TemporaryDirectory(prefix="aleph-install-") as work:
            root = Path(work)
            assets = root / "assets"
            assets.mkdir()
            bin_dir = root / "bin"
            bin_dir.mkdir()
            curl = bin_dir / "curl"
            curl.write_text('#!/bin/bash\nset -eu\ncp "$ALEPH_TEST_ASSETS/${2##*/}" "$4"\n')
            curl.chmod(0o755)
            checksum = assets / f"aleph-checksums-{triple}.txt"
            entries = []
            for name in ("aleph-server", "aleph-terminal-provider", "aleph-computer-use-provider",
                         "aleph-webhook-provider", "aleph-graph-provider", "aleph-a2a-provider",
                         "aleph-feishu-provider", "aleph-browser-provider", "aleph-skills-provider",
                         "aleph-voice-provider"):
                filename = f"{name}-{triple}"
                contents = name.encode()
                (assets / filename).write_bytes(contents)
                entries.append(f"{hashlib.sha256(contents).hexdigest()} {filename}")

            helper_entry = []
            if triple == "aarch64-apple-darwin":
                filename = f"aleph-bridge-{triple}"
                payload = b"signed helper fixture"
                (assets / filename).write_bytes(payload)
                helper_entry = [f"{hashlib.sha256(payload).hexdigest()} {filename}"]

            def install(dest, protocols, checksums, expected):
                checksums = [*checksums, *helper_entry]
                checksum.write_text(f"{VERSION}{' 4' * protocols}\n" + "\n".join(checksums) + "\n")
                result = subprocess.run(
                    ["bash", str(ROOT / "scripts" / "install.sh")], capture_output=True, text=True,
                    env={**os.environ, "PATH": str(bin_dir) + os.pathsep + os.environ["PATH"],
                         "ALEPH_TEST_ASSETS": str(assets), "ALEPH_VERSION": f"v{VERSION}",
                         "ALEPH_INSTALL_DIR": str(dest), "ALEPH_AUTOSTART": "0"},
                )
                self.assertEqual(result.returncode, expected, result.stderr)

            install(root / "legacy", 3, entries[:4], 0)
            install(root / "graph", 4, entries[:5], 0)
            install(root / "a2a", 5, entries[:6], 0)
            dest = root / "current"
            install(dest, 6, entries[:7], 0)
            self.assertFalse((dest / "aleph-providers" / "a2a" / "default-revision").exists())
            install(dest, 6, entries[:6], 1)
            install(dest, 5, entries[:7], 1)
            feishu = assets / f"aleph-feishu-provider-{triple}"
            feishu.write_text("tampered")
            install(dest, 6, entries[:7], 1)
            feishu.write_text("aleph-feishu-provider")
            install(dest, 9, entries, 0)
            install(dest, 9, entries[:-1], 1)
            (assets / f"aleph-voice-provider-{triple}").write_text("tampered")
            install(dest, 9, entries, 1)
            for kind in ("feishu", "voice"):
                provider = dest / "aleph-providers" / kind
                self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
                self.assertEqual((provider / VERSION / f"aleph-{kind}-provider").read_text(),
                                 f"aleph-{kind}-provider")


@unittest.skipIf(sys.platform == "win32", "the fixture supplies Unix executable stubs")
class WindowsInstaller(unittest.TestCase):
    def test_only_rebuilt_installer_is_left_at_the_release_path(self):
        with tempfile.TemporaryDirectory(prefix="aleph-inno-") as work:
            root = Path(work)
            tools = root / "tools"
            tools.mkdir()
            system = root / "System32"
            system.mkdir()
            out = root / "release output"
            server = root / "aleph-server.exe"
            server.write_text("server")
            for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "subagents", "sandbox", "voice"):
                (root / f"aleph-{kind}-provider.exe").write_text(kind)
            stubs = {
                tools / "nsh": 'out=${@: -1}\nmkdir -p "$out/Aleph"\ntouch "$out/Aleph.iss"\necho stale > "$out/Aleph-setup.exe"',
                tools / "cygpath": 'printf "%s\\n" "$2"',
                system / "tar.exe": 'test -f Aleph/aleph-server.exe',
                tools / "ISCC.exe": '\n'.join([
                    'test "$MSYS2_ARG_CONV_EXCL" = /O',
                    'test "$1" = "/O$PWD"',
                    'test "$2" = Aleph.iss',
                    'test ! -e Aleph-setup.exe',
                    'cp Aleph/aleph-server.exe Aleph-setup.exe',
                ]),
            }
            for path, script in stubs.items():
                path.write_text(f"#!/usr/bin/env bash\nset -eu\n{script}\n")
                path.chmod(0o755)
            result = subprocess.run(
                ["bash", str(SCRIPT), "--target", "windows", "--out", str(out),
                 "--server", str(server),
                 "--provider", str(root / "aleph-terminal-provider.exe"),
                 "--computer-use-provider", str(root / "aleph-computer-use-provider.exe"),
                 "--webhook-provider", str(root / "aleph-webhook-provider.exe"),
                 "--graph-provider", str(root / "aleph-graph-provider.exe"),
                 "--a2a-provider", str(root / "aleph-a2a-provider.exe"),
                 "--feishu-provider", str(root / "aleph-feishu-provider.exe"),
                 "--browser-provider", str(root / "aleph-browser-provider.exe"),
                 "--skills-provider", str(root / "aleph-skills-provider.exe"),
                 "--subagents-provider", str(root / "aleph-subagents-provider.exe"),
                 "--sandbox-provider", str(root / "aleph-sandbox-provider.exe"),
                 "--voice-provider", str(root / "aleph-voice-provider.exe")],
                env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                     "SYSTEMROOT": str(root)},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual((out / "Aleph-setup.exe").read_bytes(), server.read_bytes())
            bundled = out / "Aleph" / "aleph-providers" / "a2a" / VERSION
            self.assertEqual((bundled / "aleph-a2a-provider.exe").read_bytes(), b"a2a")
            for kind in ("browser", "skills", "subagents", "voice"):
                provider = out / "Aleph" / "aleph-providers" / kind
                self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
                self.assertEqual((provider / VERSION / f"aleph-{kind}-provider.exe").read_text(), kind)
            sandbox = out / "Aleph" / "aleph-providers" / "sandbox"
            self.assertEqual((sandbox / "default-revision").read_text().strip(), VERSION)
            executable = sandbox / VERSION / "aleph-sandbox-provider.exe"
            manifest = json.loads((executable.parent / "manifest.json").read_text())
            self.assertEqual(manifest["sha256"], hashlib.sha256(executable.read_bytes()).hexdigest())


@unittest.skipUnless(sys.platform == "darwin", "the macOS package is checked on macOS")
class MacosPackage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.work = tempfile.TemporaryDirectory(prefix="aleph-nsh-package-")
        work = Path(cls.work.name)
        cls.out = work / "out"
        server = work / "aleph-server"
        bridge = work / "AlephBridge"
        tiny_executable(server)
        tiny_executable(bridge)
        for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "subagents", "sandbox", "voice"):
            tiny_executable(work / f"aleph-{kind}-provider")
        cls.result = subprocess.run(
            [
                "bash", str(SCRIPT), "--target", "macos", "--out", str(cls.out),
                "--server", str(server), "--bridge", str(bridge),
                "--provider", str(work / "aleph-terminal-provider"),
                "--computer-use-provider", str(work / "aleph-computer-use-provider"),
                "--webhook-provider", str(work / "aleph-webhook-provider"),
                "--graph-provider", str(work / "aleph-graph-provider"),
                "--a2a-provider", str(work / "aleph-a2a-provider"),
                "--feishu-provider", str(work / "aleph-feishu-provider"),
                "--browser-provider", str(work / "aleph-browser-provider"),
                "--skills-provider", str(work / "aleph-skills-provider"),
                "--subagents-provider", str(work / "aleph-subagents-provider"),
                "--sandbox-provider", str(work / "aleph-sandbox-provider"),
                "--voice-provider", str(work / "aleph-voice-provider"),
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )

    @classmethod
    def tearDownClass(cls):
        cls.work.cleanup()

    def setUp(self):
        self.assertEqual(self.result.returncode, 0, self.result.stdout + self.result.stderr)
        self.app = self.out / "Aleph.app"

    def test_bundle_carries_the_executable_helpers(self):
        # aleph-server finds AlephBridge beside its own executable.
        for helper in ("aleph-server", "AlephBridge"):
            path = self.app / "Contents" / "MacOS" / helper
            self.assertTrue(path.is_file(), helper)
            self.assertTrue(os.access(path, os.X_OK), helper)

    def test_bundle_carries_the_signed_companions(self):
        with tarfile.open(self.archive()) as archive:
            for kind in ("graph", "browser", "skills", "subagents", "sandbox", "voice"):
                root = self.app / "Contents" / "Resources" / "aleph-providers" / kind
                self.assertEqual((root / "default-revision").read_text().strip(), VERSION)
                executable = root / VERSION / f"aleph-{kind}-provider"
                subprocess.run(["codesign", "--verify", "--strict", str(executable)], check=True)
                self.assertIn(executable.relative_to(self.app.parent).as_posix(), archive.getnames())

    def test_bundle_carries_the_release_paired_signed_a2a_companion(self):
        root = self.app / "Contents/Resources/aleph-providers/a2a"
        self.assertFalse((root / "default-revision").exists())
        executable = root / VERSION / "aleph-a2a-provider"
        manifest = json.loads((executable.parent / "manifest.json").read_text())
        self.assertEqual(manifest["revision"], VERSION)
        self.assertEqual(manifest["sha256"], hashlib.sha256(executable.read_bytes()).hexdigest())
        subprocess.run(["codesign", "--verify", "--strict", str(executable)], check=True)
        with tarfile.open(self.archive()) as archive:
            self.assertIn(executable.relative_to(self.app.parent).as_posix(), archive.getnames())

    def test_bundle_carries_the_signed_feishu_companion(self):
        root = self.app / "Contents/Resources/aleph-providers/feishu"
        self.assertEqual((root / "default-revision").read_text().strip(), VERSION)
        executable = root / VERSION / "aleph-feishu-provider"
        subprocess.run(["codesign", "--verify", "--strict", str(executable)], check=True)

        with tarfile.open(self.archive()) as archive:
            self.assertIn(executable.relative_to(self.app.parent).as_posix(), archive.getnames())

    def test_bundle_carries_signed_graph_and_sandbox_companions(self):
        with tarfile.open(self.archive()) as archive:
            entries = set(archive.getnames())
        for kind in ("graph", "sandbox"):
            with self.subTest(kind=kind):
                root = self.app / "Contents/Resources/aleph-providers" / kind
                self.assertEqual((root / "default-revision").read_text().strip(), VERSION)
                executable = root / VERSION / f"aleph-{kind}-provider"
                subprocess.run(["codesign", "--verify", "--strict", str(executable)], check=True)
                manifest = json.loads((executable.parent / "manifest.json").read_text())
                self.assertEqual(manifest["sha256"], hashlib.sha256(executable.read_bytes()).hexdigest())
                self.assertIn(executable.relative_to(self.app.parent).as_posix(), entries)

    def test_bundle_carries_the_app_and_tray_icons(self):
        contents = self.app / "Contents"
        with (contents / "Info.plist").open("rb") as info:
            icon_name = plistlib.load(info)["CFBundleIconFile"]
        if not icon_name.endswith(".icns"):
            icon_name += ".icns"
        self.assertTrue((contents / "Resources" / icon_name).is_file())
        tray = contents / "Resources/nsh/assets/@aleph-nsh-shell/aleph-tray.png"
        self.assertEqual(
            tray.read_bytes(),
            (ROOT / "desktop/nsh-shell/assets/aleph-tray.png").read_bytes(),
        )

    def test_bundle_signature_verifies(self):
        verify = subprocess.run(
            ["codesign", "--verify", "--deep", "--strict", str(self.app)],
            capture_output=True,
            text=True,
        )
        self.assertEqual(verify.returncode, 0, verify.stderr)

    def archive(self) -> Path:
        machine = os.uname().machine
        arch = "aarch64" if machine == "arm64" else machine
        return self.out / f"Aleph-{VERSION}-macos-{arch}.tar.gz"

    def test_archive_holds_the_server_and_no_appledouble_files(self):
        with tarfile.open(self.archive()) as tar:
            names = tar.getnames()
        self.assertIn("Aleph.app/Contents/MacOS/aleph-server", names)
        self.assertIn("Aleph.app/Contents/MacOS/AlephBridge", names)
        self.assertFalse([name for name in names if Path(name).name.startswith("._")])

    def test_microphone_is_declared(self):
        plist = (self.app / "Contents" / "Info.plist").read_text()
        self.assertIn("NSMicrophoneUsageDescription", plist)
        entitlements = subprocess.run(
            ["codesign", "-d", "--entitlements", "-", "--xml", str(self.app)],
            capture_output=True,
            text=True,
        )
        self.assertIn("com.apple.security.device.audio-input", entitlements.stdout)

    def test_package_carries_the_update_configuration(self):
        config = self.app / "Contents" / "Resources" / "nsh" / "assets" / "nsh-updater.json"
        nsh_json = json.loads((ROOT / "desktop" / "nsh-shell" / "nsh.json").read_text())
        text = config.read_text()
        self.assertIn(nsh_json["updater"]["url"], text)
        self.assertIn(nsh_json["updater"]["publicKey"], text)

    @unittest.skipUnless(
        os.environ.get("ALEPH_UPDATE_KEY_FILE"),
        "set ALEPH_UPDATE_KEY_FILE to the update key's .secret: nsh signs only with "
        "the key of nsh.json's updater.publicKey",
    )
    def test_manifest_is_aleph_update_json_with_its_signature(self):
        with tempfile.TemporaryDirectory(prefix="aleph-nsh-manifest-") as work:
            out = Path(work) / "release"
            result = subprocess.run(
                ["bash", str(MANIFEST_SCRIPT), "--out", str(out),
                 "--key", os.environ["ALEPH_UPDATE_KEY_FILE"], str(self.archive())],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue((out / "aleph-update.json").is_file())
            self.assertTrue((out / "latest.json.sig").is_file())
            self.assertFalse((out / "latest.json").exists())
            manifest = (out / "aleph-update.json").read_text()
            self.assertIn(VERSION, manifest)
            self.assertIn(self.archive().name, manifest)


if __name__ == "__main__":
    unittest.main()
