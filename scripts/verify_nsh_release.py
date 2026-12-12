"""Verify a signed NSH release in CI, without extracting or running the payload."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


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


def verify(directory):
    app = json.loads((ROOT / "desktop/nsh-shell/nsh.json").read_bytes())
    raw = (directory / "aleph-update.json").read_bytes()
    verify_signature(app["updater"]["publicKey"], raw, (directory / "latest.json.sig").read_bytes())
    manifest = json.loads(raw)
    if manifest["id"] != app["id"] or manifest["version"] != app["version"]:
        raise ValueError("wrong application or version")
    if set(manifest["platforms"]) != set(PLATFORMS):
        raise ValueError("unexpected platform set")
    for platform in PLATFORMS:
        asset = manifest["platforms"][platform]
        name = f"{app['name']}-{app['version']}-{platform}.{PLATFORMS[platform]}"
        path = directory / name
        if asset["url"] != name or path.is_symlink() or not path.is_file():
            raise ValueError("unexpected archive")
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != asset["sha256"]:
                raise ValueError("archive substitution")
            if os.fstat(stream.fileno()).st_size != asset["size"]:
                raise ValueError("archive size mismatch")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        verify(args.directory)
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        raise SystemExit(f"NSH release verification failed ({type(error).__name__})") from None
