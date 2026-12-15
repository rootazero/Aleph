"""Build a Developer ID installer from an authenticated NSH update. Never install it."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile

if __package__:
    from .verify_nsh_release import ROOT, archive_name, stage_shell
else:
    from verify_nsh_release import ROOT, archive_name, stage_shell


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


def build(release, identity, output):
    match = re.fullmatch(r"Developer ID Installer: .+ \(([A-Z0-9]{10})\)", identity)
    if not match or output.suffix != ".pkg" or output.exists():
        raise ValueError("expected a Developer ID Installer common name and a new .pkg path")
    team = match[1]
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
        if not (app / "Contents/embedded.provisionprofile").is_file():
            raise ValueError("missing host provisioning profile")
        requirement = ('anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists '
                       f'and certificate leaf[subject.OU] = "{team}" and identifier "{metadata["id"]}"')
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--all-architectures",
                        "-R=" + requirement, app], check=True)
        subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app], check=True)
        package = Path(work) / "candidate.pkg"
        subprocess.run(["/usr/bin/pkgbuild", "--root", root, "--ownership", "recommended",
                        "--identifier", metadata["id"] + ".installer", "--version", metadata["version"],
                        "--install-location", LOCATION, "--sign", identity, "--timestamp", package], check=True)
        subprocess.run(["/usr/sbin/pkgutil", "--check-signature", package], check=True)
        os.link(package, output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("--installer", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    build(args.release, args.installer, args.out)
