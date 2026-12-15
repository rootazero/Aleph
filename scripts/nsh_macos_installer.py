"""Build a Developer ID installer from an authenticated NSH update. Never install it."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import tarfile
import tempfile
import xml.etree.ElementTree as ET

if __package__:
    from .nsh_macos_profile import host_claims
    from .verify_nsh_release import ROOT, archive_name, stage_shell, verify
else:
    from nsh_macos_profile import host_claims
    from verify_nsh_release import ROOT, archive_name, stage_shell, verify


PLATFORM = "macos-aarch64"
LOCATION = "/Library/Application Support/Aleph"


def unpack_app(archive, root):
    with tarfile.open(archive, "r|gz") as tar:
        for member in tar:
            parts = member.name.split("/")
            if (parts[0] != "Aleph.app" or any(p in ("", ".", "..") for p in parts)
                    or not (member.isdir() or member.isfile())):
                raise ValueError("expected only directories and regular files under Aleph.app")
            path = root.joinpath(*parts)
            if member.isdir():
                path.mkdir(parents=True, exist_ok=True)
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                with tar.extractfile(member) as source, path.open("xb") as dest:
                    shutil.copyfileobj(source, dest)
                path.chmod(0o755 if member.mode & 0o111 else 0o644)
    for path in (root / "Aleph.app").rglob("*"):
        if path.is_dir():
            path.chmod(0o755)
    (root / "Aleph.app").chmod(0o755)


def verify_bridge(contents, version):
    helper = contents / "MacOS/AlephBridge"
    provider = contents / "Resources/aleph-providers/computer-use" / version / "AlephBridge"
    with helper.open("rb") as first, provider.open("rb") as second:
        if hashlib.file_digest(first, "sha256").digest() != hashlib.file_digest(second, "sha256").digest():
            raise ValueError("the two signed AlephBridge copies must be identical")


def component_plist(path):
    path.write_bytes(plistlib.dumps([{
        "RootRelativeBundlePath": "Aleph.app",
        "BundleIsRelocatable": False,
        "BundleHasStrictIdentifier": True,
        "BundleIsVersionChecked": True,
        "BundleOverwriteAction": "upgrade",
    }]))
    return path


def verify_layout(package, root):
    with tempfile.TemporaryDirectory(dir=package.parent) as work:
        expanded = Path(work) / "expanded"
        subprocess.run(["/usr/sbin/pkgutil", "--expand", package, expanded], check=True)
        info = ET.parse(expanded / "PackageInfo").getroot()
        if (info.get("relocatable") != "false" or info.findall("relocate/*")
                or info.get("install-location") != LOCATION or info.get("auth") != "root"):
            raise ValueError("expected a fixed system installation")
        records = subprocess.check_output(["/usr/bin/lsbom", "-pfmug", expanded / "Bom"], text=True)
        expected = {".": root, **{"./" + str(p.relative_to(root)): p for p in root.rglob("*")}}
        for line in records.splitlines():
            path, mode, uid, gid = line.split("\t")
            source = expected.pop(path, None)
            if (source is None or (uid, gid) != ("0", "0") or mode not in {"40755", "100644", "100755"}
                    or int(mode, 8) != source.lstat().st_mode):
                raise ValueError("unexpected installer member, ownership or permissions")
        if expected:
            raise ValueError("incomplete installer payload")


def peer_files(app, metadata):
    provider = app / "Contents/Resources/aleph-providers/computer-use" / metadata["version"]
    return {
        "desktop": (app / "Contents/MacOS/Aleph", metadata["id"]),
        "core": (app / "Contents/MacOS/aleph-server", "ai.aleph.server"),
        "provider": (provider / "aleph-computer-use-provider", "ai.aleph.computer-use-provider"),
        "helper": (provider / "AlephBridge", "ai.aleph.bridge"),
    }


def check_inventory(root, metadata, receipt, expected):
    if (receipt.get("pkgid") != metadata["id"] + ".installer" or receipt.get("pkg-version") != metadata["version"]
            or receipt.get("volume") != "/" or receipt.get("install-location") not in (LOCATION, LOCATION[1:])):
        raise ValueError("wrong installed package or location")
    for role, (path, _) in peer_files(root / "Aleph.app", metadata).items():
        if not path.is_file() or path.resolve(strict=True) != path:
            raise ValueError(f"unexpected path for installed {role}")
        with path.open("rb") as binary:
            if hashlib.file_digest(binary, "sha256").hexdigest() != expected[role]:
                raise ValueError(f"installed {role} differs from the selected release")


def verify_peers(app, metadata, team):
    for role, (binary, identifier) in peer_files(app, metadata).items():
        path = app if role == "desktop" else binary
        requirement = ('anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists '
                       f'and certificate leaf[subject.OU] = "{team}" and identifier "{identifier}"')
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--all-architectures",
                        "-R=" + requirement, path], check=True)
        signature = subprocess.run(["/usr/bin/codesign", "--display", "--arch", "arm64", "--verbose=4",
                                    "--entitlements", "-", "--xml", path], check=True, capture_output=True)
        flags = re.findall(rb"^CodeDirectory [^\n]* flags=0x([0-9a-fA-F]+)\(", signature.stderr, re.M)
        if len(flags) != 1 or not int(flags[0], 16) & 0x10000:
            raise ValueError(f"missing Hardened Runtime on {identifier}")
        if path != app and signature.stdout and plistlib.loads(signature.stdout) != {}:
            raise ValueError(f"unexpected entitlements on nested role {identifier}")
    subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        prefix = Path(tmp) / "signer-"
        subprocess.run(["/usr/bin/codesign", "-d", f"--extract-certificates={prefix}", app], check=True)
        leaf = (Path(tmp) / "signer-0").read_bytes()
    host_claims(app, hashlib.sha1(leaf).hexdigest(), signed=True)


def verify_installed(release, team):
    root = Path(LOCATION)
    metadata = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    evidence = root / ".aleph-shell-release"
    if (evidence.resolve(strict=True) != evidence or release.samefile(evidence)
            or any((evidence / name).is_symlink() for name in ("aleph-update.json", "latest.json.sig"))):
        raise ValueError("expected an independent release and a fixed installation")
    expected = verify(release, PLATFORM)[PLATFORM]
    if (verify(evidence, PLATFORM)[PLATFORM] != expected or
            (release / "aleph-update.json").read_bytes() != (evidence / "aleph-update.json").read_bytes()):
        raise ValueError("installed evidence differs from the selected release")
    receipt = plistlib.loads(subprocess.check_output([
        "/usr/sbin/pkgutil", "--pkg-info-plist", metadata["id"] + ".installer",
    ]))
    check_inventory(root, metadata, receipt, expected)
    verify_bridge(root / "Aleph.app/Contents", metadata["version"])
    verify_peers(root / "Aleph.app", metadata, team)
    print(json.dumps({"package": receipt["pkgid"], "version": metadata["version"], "peers": expected}, sort_keys=True))


def installer_team(identity):
    match = re.fullmatch(r"Developer ID Installer: .+ \(([A-Z0-9]{10})\)", identity)
    if not match:
        raise ValueError("expected a Developer ID Installer common name")
    return match[1]


def build(release, identity, output):
    team = installer_team(identity)
    if output.suffix != ".pkg" or output.exists():
        raise ValueError("expected a new .pkg path")
    metadata = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        root = Path(work) / "payload"
        stage_shell(release, PLATFORM, root)
        evidence = root / ".aleph-shell-release"
        unpack_app(evidence / archive_name(metadata, PLATFORM), root)
        root.chmod(0o755)
        evidence.chmod(0o755)
        for path in evidence.iterdir():
            path.chmod(0o644)
        app = root / "Aleph.app"
        verify_bridge(app / "Contents", metadata["version"])
        verify_peers(app, metadata, team)
        package = Path(work) / "candidate.pkg"
        subprocess.run(["/usr/bin/pkgbuild", "--root", root, "--ownership", "recommended",
                        "--component-plist", component_plist(Path(work) / "components.plist"),
                        "--identifier", metadata["id"] + ".installer", "--version", metadata["version"],
                        "--install-location", LOCATION, "--sign", identity, "--timestamp", package], check=True)
        subprocess.run(["/usr/sbin/pkgutil", "--check-signature", package], check=True)
        verify_layout(package, root)
        os.link(package, output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("--installer", required=True)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--out", type=Path)
    action.add_argument("--verify-installed", action="store_true", help="read back the fixed installation without installing")
    args = parser.parse_args()
    try:
        if args.verify_installed:
            verify_installed(args.release, installer_team(args.installer))
        else:
            build(args.release, args.installer, args.out)
    except (ValueError, OSError, KeyError, tarfile.TarError, subprocess.SubprocessError) as error:
        raise SystemExit(f"macOS installer check failed: {error}") from None
