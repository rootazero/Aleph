"""Packages the app with scripts/nsh_package.sh and checks what ships.

The macOS integration tests inspect the signed bundle and archive. The
Windows regression uses stub tools to exercise installer replacement.
"""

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
import zipfile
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


class DeveloperIdPackaging(unittest.TestCase):
    def test_macos_installer_uses_protected_modes_and_refuses_links(self):
        from scripts.nsh_macos_installer import unpack_app

        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            archive = root / 'sample.tar.gz'
            app = root / 'Aleph.app'
            with tarfile.open(archive, 'w:gz') as tar:
                for file, mode in [('Contents/MacOS/Aleph', 0o777), ('Contents/Info.plist', 0o600)]:
                    entry = tarfile.TarInfo('Aleph.app/' + file)
                    entry.mode, entry.size = mode, 1
                    tar.addfile(entry, io.BytesIO(b'x'))
            unpack_app(archive, root)
            self.assertEqual((app / 'Contents/MacOS/Aleph').stat().st_mode & 0o7777, 0o755)
            self.assertEqual((app / 'Contents/Info.plist').stat().st_mode & 0o7777, 0o644)
            with tarfile.open(archive, 'w:gz') as tar:
                entry = tarfile.TarInfo('Aleph.app/Contents/escape')
                entry.type, entry.linkname = tarfile.SYMTYPE, '../../outside'
                tar.addfile(entry)
            with self.assertRaises(ValueError):
                unpack_app(archive, root)
            self.assertFalse((app / 'Contents/escape').is_symlink())

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS Installer tools")
    def test_check_installer_output_before_publication(self):
        from scripts.nsh_macos_installer import LOCATION, verify_layout

        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            root = work / "payload"
            root.mkdir()
            marker = root / "marker"
            marker.write_bytes(b"layout only")
            root.chmod(0o755)
            for index, (location, mode) in enumerate([(LOCATION, 0o644), ("/Applications", 0o644),
                                                       (LOCATION, 0o666)]):
                marker.chmod(mode)
                package = work / f"{index}.pkg"
                subprocess.run(["/usr/bin/pkgbuild", "--root", root, "--identifier", "ai.aleph.layout",
                                "--install-location", location, "--version", "1", package],
                               check=True, capture_output=True)
                if index == 0:
                    verify_layout(package, root)
                else:
                    with self.assertRaises(ValueError):
                        verify_layout(package, root)

    def test_installer_never_follows_a_moved_copy_of_the_app(self):
        from scripts.nsh_macos_installer import component_plist

        with tempfile.TemporaryDirectory() as work:
            path = component_plist(Path(work) / "components.plist")
            app, = plistlib.loads(path.read_bytes())
            self.assertEqual(app["RootRelativeBundlePath"], "Aleph.app")
            self.assertIs(app.get("BundleIsRelocatable"), False)

    def test_bridge_copies_must_match_before_installation(self):
        from scripts.nsh_macos_installer import verify_bridge

        with tempfile.TemporaryDirectory() as work:
            contents = Path(work)
            helper = contents / "MacOS/AlephBridge"
            provider = contents / "Resources/aleph-providers/computer-use/1/AlephBridge"
            for path in (helper, provider):
                path.parent.mkdir(parents=True)
                path.write_bytes(b"first")
            verify_bridge(contents, "1")
            provider.write_bytes(b"other")
            with self.assertRaises(ValueError):
                verify_bridge(contents, "1")

    def test_installer_rechecks_signed_roles_and_app_keychain_access(self):
        from unittest.mock import patch
        from scripts.nsh_macos_installer import verify_peers
        team = "TEAM123456"
        app = Path("Aleph.app")
        metadata = {"id": "ai.aleph.desktop", "version": "1"}
        with patch("scripts.nsh_macos_installer.subprocess.run") as check, \
             patch.object(Path, "read_bytes", return_value=b"leaf"), \
             patch("scripts.nsh_macos_installer.host_claims") as validate:
            runtime = b"CodeDirectory v=20500 size=410 flags=0x10000(runtime) hashes=3+7 location=embedded\n"
            check.return_value = subprocess.CompletedProcess([], 0, b"", runtime)
            verify_peers(app, metadata, team)
            validate.assert_called_once_with(app, hashlib.sha1(b"leaf").hexdigest(), signed=True)
            checked = {call.args[0][-1]: call.args[0] for call in check.call_args_list
                       if "--all-architectures" in call.args[0]}
            provider = app / "Contents/Resources/aleph-providers/computer-use/1"
            for path, role in [(app, metadata["id"]), (app / "Contents/MacOS/aleph-server", "ai.aleph.server"),
                               (provider / "aleph-computer-use-provider", "ai.aleph.computer-use-provider"),
                               (provider / "AlephBridge", "ai.aleph.bridge")]:
                requirement = next(flag for flag in checked[path][:-1] if flag.startswith("-R="))
                self.assertIn(f'identifier "{role}"', requirement)
                self.assertIn(f'subject.OU] = "{team}"', requirement)
                self.assertIn("1.2.840.113635.100.6.1.13", requirement)

            def inspect(command, **kwargs):
                if "--entitlements" in command and command[-1] == changed:
                    return subprocess.CompletedProcess(command, 0, grants, flags)
                return subprocess.CompletedProcess(command, 0, b"", runtime)

            check.side_effect = inspect
            for changed in checked:
                with self.subTest(path=changed):
                    flags, grants = runtime.replace(b"0x10000", b"0x0"), b""
                    with self.assertRaisesRegex(ValueError, "Hardened Runtime"):
                        verify_peers(app, metadata, team)
                    if changed != app:
                        flags, grants = runtime, plistlib.dumps({"keychain-access-groups": ["unexpected"]})
                        with self.assertRaisesRegex(ValueError, "nested"):
                            verify_peers(app, metadata, team)

    def test_receipt_cannot_cover_a_skipped_or_moved_upgrade(self):
        from scripts.nsh_macos_installer import LOCATION, check_inventory

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            receipt = {"pkgid": "ai.aleph.desktop.installer", "pkg-version": "1", "volume": "/",
                       "install-location": LOCATION.lstrip("/")}
            metadata = {"id": "ai.aleph.desktop", "version": "1"}
            contents = root / "Aleph.app/Contents"
            provider = contents / "Resources/aleph-providers/computer-use/1"
            peers = {"desktop": contents / "MacOS/Aleph", "core": contents / "MacOS/aleph-server",
                     "provider": provider / "aleph-computer-use-provider", "helper": provider / "AlephBridge"}
            expected = {}
            for role, path in peers.items():
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(role.encode())
                expected[role] = hashlib.sha256(role.encode()).hexdigest()
            check_inventory(root, metadata, receipt, expected)
            for key, value in [("pkgid", "other"), ("pkg-version", "2"), ("volume", "/Volumes/other"),
                               ("install-location", "Applications")]:
                with self.subTest(key=key), self.assertRaises(ValueError):
                    check_inventory(root, metadata, {**receipt, key: value}, expected)
            for role, path in peers.items():
                path.write_bytes(b"newer")
                with self.subTest(role=role), self.assertRaises(ValueError):
                    check_inventory(root, metadata, receipt, expected)
                path.write_bytes(role.encode())
            moved = root / "moved"
            peers["core"].rename(moved)
            peers["core"].symlink_to(moved)
            with self.assertRaises(ValueError):
                check_inventory(root, metadata, receipt, expected)

    def test_profile_cannot_be_used_without_a_developer_identity(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work) / "out"
            result = subprocess.run(
                ["bash", str(SCRIPT), "--target", "macos", "--out", str(out),
                 "--provision-profile", str(Path(work) / "missing")], capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn("Developer ID Application", result.stderr)
            self.assertFalse(out.exists())

    def test_only_the_app_gets_its_own_keychain_group(self):
        from datetime import datetime, timedelta, timezone
        from scripts.nsh_macos_profile import app_entitlements

        certificate = b"selected fixture certificate"
        fingerprint = hashlib.sha1(certificate).hexdigest()
        team = "TEAM123456"
        bundle = "ai.aleph.desktop"
        app_id = f"{team}.{bundle}"
        now = datetime.now(timezone.utc).replace(tzinfo=None)
        grants = {"com.apple.application-identifier": app_id,
                  "com.apple.developer.team-identifier": team}
        profile = {"DeveloperCertificates": [certificate], "ProvisionsAllDevices": True,
                   "TeamIdentifier": [team], "ApplicationIdentifierPrefix": [team],
                   "ExpirationDate": now + timedelta(days=1),
                   "Entitlements": {**grants, "keychain-access-groups": [team + ".*"]}}
        entitlements = app_entitlements(profile, fingerprint, bundle, {})
        self.assertEqual({k: entitlements[k] for k in grants}, grants)
        self.assertNotIn("keychain-access-groups", entitlements)
        self.assertEqual(app_entitlements(profile, fingerprint, bundle, entitlements, signed=True), entitlements)
        for missing in entitlements:
            with self.subTest(missing=missing), self.assertRaises(ValueError):
                app_entitlements(profile, fingerprint, bundle,
                                 {k: v for k, v in entitlements.items() if k != missing}, signed=True)
        for change in [{"DeveloperCertificates": [b"other"]}, {"ProvisionsAllDevices": False},
                       {"TeamIdentifier": ["OTHER12345"]}, {"ExpirationDate": now},
                       {"Entitlements": {**grants, "com.apple.application-identifier": team + ".*"}}]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                app_entitlements({**profile, **change}, fingerprint, bundle, {})
        for key in ("keychain-access-groups", "com.apple.security.get-task-allow"):
            with self.assertRaises(ValueError):
                app_entitlements(profile, fingerprint, bundle, {key: True})

    def test_explicit_identity_never_falls_back_to_adhoc(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work) / "out"
            profile = Path(work) / "candidate.provisionprofile"
            profile.write_bytes(b"invalid")
            for target, identity in [("macos", "-"), ("macos", ""), ("macos", "0" * 40),
                                     ("linux", "0" * 40)]:
                with self.subTest(target=target, identity=identity):
                    result = subprocess.run(
                        ["bash", str(SCRIPT), "--target", target, "--out", str(out),
                         "--developer-id", identity, "--provision-profile", str(profile)],
                        text=True, capture_output=True,
                    )
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("Developer ID Application", result.stderr)
                    self.assertFalse(out.exists())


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
            for kind in ("webhook", "graph", "feishu", "browser", "skills", "subagents", "sandbox", "voice", "mcp"):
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
                    curl() {
                        case "${!#}" in
                            */git/ref/tags/"$ALEPH_VERSION")
                                printf '{"ref": "refs/tags/%s"}\n' "$ALEPH_VERSION" > "$3"
                                printf 200
                                ;;
                            */refs/tags/"$ALEPH_VERSION"/crates/aleph-mcp-provider-ipc/src/lib.rs)
                                printf 404
                                ;;
                            *) cp -- "$ALEPH_QA_ASSETS/${2##*/}" "$4" ;;
                        esac
                    }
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
class ProviderStaging(unittest.TestCase):
    def test_local_stage_selects_the_digest_and_preserves_the_previous_revision(self):
        for kind, staging_script in (("sandbox", "stage_dev_provider.sh"),
                                     ("subagents", "stage_development_provider.sh")):
            with self.subTest(kind=kind):
                self.check_development_staging(kind, staging_script)

    def check_development_staging(self, kind, staging_script):
        with tempfile.TemporaryDirectory(prefix=f"aleph-{kind}-stage-") as work:
            target = Path(work)
            profile = target / "debug"
            profile.mkdir()
            suffix = ".exe" if sys.platform == "win32" else ""
            executable = profile / f"aleph-{kind}-provider{suffix}"
            install = profile / "aleph-providers" / kind
            for payload in (b"first provider artifact", b"second provider artifact"):
                executable.write_bytes(payload)
                digest = hashlib.sha256(payload).hexdigest()
                revision = f"dev-{digest}"
                result = subprocess.run(
                    ["bash", (ROOT / "scripts" / staging_script).as_posix(), "debug", kind],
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
                           "skills-provider", "subagents-provider", "voice-provider", "mcp-provider"):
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
                         "aleph-feishu-provider", "aleph-browser-provider", "aleph-skills-provider",
                         "aleph-subagents-provider", "aleph-sandbox-provider",
                         "aleph-voice-provider", "aleph-mcp-provider"):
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
            install(dest, 12, entries, 0)
            self.assertFalse((dest / "aleph-providers" / "a2a" / "default-revision").exists())
            # The current manifest may not omit the MCP checksum while retaining its protocol.
            # On macOS the next entry is the bridge, which cannot fill a provider slot.
            missing = (f"unexpected provider asset: aleph-bridge-{triple}" if helper_entry
                       else "invalid companion checksum entry")
            install(dest, 12, entries[:-1], 1, message=missing)
            # A pinned release with MCP IPC source cannot omit both metadata entries.
            install(dest, 11, entries[:-1], 1, message="has MCP source but omits its checksum entry")
            # The latest channel always requires MCP, even if the source probe would be unavailable.
            install(dest, 11, entries[:-1], 1, tag="latest", source_error="1",
                    message="latest release metadata is missing the MCP checksum entry")
            # A concrete pinned tag is legacy only when the authoritative IPC path returns 404.
            legacy_revision = "0.1.0"
            legacy_dest = root / "legacy"
            install(legacy_dest, 11, entries[:-1], 0, revision=legacy_revision, source_status="404")
            self.assertFalse((legacy_dest / "aleph-providers" / "mcp" / "default-revision").exists())
            # A nonexistent or unverifiable pin cannot be inferred to be legacy from a source 404.
            install(root / "unknown-tag", 11, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_status="404", message="could not verify exact GitHub tag")
            install(root / "unverifiable-tag", 11, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_status="503", message="could not verify exact GitHub tag")
            install(root / "wrong-tag-ref", 11, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_ref="refs/tags/v0.3.0", message="did not confirm exact tag refs/tags/v0.2.0")
            install(root / "tag-network-error", 11, entries[:-1], 1, revision="0.2.0", source_status="404",
                    tag_error="1", message="could not verify exact GitHub tag")
            # Transport errors cannot be mistaken for evidence that the pin predates MCP.
            install(root / "source-error", 11, entries[:-1], 1, revision=legacy_revision, source_error="1",
                    message="could not inspect MCP IPC source at pinned release")
            install(dest, 6, entries[:6], 1)
            install(dest, 5, entries[:7], 1)
            feishu = assets / f"aleph-feishu-provider-{triple}"
            feishu.write_text("tampered")
            install(dest, 12, entries, 1, message="feishu SHA-256 mismatch")
            feishu.write_text("aleph-feishu-provider")
            (assets / f"aleph-voice-provider-{triple}").write_text("tampered")
            install(dest, 12, entries, 1, message="voice SHA-256 mismatch")
            for kind in ("feishu", "voice", "mcp"):
                provider = dest / "aleph-providers" / kind
                self.assertEqual((provider / "default-revision").read_text().strip(), VERSION)
                self.assertEqual((provider / VERSION / f"aleph-{kind}-provider").read_text(),
                                 f"aleph-{kind}-provider")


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

    def test_historical_and_current_release_fixtures_verify(self):
        expanded = ("subagents", "sandbox", "voice")
        layouts = (
            self.kinds[:-1],
            self.kinds,
            (*self.kinds[:-1], *expanded),
            (*self.kinds[:-1], *expanded, self.kinds[-1]),
        )
        with tempfile.TemporaryDirectory(prefix="aleph-release-verify-") as work:
            for kinds in layouts:
                with self.subTest(kinds=kinds):
                    verify, installation, assets = self.fixture(Path(work) / str(len(kinds)), kinds)
                    verify(installation, assets, self.triple)

    def test_later_entries_cannot_replace_required_provider_metadata(self):
        with tempfile.TemporaryDirectory(prefix="aleph-release-required-provider-") as work:
            verify, installation, assets = self.fixture(Path(work), self.kinds[1:])
            with self.assertRaisesRegex(ValueError, "Missing or unexpected provider metadata"):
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
    def test_guided_linux_deployment_is_pinned_and_present_in_final_archive(self):
        from scripts.guided_release import stage_linux, verify_members

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            app = root / "Aleph"
            app.mkdir()
            broker = root / "identity.tar"
            with tarfile.open(broker, "w") as archive:
                for name, data in (("aleph-shell-identity", b"broker"),
                                   ("aleph-shell-identity.service", b"[Service]\nExecStart=/opt/Aleph/aleph-shell-identity\n"),
                                   ("ai.aleph.ShellIdentity1.conf", b"dbus policy")):
                    entry = tarfile.TarInfo(name)
                    entry.size = len(data)
                    archive.addfile(entry, io.BytesIO(data))
            with self.assertRaises(ValueError):
                stage_linux(broker, "0" * 64, app)
            self.assertFalse(list(app.iterdir()))
            digest = hashlib.sha256(broker.read_bytes()).hexdigest()
            stage_linux(broker, digest, app)
            self.assertEqual((app / "aleph-shell-identity").read_bytes(), b"broker")
            for name in ("Aleph", "aleph-server", "aleph-install-helper", "aleph-release-info-package",
                         f"aleph-providers/computer-use/{VERSION}/aleph-computer-use-provider"):
                member = app / name
                member.parent.mkdir(parents=True, exist_ok=True)
                member.write_bytes(name.encode())
            final = root / "linux.tar.gz"
            with tarfile.open(final, "w:gz") as archive:
                archive.add(app, "Aleph")
            verify_members(final, "linux", VERSION, app)
            (app / "aleph-shell-identity.service").unlink()
            with tarfile.open(final, "w:gz") as archive:
                archive.add(app, "Aleph")
            with self.assertRaises(ValueError):
                verify_members(final, "linux", VERSION, app)

    def test_guided_windows_inputs_are_pinned_before_build(self):
        from scripts.guided_release import stage_windows

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            pins = dict(ALEPH_GIT_SIGNER_THUMBPRINT="a" * 40, ALEPH_GIT_VERSION="2.47.1.windows.1",
                        ALEPH_GIT_EXE_SHA256="b" * 64, ALEPH_GITHUB_ACCOUNT="alice",
                        ALEPH_GITHUB_CLIENT_ID="0123456789", ALEPH_SSH_ACCOUNT="tester",
                        ALEPH_SSH_HOST="host.example", ALEPH_SSH_CLIENT_SHA256="c" * 64)
            record = "host.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI" + "a" * 43
            for name, pin, data in (("Git-64-bit.exe", "GIT_INSTALLER", b"git"),
                                    ("gh.exe", "GITHUB_GH", b"gh"),
                                    ("ssh_known_hosts", "SSH_KNOWN_HOST", (record + "\r\n").encode())):
                (root / name).write_bytes(data)
                pins["ALEPH_" + pin + "_SHA256"] = hashlib.sha256(data).hexdigest()
            for key in pins:
                with self.subTest(key=key), self.assertRaises(ValueError):
                    stage_windows(root, root / "stage", pins | {key: ""})
            for key, bad in (("SSH_HOST", "other.example"), ("GIT_INSTALLER_SHA256", "1" * 64),
                             ("GITHUB_GH_SHA256", "2" * 64), ("SSH_KNOWN_HOST_SHA256", "3" * 64),
                             ("GITHUB_ACCOUNT", "a--b"), ("GIT_VERSION", "1\nFLAG=x")):
                with self.subTest(key=key), self.assertRaises(ValueError):
                    stage_windows(root, root / "stage", pins | {"ALEPH_" + key: bad})
            embedded = stage_windows(root, root / "stage", pins)
            self.assertEqual(embedded["ALEPH_SSH_KNOWN_HOST"], record)
            self.assertEqual(set(p.name for p in (root / "stage").iterdir()),
                             {"Git-64-bit.exe", "gh.exe", "ssh_known_hosts"})

    def test_guided_windows_installer_must_preserve_every_required_member(self):
        from scripts.guided_release import verify_windows_installation

        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / "app"
            installed = Path(temp) / "installed"
            for name in ("Aleph.exe", "aleph-server.exe", "aleph-install-helper.exe", "Git-64-bit.exe",
                         "gh.exe", "ssh_known_hosts",
                         f"aleph-providers/computer-use/{VERSION}/aleph-computer-use-provider.exe"):
                (source / name).parent.mkdir(parents=True, exist_ok=True)
                (source / name).write_bytes(name.encode())
            shutil.copytree(source, installed)
            verify_windows_installation(installed, source, VERSION)
            (installed / "gh.exe").write_bytes(b"replacement")
            with self.assertRaises(ValueError):
                verify_windows_installation(installed, source, VERSION)

    def test_guided_windows_archive_matches_all_staged_files(self):
        from scripts.guided_release import verify_members

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            final = root / "windows.zip"
            staged = root / "guided-signed"
            staged.mkdir()
            release = root / "release"
            release.mkdir()
            binaries = ("aleph-install-helper.exe", "Git-64-bit.exe", "gh.exe", "ssh_known_hosts")
            peers = ("Aleph.exe", "aleph-server.exe",
                     f"aleph-providers/computer-use/{VERSION}/aleph-computer-use-provider.exe")
            for name in binaries:
                (staged / name).write_bytes(name.encode())
            for name in peers:
                (release / Path(name).name).write_bytes(name.encode())
            for replaced in (None, *binaries, *peers, "example"):
                with zipfile.ZipFile(final, "w") as archive:
                    for name in (*binaries, *peers):
                        if replaced == "example" and name == "Git-64-bit.exe":
                            name = "aleph-release-info-package.exe"
                        archive.writestr("Aleph/" + name, b"changed" if name == replaced else name.encode())
                if replaced:
                    with self.assertRaises(ValueError):
                        verify_members(final, "windows", VERSION, staged, release / "Aleph.exe")
                else:
                    verify_members(final, "windows", VERSION, staged, release / "Aleph.exe")

    def test_member_proof_needs_one_regular_copy_of_each_peer(self):
        from scripts.verify_nsh_release import peer_digests

        for platform, prefix, suffix in (
            ("linux-x86_64", "Aleph/", ""),
            ("macos-aarch64", "Aleph.app/Contents/MacOS/", ""),
            ("windows-x86_64", "Aleph/", ".exe"),
        ):
            for variant in ("valid", "missing", "alias", "empty", "link"):
                with self.subTest(platform=platform, variant=variant):
                    members = [(prefix + "Aleph" + suffix, b"host")]
                    if variant != "missing":
                        members.append((prefix + "aleph-server" + suffix,
                                        b"" if variant == "empty" else b"server"))
                    if variant == "alias":
                        members.append(("./" + members[0][0], b"other"))
                    data = io.BytesIO()
                    if suffix:
                        with zipfile.ZipFile(data, "w") as bundle:
                            for name, value in members:
                                info = zipfile.ZipInfo(name)
                                info.create_system = 3
                                info.external_attr = (0o120777 if variant == "link" else 0o100755) << 16
                                bundle.writestr(info, value)
                    else:
                        with tarfile.open(fileobj=data, mode="w:gz") as bundle:
                            for name, value in members:
                                info = tarfile.TarInfo(name)
                                info.size = len(value)
                                if variant == "link":
                                    info.type, info.linkname, info.size = tarfile.SYMTYPE, "other", 0
                                bundle.addfile(info, io.BytesIO(value))
                    data.seek(0)
                    if variant == "valid":
                        self.assertEqual(peer_digests(data, platform), {
                            "desktop": hashlib.sha256(b"host").hexdigest(),
                            "core": hashlib.sha256(b"server").hexdigest(),
                        })
                    else:
                        with self.assertRaises(ValueError):
                            peer_digests(data, platform)

    def test_shell_evidence_requires_the_platform_specific_peers(self):
        from scripts.verify_nsh_release import peer_digests

        for platform, prefix, suffix, resources, helper in (
            ("macos-aarch64", "Aleph.app/Contents/MacOS/", "", "Aleph.app/Contents/Resources/", "AlephBridge"),
            ("windows-x86_64", "Aleph/", ".exe", "Aleph/", None),
        ):
            with self.subTest(platform=platform):
                provider = f"{resources}aleph-providers/computer-use/{VERSION}/"
                members = [prefix + "Aleph" + suffix, prefix + "aleph-server" + suffix,
                           provider + "aleph-computer-use-provider" + suffix]
                if helper:
                    members.append(provider + helper)
                data = io.BytesIO()
                if suffix:
                    with zipfile.ZipFile(data, "w") as archive:
                        for name in members:
                            archive.writestr(name, b"fixture")
                else:
                    with tarfile.open(fileobj=data, mode="w:gz") as archive:
                        for name in members:
                            info = tarfile.TarInfo(name)
                            info.size = 7
                            archive.addfile(info, io.BytesIO(b"fixture"))
                data.seek(0)
                proof = peer_digests(data, platform, VERSION)
                self.assertEqual(set(proof), {"desktop", "core", "provider"} | ({"helper"} if helper else set()))
                data.seek(0)
                with self.assertRaises(ValueError):
                    peer_digests(data, platform, "unrelated-version")
                if suffix:
                    for ambiguous in (members[0] + ".", members[1] + " ", "Aleph/Aleph.exe:alias"):
                        with self.subTest(member=ambiguous):
                            extra = io.BytesIO(data.getvalue())
                            with zipfile.ZipFile(extra, "a") as archive:
                                archive.writestr(ambiguous, b"extra")
                            extra.seek(0)
                            with self.assertRaisesRegex(ValueError, "noncanonical member"):
                                peer_digests(extra, platform, VERSION)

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
                    ("Aleph/Aleph", b"linux host"),
                    ("Aleph/aleph-server", b"linux core"),
                    ("Aleph/aleph-shell-identity", b"broker fixture"),
                    (f"Aleph/aleph-providers/computer-use/{VERSION}/aleph-computer-use-provider", b"provider fixture"),
                    (f"Aleph/aleph-providers/mcp/{VERSION}/aleph-mcp-provider", b"mcp executable"),
                    (f"Aleph/aleph-providers/mcp/{VERSION}/manifest.json", b'{"protocol":1}'),
                ):
                    info = tarfile.TarInfo(name)
                    info.size = len(contents)
                    bundle.addfile(info, io.BytesIO(contents))

            mac = out / f"Aleph-{VERSION}-macos-aarch64.tar.gz"
            with tarfile.open(mac, "w:gz") as bundle:
                for name in ("Aleph", "aleph-server"):
                    info = tarfile.TarInfo("Aleph.app/Contents/MacOS/" + name)
                    info.size = len(name)
                    bundle.addfile(info, io.BytesIO(name.encode()))
            windows = out / f"Aleph-{VERSION}-windows-x86_64.zip"
            with zipfile.ZipFile(windows, "w") as bundle:
                bundle.writestr("Aleph/Aleph.exe", b"windows fixture")
                bundle.writestr("Aleph/aleph-server.exe", b"windows core")
            result = subprocess.run(
                ["bash", str(script), "--out", str(out), "--key", str(key_dir / "fixture-update.secret"),
                 str(archive), str(mac), str(windows)],
                cwd=repo, capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            manifest = out / "aleph-update.json"
            signed = json.loads(manifest.read_text())
            self.assertEqual(signed["platforms"]["linux-x86_64"]["url"], archive.name)
            self.assertEqual(signed["platforms"]["linux-x86_64"]["sha256"], hashlib.sha256(archive.read_bytes()).hexdigest())
            self.assertTrue((out / "latest.json.sig").is_file())
            self.assertFalse((out / "latest.json").exists())

            verifier = repo / "scripts/verify_nsh_release.py"
            shutil.copy2(ROOT / "scripts/verify_nsh_release.py", verifier)
            argv = [sys.executable, str(verifier), str(out)]
            shutil.copy2(archive, out / archive.name)

            def verify(expected):
                result = subprocess.run(argv, capture_output=True, text=True)
                self.assertEqual(result.returncode, expected, result.stderr)
                if expected == 0:
                    self.assertEqual(json.loads(result.stdout)["linux-x86_64"]["core"],
                                     hashlib.sha256(b"linux core").hexdigest())

            verify(0)

            def stage(platform, destination, expected):
                result = subprocess.run([*argv, "--stage-shell", platform, "--out", str(destination)],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, expected, result.stderr)
                if expected:
                    self.assertEqual(set(json.loads(result.stdout)[platform]), {"desktop", "core", "provider", "helper"})
                else:
                    self.assertFalse(destination.exists())

            staged = root / "verified"
            stage("linux-x86_64", staged, True)
            evidence = staged / ".aleph-shell-release"
            names = {"aleph-update.json", "latest.json.sig", archive.name}
            self.assertEqual({path.name for path in evidence.iterdir()}, names)
            for name in names:
                self.assertEqual((evidence / name).read_bytes(), (out / name).read_bytes())
            busy = root / "occupied"
            busy.mkdir()
            retry = subprocess.run([*argv, "--stage-shell", "linux-x86_64", "--out", str(busy)], capture_output=True)
            self.assertNotEqual(retry.returncode, 0)
            self.assertEqual(list(busy.iterdir()), [])
            stage("macos-aarch64", root / "missing-peers", False)
            for path in (out / archive.name, mac, windows):
                original = path.read_bytes()
                path.write_bytes(bytes([original[0] ^ 1]) + original[1:])
                verify(1)
                if path.name == archive.name:
                    stage("linux-x86_64", root / "modified", False)
                path.write_bytes(original)
            raw = manifest.read_bytes()
            manifest.write_bytes(raw + b" ")
            verify(1)
            manifest.write_bytes(raw)
            # The repository pin must reject this otherwise valid development signature.
            argv[1] = str(ROOT / "scripts/verify_nsh_release.py")
            verify(1)
            stage("linux-x86_64", root / "wrong-signature", False)


@unittest.skipIf(sys.platform == "win32", "the fixture supplies Unix executable stubs")
class WindowsInstaller(unittest.TestCase):
    def test_missing_mcp_input_is_rejected_before_packaging(self):
        with tempfile.TemporaryDirectory(prefix="aleph-mcp-missing-") as work:
            args = ["bash", str(SCRIPT), "--target", "windows", "--out", str(Path(work) / "out")]
            for option in (
                "--server", "--provider", "--computer-use-provider", "--webhook-provider",
                "--graph-provider", "--a2a-provider", "--feishu-provider",
                "--browser-provider", "--skills-provider", "--subagents-provider",
                "--sandbox-provider", "--voice-provider",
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
            for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "subagents", "sandbox", "voice", "mcp"):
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
                 "--voice-provider", str(root / "aleph-voice-provider.exe"),
                 "--mcp-provider", str(root / "aleph-mcp-provider.exe")],
                env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                     "SYSTEMROOT": str(root)},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual((out / "Aleph-setup.exe").read_bytes(), server.read_bytes())
            bundled = out / "Aleph" / "aleph-providers" / "a2a" / VERSION
            self.assertEqual((bundled / "aleph-a2a-provider.exe").read_bytes(), b"a2a")
            for kind in ("browser", "skills", "subagents", "sandbox", "voice", "mcp"):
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
        for kind in ("terminal", "computer-use", "webhook", "graph", "a2a", "feishu", "browser", "skills", "subagents", "sandbox", "voice", "mcp"):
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

        from scripts.nsh_macos_installer import verify_bridge
        verify_bridge(self.app / "Contents", VERSION)

    def test_bundle_carries_the_signed_companions(self):
        with tarfile.open(self.archive()) as archive:
            for kind in ("graph", "browser", "skills", "subagents", "sandbox", "voice", "mcp"):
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
        from scripts.verify_nsh_release import peer_digests
        with self.archive().open("rb") as stream:
            digests = peer_digests(stream, "macos-aarch64")
        for role, basename in (("desktop", "Aleph"), ("core", "aleph-server")):
            with (self.app / "Contents/MacOS" / basename).open("rb") as executable:
                self.assertEqual(hashlib.file_digest(executable, "sha256").hexdigest(), digests[role])
        self.assertIn("Aleph.app/Contents/MacOS/aleph-server", names)
        self.assertIn("Aleph.app/Contents/MacOS/AlephBridge", names)
        self.assertFalse([name for name in names if Path(name).name.startswith("._")])

    def test_microphone_is_declared(self):
        with (self.app / "Contents" / "Info.plist").open("rb") as info:
            usage = plistlib.load(info)["NSMicrophoneUsageDescription"]
        with (ROOT / "desktop/nsh-shell/macos/Info.plist").open("rb") as info:
            self.assertEqual(usage, plistlib.load(info)["NSMicrophoneUsageDescription"])
        self.assertIn("microphone", usage)
        config = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
        self.assertNotIn("microphone", config["capabilities"].get("webview", {}).get("media", []))
        signed = subprocess.run(
            ["codesign", "-dvv", "--entitlements", "-", "--xml", str(self.app)],
            capture_output=True, check=True,
        )
        rights = plistlib.loads(signed.stdout) if signed.stdout else {}
        flags = next(line.split(b"flags=", 1)[1].split(b"(", 1)[0]
                     for line in signed.stderr.splitlines() if line.startswith(b"CodeDirectory "))
        # CS_RUNTIME and App Sandbox require a signed audio exception. A plain
        # local build keeps the OS consent prompt without any such exception.
        restricted = bool(int(flags, 16) & 0x10000) or rights.get("com.apple.security.app-sandbox", False)
        self.assertIs(rights.get("com.apple.security.device.audio-input", False), restricted)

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
