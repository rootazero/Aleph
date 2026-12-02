"""Packages the app with scripts/nsh_package.sh and checks what ships.

The macOS integration tests inspect the signed bundle and archive. The
Windows regression uses stub tools to exercise installer replacement.
"""

import base64
import hashlib
import io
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


def openssl_pkeyutl_supports_rawin():
    openssl = shutil.which("openssl")
    if not openssl:
        return False
    help_result = subprocess.run([openssl, "pkeyutl", "-help"], capture_output=True, text=True)
    return "-rawin" in help_result.stdout + help_result.stderr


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
            for kind in ("webhook", "graph", "feishu", "browser", "skills", "mcp"):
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
                if kind == "mcp":
                    manifest = json.loads((provider / VERSION / "manifest.json").read_text())
                    self.assertEqual(manifest["protocol"], 1)
                    self.assertEqual(manifest["sha256"], hashlib.sha256(kind.encode()).hexdigest())


    def test_feishu_metadata_is_required_when_declared(self):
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
            curl.write_text("""#!/bin/bash
set -eu
if [[ "$*" == *"/releases/latest"* ]]; then
    printf 'https://github.com/rootazero/Aleph/releases/tag/v%s' "$ALEPH_TEST_REVISION"
elif [[ "$*" == *api.github.com* ]]; then
    if [[ "${ALEPH_TEST_TAG_ERROR:-0}" == 1 ]]; then exit 22; fi
    output=""
    while (($#)); do
        if [[ "$1" == -o ]]; then output="$2"; break; fi
        shift
    done
    status="${ALEPH_TEST_TAG_STATUS:-200}"
    if [[ "$status" == 200 ]]; then
        printf '{"ref": "%s"}\\n' "${ALEPH_TEST_TAG_REF:-refs/tags/$ALEPH_VERSION}" > "$output"
    fi
    printf '%s' "$status"
elif [[ "$*" == *raw.githubusercontent.com* ]]; then
    [[ "${!#}" == "https://raw.githubusercontent.com/rootazero/Aleph/refs/tags/$ALEPH_VERSION/crates/aleph-mcp-provider-ipc/src/lib.rs" ]] || exit 22
    if [[ "${ALEPH_TEST_SOURCE_ERROR:-0}" == 1 ]]; then exit 22; fi
    output=""
    while (($#)); do
        if [[ "$1" == -o ]]; then output="$2"; break; fi
        shift
    done
    status="${ALEPH_TEST_SOURCE_STATUS:-200}"
    if [[ "$status" == 200 ]]; then
        printf '%s\n' 'pub const PROTOCOL_VERSION: u16 = 1;' 'pub const PROVIDER_ID: &str = "aleph-mcp-provider";' > "$output"
    fi
    printf '%s' "$status"
else
    cp "$ALEPH_TEST_ASSETS/${2##*/}" "$4"
fi
""")
            curl.chmod(0o755)
            checksum = assets / f"aleph-checksums-{triple}.txt"
            entries = []
            for name in ("aleph-server", "aleph-terminal-provider", "aleph-computer-use-provider",
                         "aleph-webhook-provider", "aleph-graph-provider", "aleph-a2a-provider",
                         "aleph-feishu-provider", "aleph-browser-provider", "aleph-skills-provider", "aleph-mcp-provider"):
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

            def install(dest, protocols, checksums, expected, revision=VERSION, source_status="200", source_error="0", tag=None, message=None, tag_status="200", tag_error="0", tag_ref=None):
                checksums = [*checksums, *helper_entry]
                checksum.write_text(f"{revision}{' 4' * protocols}\n" + "\n".join(checksums) + "\n")
                release_tag = tag if tag is not None else f"v{revision}"
                result = subprocess.run(
                    ["bash", str(ROOT / "scripts" / "install.sh")], capture_output=True, text=True,
                    env={**os.environ, "PATH": str(bin_dir) + os.pathsep + os.environ["PATH"],
                         "ALEPH_TEST_ASSETS": str(assets), "ALEPH_TEST_REVISION": revision,
                         "ALEPH_TEST_SOURCE_STATUS": source_status, "ALEPH_TEST_SOURCE_ERROR": source_error,
                         "ALEPH_TEST_TAG_STATUS": tag_status, "ALEPH_TEST_TAG_ERROR": tag_error,
                         "ALEPH_TEST_TAG_REF": tag_ref or "", "ALEPH_VERSION": release_tag, "ALEPH_INSTALL_DIR": str(dest),
                         "ALEPH_AUTOSTART": "0"},
                )
                self.assertEqual(result.returncode, expected, result.stderr)
                if message:
                    self.assertIn(message, result.stderr)
                return result

            dest = root / "current"
            install(dest, 9, entries, 0)
            self.assertFalse((dest / "aleph-providers" / "a2a" / "default-revision").exists())
            # v9 metadata may not omit the MCP checksum while retaining its protocol.
            install(dest, 9, entries[:-1], 1, message="invalid companion checksum entry")
            # A pinned release with MCP IPC source cannot omit both metadata entries.
            install(dest, 8, entries[:-1], 1, message="has MCP source but omits its checksum entry")
            # The latest channel always requires MCP, even if the source probe would be unavailable.
            install(dest, 8, entries[:-1], 1, tag="latest", source_error="1",
                    message="latest release metadata is missing the MCP checksum entry")
            # A concrete pinned tag is legacy only when the authoritative IPC path returns 404.
            legacy_revision = "0.1.0"
            legacy_dest = root / "legacy"
            install(legacy_dest, 8, entries[:-1], 0, revision=legacy_revision, source_status="404")
            self.assertFalse((legacy_dest / "aleph-providers" / "mcp" / "default-revision").exists())
            # A nonexistent or unverifiable pin cannot be inferred to be legacy from a source 404.
            install(root / "unknown-tag", 8, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_status="404", message="could not verify exact GitHub tag")
            install(root / "unverifiable-tag", 8, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_status="503", message="could not verify exact GitHub tag")
            install(root / "wrong-tag-ref", 8, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_ref="refs/tags/v0.3.0", message="did not confirm exact tag refs/tags/v0.2.0")
            install(root / "tag-network-error", 8, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_error="1", message="could not verify exact GitHub tag")
            # Transport errors cannot be mistaken for evidence that the pin predates MCP.
            install(root / "source-error", 8, entries[:-1], 1, revision=legacy_revision, source_error="1",
                    message="could not inspect MCP IPC source at pinned release")
            install(dest, 6, entries, 1)
            (assets / f"aleph-feishu-provider-{triple}").write_text("tampered")
            install(dest, 9, entries, 1)
            provider = dest / "aleph-providers" / "feishu"
            self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
            self.assertEqual((provider / VERSION / "aleph-feishu-provider").read_text(),
                             "aleph-feishu-provider")


