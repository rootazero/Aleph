"""Verify a signed NSH release in CI, without extracting or running the payload."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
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


def peer_digests(stream, platform):
    """Identify both IPC executables in a verified release, without extracting files."""
    windows = platform == "windows-x86_64"
    prefix = "Aleph.app/Contents/MacOS/" if platform == "macos-aarch64" else "Aleph/"
    suffix = ".exe" if windows else ""
    peers = {prefix + "Aleph" + suffix: "desktop", prefix + "aleph-server" + suffix: "core"}
    found = {}
    with zipfile.ZipFile(stream) if windows else tarfile.open(fileobj=stream, mode="r|gz") as archive:
        for member in archive.infolist() if windows else archive:
            name = member.filename if windows else member.name
            if "\\" in name or name.startswith("/") or any(
                part in ("", ".", "..") for part in name.removesuffix("/").split("/")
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
                if any(name.casefold() == p.casefold() for p in peers):
                    raise ValueError("ambiguous member")
                continue
            role = peers[name]
            if not regular or not size or role in found:
                raise ValueError("invalid peer member")
            with (archive.open(member) if windows else archive.extractfile(member)) as binary:
                found[role] = hashlib.file_digest(binary, "sha256").hexdigest()
    if len(found) != len(peers):
        raise ValueError("missing peer member")
    return found


def verify(directory):
    app = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    raw = (directory / "aleph-update.json").read_bytes()
    verify_signature(app["updater"]["publicKey"], raw, (directory / "latest.json.sig").read_bytes())
    manifest = json.loads(raw)
    if manifest["id"] != app["id"] or manifest["version"] != app["version"]:
        raise ValueError("wrong application or version")
    if set(manifest["platforms"]) != set(PLATFORMS):
        raise ValueError("unexpected platform set")
    proofs = {}
    for platform in PLATFORMS:
        asset = manifest["platforms"][platform]
        name = f"{app['name']}-{app['version']}-{platform}.{PLATFORMS[platform]}"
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
            proofs[platform] = peer_digests(stream, platform)
            if os.fstat(stream.fileno()).st_ctime_ns != before.st_ctime_ns:
                raise ValueError("archive changed during verification")
    return proofs


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.directory), sort_keys=True))
    except (ValueError, KeyError, TypeError, OSError, tarfile.TarError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        raise SystemExit(f"NSH release verification failed ({type(error).__name__})") from None
