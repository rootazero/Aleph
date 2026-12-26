"""Verify a signed NSH release in CI, without extracting or running the payload."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = {"macos-aarch64": "tar.gz", "linux-x86_64": "tar.gz", "windows-x86_64": "zip"}


def verify_signature(key, raw, encoded):
    # NSH 0.8 signs a domain-separated message with Ed25519. OpenSSL expects SPKI.
    public = base64.b64decode(key, validate=True)
    signature = base64.b64decode(encoded.strip(), validate=True)
    if len(public) != 32 or len(signature) != 64:
        raise ValueError("invalid NSH key or signature size")
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        (work / "key.der").write_bytes(bytes.fromhex("302a300506032b6570032100") + public)
        (work / "signature").write_bytes(signature)
        (work / "message").write_bytes(b"nsh-updater-manifest\0" + raw)
        subprocess.run(
            ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", "key.der", "-keyform", "DER",
             "-rawin", "-in", "message", "-sigfile", "signature"],
            cwd=work, check=True, capture_output=True, timeout=15,
        )


def peer_digests(stream, platform, shell_version=None, *, guided=False):
    """Identify IPC executables and optional Shell peers without extracting them."""
    windows = platform == "windows-x86_64"
    prefix = "Aleph.app/Contents/MacOS/" if platform == "macos-aarch64" else "Aleph/"
    suffix = ".exe" if windows else ""
    peers = {prefix + "Aleph" + suffix: "desktop", prefix + "aleph-server" + suffix: "core"}
    if shell_version is not None:
        resources = "Aleph.app/Contents/Resources/" if platform == "macos-aarch64" else prefix
        provider = f"{resources}aleph-providers/computer-use/{shell_version}/"
        peers[provider + "aleph-computer-use-provider" + suffix] = "provider"
        if platform == "macos-aarch64":
            peers[provider + "AlephBridge"] = "helper"
        elif platform == "linux-x86_64":
            peers["Aleph/aleph-shell-identity"] = "helper"
    if guided:
        if not shell_version or platform not in ("linux-x86_64", "windows-x86_64"):
            raise ValueError("unsupported guided package")
        peers[prefix + "aleph-install-helper" + suffix] = "installer"
        if windows:
            peers[prefix + "Git-64-bit.exe"] = "payload"
            peers[prefix + "gh.exe"] = "github"
            peers[prefix + "ssh_known_hosts"] = "hosts"
        else:
            peers[prefix + "aleph-release-info-package"] = "payload"
            peers[prefix + "aleph-shell-identity.service"] = "service"
            peers[prefix + "ai.aleph.ShellIdentity1.conf"] = "policy"
    found = {}
    with zipfile.ZipFile(stream) if windows else tarfile.open(fileobj=stream, mode="r|gz") as archive:
        for member in archive.infolist() if windows else archive:
            name = member.orig_filename if windows else member.name
            canonical = name.removesuffix("/")
            if "\\" in name or "\0" in name or (shell_version and ":" in name) or any(
                part in ("", ".", "..") or (shell_version and windows and part.endswith((".", " ")))
                for part in canonical.split("/")
            ):
                raise ValueError("noncanonical member")
            if windows:
                kind = stat.S_IFMT(member.external_attr >> 16)
                regular = kind in (0, stat.S_IFREG) and not member.is_dir()
                size = member.file_size
            else:
                regular = member.isfile()
                size = member.size
            if name not in peers:
                if any(canonical.casefold() == p.casefold() for p in peers):
                    raise ValueError("ambiguous member")
                continue
            role = peers[name]
            if not regular or not size or role in found or (shell_version and size > 512 * 1024 * 1024):
                raise ValueError("invalid peer member")
            with (archive.open(member) if windows else archive.extractfile(member)) as binary:
                found[role] = hashlib.file_digest(binary, "sha256").hexdigest()
    if len(found) != len(peers):
        raise ValueError("missing peer member")
    return found


def archive_name(app, platform):
    return f"{app['name']}-{app['version']}-{platform}.{PLATFORMS[platform]}"


def verify(directory, shell_platform=None):
    app = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    raw = (directory / "aleph-update.json").read_bytes()
    verify_signature(app["updater"]["publicKey"], raw, (directory / "latest.json.sig").read_bytes())
    manifest = json.loads(raw)
    if manifest["id"] != app["id"] or manifest["version"] != app["version"]:
        raise ValueError("wrong application or version")
    if set(manifest["platforms"]) != set(PLATFORMS):
        raise ValueError("unexpected platform set")
    proofs = {}
    platforms = (shell_platform,) if shell_platform else PLATFORMS
    for platform in platforms:
        asset = manifest["platforms"][platform]
        name = archive_name(app, platform)
        path = directory / name
        if asset["url"] != name or path.is_symlink() or not path.is_file():
            raise ValueError("unexpected archive")
        with path.open("rb") as stream:
            before = os.fstat(stream.fileno())
            if hashlib.file_digest(stream, "sha256").hexdigest() != asset["sha256"]:
                raise ValueError("archive substitution")
            if before.st_size != asset["size"]:
                raise ValueError("archive size mismatch")
            stream.seek(0)
            proofs[platform] = peer_digests(stream, platform, app["version"] if shell_platform else None)
            if os.fstat(stream.fileno()).st_ctime_ns != before.st_ctime_ns:
                raise ValueError("archive changed during verification")
    return proofs


def stage_shell(directory, platform, destination):
    """Verify the actual staged bytes before exposing them to a packaging job."""
    app = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    files = {"aleph-update.json": 65536, "latest.json.sig": 128, archive_name(app, platform): 1 << 30}
    with tempfile.TemporaryDirectory(dir=destination.parent) as work:
        staged = Path(work) / ".aleph-shell-release"
        staged.mkdir(mode=0o700)
        for name, limit in files.items():
            source = directory / name
            info = source.lstat()
            if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit:
                raise ValueError("invalid evidence file")
            shutil.copyfile(source, staged / name)
        proof = verify(staged, platform)
        # Reserve an empty parent without overwriting any previous delivery.
        destination.mkdir(mode=0o700)
        try:
            staged.rename(destination / ".aleph-shell-release")
        except OSError:
            destination.rmdir()
            raise
    return proof


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--stage-shell", choices=PLATFORMS, help="stage one platform for the trusted installer")
    parser.add_argument("--out", type=Path, help="new staging parent outside the installation")
    args = parser.parse_args()
    if bool(args.stage_shell) != bool(args.out):
        parser.error("--stage-shell and --out must be supplied together")
    try:
        proof = stage_shell(args.directory, args.stage_shell, args.out) if args.stage_shell else verify(args.directory)
        print(json.dumps(proof, sort_keys=True))
    except (ValueError, KeyError, TypeError, OSError, tarfile.TarError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        raise SystemExit(f"NSH release verification failed ({type(error).__name__})") from None