class ReleaseInstallVerification(unittest.TestCase):
    triple = "x86_64-unknown-linux-gnu"
    platform = "linux-x86_64"
    revision = "9.8.7"
    kinds = ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "mcp")

    def fixture(self, root, kinds):
        from qa.terminal.release_install import verify

        installation = root / "Aleph"
        assets = root / "assets"
        root.mkdir(parents=True, exist_ok=True)
        installation.mkdir()
        assets.mkdir()
        server = b"release server fixture"
        (installation / "aleph-server").write_bytes(server)
        (assets / f"aleph-server-{self.triple}").write_bytes(server)
        entries = [f"{hashlib.sha256(server).hexdigest()} aleph-server-{self.triple}"]
        for kind in kinds:
            executable = f"aleph-{kind}-provider"
            contents = f"{kind} fixture".encode()
            asset = f"{executable}-{self.triple}"
            (assets / asset).write_bytes(contents)
            provider = installation / "aleph-providers" / kind
            version_dir = provider / self.revision
            version_dir.mkdir(parents=True)
            (version_dir / executable).write_bytes(contents)
            if kind != "a2a":
                (provider / "default-revision").write_text(self.revision)
            digest = hashlib.sha256(contents).hexdigest()
            (version_dir / "manifest.json").write_text(json.dumps({
                "revision": self.revision, "platform": self.platform, "protocol": 1, "sha256": digest,
            }))
            entries.append(f"{digest} {asset}")
        metadata = f"{self.revision}{' 1' * len(kinds)}\n" + "\n".join(entries) + "\n"
        (assets / f"aleph-checksums-{self.triple}.txt").write_text(metadata)
        return verify, installation, assets

    def test_v8_legacy_and_v9_mcp_release_fixtures_verify(self):
        with tempfile.TemporaryDirectory(prefix="aleph-release-verify-") as work:
            root = Path(work)
            verify, installation, assets = self.fixture(root / "v8", self.kinds[:-1])
            verify(installation, assets, self.triple)
            verify, installation, assets = self.fixture(root / "v9", self.kinds)
            verify(installation, assets, self.triple)

    def test_v9_missing_mcp_asset_or_checksum_entry_is_rejected(self):
        with tempfile.TemporaryDirectory(prefix="aleph-release-mcp-missing-") as work:
            verify, installation, assets = self.fixture(Path(work), self.kinds)
            (assets / f"aleph-mcp-provider-{self.triple}").unlink()
            with self.assertRaisesRegex(ValueError, "Invalid release asset or digest for aleph-mcp-provider"):
                verify(installation, assets, self.triple)
            checksum = assets / f"aleph-checksums-{self.triple}.txt"
            lines = checksum.read_text().splitlines()
            lines.pop()
            checksum.write_text("\n".join(lines) + "\n")
            with self.assertRaisesRegex(ValueError, "Missing or unexpected provider metadata"):
                verify(installation, assets, self.triple)


@unittest.skipUnless(shutil.which("nsh") and openssl_pkeyutl_supports_rawin(),
                     "requires NSH and OpenSSL pkeyutl with -rawin for fixture signature verification")
class ReleaseManifestSelection(unittest.TestCase):
    def test_signed_manifest_selects_the_mcp_bundle_by_exact_archive_digest(self):
        with tempfile.TemporaryDirectory(prefix="aleph-mcp-manifest-") as work:
            root = Path(work)
            repo = root / "repo"
            out = root / "release"
            key_dir = root / "keys"
            (repo / "scripts").mkdir(parents=True)
            (repo / "desktop/nsh-shell").mkdir(parents=True)
            key_dir.mkdir()
            out.mkdir()
            app = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_text())
            subprocess.run(["nsh", "keygen", str(key_dir / "fixture-update")], check=True, capture_output=True)
            public_key = key_dir / "fixture-update.pub"
            app["updater"]["publicKey"] = public_key.read_text().strip()
            (repo / "desktop/nsh-shell/nsh.json").write_text(json.dumps(app))
            script = repo / "scripts/nsh_update_manifest.sh"
            shutil.copy2(MANIFEST_SCRIPT, script)

            archive = root / f"Aleph-{VERSION}-linux-x86_64.tar.gz"
            with tarfile.open(archive, "w:gz") as bundle:
                for name, contents in (
                    (f"Aleph/aleph-providers/mcp/{VERSION}/aleph-mcp-provider", b"mcp executable"),
                    (f"Aleph/aleph-providers/mcp/{VERSION}/manifest.json", b'{"protocol":1}'),
                ):
                    info = tarfile.TarInfo(name)
                    info.size = len(contents)
                    bundle.addfile(info, io.BytesIO(contents))

            result = subprocess.run(
                ["bash", str(script), "--out", str(out), "--key", str(key_dir / "fixture-update.secret"), str(archive)],
                cwd=repo, capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            manifest = out / "aleph-update.json"
            signed = json.loads(manifest.read_text())
            self.assertEqual(signed["platforms"]["linux-x86_64"]["url"], archive.name)
            self.assertEqual(signed["platforms"]["linux-x86_64"]["sha256"], hashlib.sha256(archive.read_bytes()).hexdigest())
            self.assertTrue((out / "latest.json.sig").is_file())
            self.assertFalse((out / "latest.json").exists())

            raw_public = base64.b64decode(public_key.read_text())
            der_public = root / "fixture-update.der"
            der_public.write_bytes(bytes.fromhex("302a300506032b6570032100") + raw_public)
            signature = root / "fixture-update.sig"
            signature.write_bytes(base64.b64decode((out / "latest.json.sig").read_text()))
            signed_input = root / "fixture-update.manifest"
            signed_input.write_bytes(b"nsh-updater-manifest\0" + manifest.read_bytes())
            subprocess.run(
                ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(der_public),
                 "-keyform", "DER", "-rawin", "-in", str(signed_input), "-sigfile", str(signature)],
                check=True, capture_output=True, text=True,
            )


@unittest.skipIf(sys.platform == "win32", "the fixture supplies Unix executable stubs")
class WindowsInstaller(unittest.TestCase):
    def test_missing_mcp_input_is_rejected_before_packaging(self):
        with tempfile.TemporaryDirectory(prefix="aleph-mcp-missing-") as work:
            args = ["bash", str(SCRIPT), "--target", "windows", "--out", str(Path(work) / "out")]
            for option in (
                "--server", "--provider", "--computer-use-provider", "--webhook-provider",
                "--graph-provider", "--a2a-provider", "--feishu-provider",
                "--browser-provider", "--skills-provider",
            ):
                args.extend((option, option.removeprefix("--")))
            result = subprocess.run(args, capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 2)
            self.assertIn("--mcp-provider", result.stderr)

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
            for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "mcp"):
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
                 "--mcp-provider", str(root / "aleph-mcp-provider.exe")],
                env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                     "SYSTEMROOT": str(root)},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual((out / "Aleph-setup.exe").read_bytes(), server.read_bytes())
            bundled = out / "Aleph" / "aleph-providers" / "a2a" / VERSION
            self.assertEqual((bundled / "aleph-a2a-provider.exe").read_bytes(), b"a2a")
            for kind in ("browser", "skills", "mcp"):
                provider = out / "Aleph" / "aleph-providers" / kind
                self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
                executable = provider / VERSION / f"aleph-{kind}-provider.exe"
                self.assertEqual(executable.read_text(), kind)
                manifest = json.loads((executable.parent / "manifest.json").read_text())
                self.assertEqual(manifest["revision"], VERSION)
                self.assertEqual(manifest["sha256"], hashlib.sha256(executable.read_bytes()).hexdigest())
                if kind == "mcp":
                    self.assertEqual(manifest["protocol"], 1)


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
        for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "mcp"):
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
                "--mcp-provider", str(work / "aleph-mcp-provider"),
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
            for kind in ("graph", "browser", "skills", "mcp"):
                root = self.app / "Contents" / "Resources" / "aleph-providers" / kind
                self.assertEqual((root / "default-revision").read_text().strip(), VERSION)
                executable = root / VERSION / f"aleph-{kind}-provider"
                manifest = json.loads((executable.parent / "manifest.json").read_text())
                self.assertEqual(manifest["sha256"], hashlib.sha256(executable.read_bytes()).hexdigest())
                if kind == "mcp":
                    self.assertEqual(manifest["protocol"], 1)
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
