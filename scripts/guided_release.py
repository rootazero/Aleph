"""Stage pinned release inputs and compare guided peers with final NSH bytes."""
import argparse
import hashlib
import io
import os
import re
import shutil
from pathlib import Path
import tarfile

from scripts.verify_nsh_release import peer_digests

LINUX_FILES = ("aleph-shell-identity", "aleph-shell-identity.service", "ai.aleph.ShellIdentity1.conf")


WINDOWS_FILES = {"payload": "Git-64-bit.exe", "github": "gh.exe", "hosts": "ssh_known_hosts"}


def stage_windows(source, stage, pins):
    patterns = {
        "GIT_VERSION": r"[0-9]+\.[0-9]+\.[0-9]+\.windows\.[0-9]+",
        "GIT_SIGNER_THUMBPRINT": r"[0-9a-fA-F]{40}",
        "GITHUB_CLIENT_ID": r"[a-zA-Z0-9]{8,64}",
        "GITHUB_ACCOUNT": r"(?!-)(?!.*--)[a-zA-Z0-9-]{1,39}(?<!-)",
        "SSH_HOST": r"[a-z0-9.-]{1,128}",
        "SSH_ACCOUNT": r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}",
    }
    for name in ("GIT_INSTALLER", "GIT_EXE", "GITHUB_GH", "SSH_CLIENT", "SSH_KNOWN_HOST"):
        patterns[name + "_SHA256"] = r"[a-f0-9]{64}"
    for name, pattern in patterns.items():
        value = pins.get("ALEPH_" + name, "")
        if not re.fullmatch(pattern, value) or value == "0" * 64:
            raise ValueError(f"invalid release pin {name}")
    host = pins["ALEPH_SSH_HOST"]
    if any(not label or len(label) > 63 or label.startswith("-") or label.endswith("-")
           for label in host.split(".")):
        raise ValueError("invalid SSH host")
    for role, pin in (("payload", "GIT_INSTALLER"), ("github", "GITHUB_GH"), ("hosts", "SSH_KNOWN_HOST")):
        path = source / WINDOWS_FILES[role]
        if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= 512 * 1024 * 1024:
            raise ValueError(f"invalid release file {role}")
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != pins[f"ALEPH_{pin}_SHA256"]:
                raise ValueError(f"wrong release digest {role}")
    records = source / WINDOWS_FILES["hosts"]
    if records.stat().st_size > 512:
        raise ValueError("oversized SSH record")
    record = records.read_bytes().decode("ascii").removesuffix("\n").removesuffix("\r")
    if not re.fullmatch(re.escape(host) + r" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI[A-Za-z0-9+/]{43}", record):
        raise ValueError("invalid SSH record")
    stage.mkdir()
    for name in WINDOWS_FILES.values():
        shutil.copyfile(source / name, stage / name)
    result = {"ALEPH_" + name: pins["ALEPH_" + name] for name in patterns}
    result["ALEPH_SSH_KNOWN_HOST"] = record
    return result


def stage_linux(bundle, expected, app):
    raw = bundle.read_bytes()
    if hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError("Linux identity deployment digest mismatch")
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as archive:
        entries = archive.getmembers()
        if sorted(entry.name for entry in entries) != sorted(LINUX_FILES) or any(
            not entry.isfile() or not entry.size for entry in entries
        ):
            raise ValueError("invalid Linux identity deployment")
        files = {entry.name: archive.extractfile(entry).read() for entry in entries}
    if b"ExecStart=/opt/Aleph/aleph-shell-identity" not in files[LINUX_FILES[1]].splitlines():
        raise ValueError("wrong identity service executable")
    for name, data in files.items():
        path = app / name
        with path.open("xb") as out:
            out.write(data)
        path.chmod(0o755 if name == LINUX_FILES[0] else 0o644)


def verify_windows_installation(directory, source, version):
    names = (*WINDOWS_FILES.values(), "aleph-install-helper.exe", "Aleph.exe", "aleph-server.exe",
             f"aleph-providers/computer-use/{version}/aleph-computer-use-provider.exe")
    for name in names:
        with (source / name).open("rb") as staged, (directory / name).open("rb") as installed:
            if hashlib.file_digest(staged, "sha256").digest() != hashlib.file_digest(installed, "sha256").digest():
                raise ValueError(f"changed installed member {name}")


def verify_members(archive, platform, version, source, signed_host=None):
    suffix = ".exe" if platform == "windows" else ""
    files = {"installer": "aleph-install-helper" + suffix}
    if platform == "windows":
        files.update(WINDOWS_FILES)
    if platform == "linux":
        files["payload"] = "aleph-release-info-package"
        files.update(zip(("helper", "service", "policy"), LINUX_FILES))
    with archive.open("rb") as stream:
        proofs = peer_digests(stream, platform + "-x86_64", version, guided=True)
    files = {role: source / name for role, name in files.items()}
    if signed_host:
        files.update(desktop=signed_host, core=source.parent / "release/aleph-server.exe",
                     provider=source.parent / "release/aleph-computer-use-provider.exe")
    for role, name in files.items():
        with name.open("rb") as binary:
            if proofs[role] != hashlib.file_digest(binary, "sha256").hexdigest():
                raise ValueError(f"changed guided member {name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(required=True, dest="command")
    stage = commands.add_parser("stage-linux")
    stage.add_argument("app", type=Path)
    commands.add_parser("stage-windows")
    installed = commands.add_parser("verify-windows-installation")
    installed.add_argument("directory", type=Path)
    verify = commands.add_parser("verify")
    verify.add_argument("archive", type=Path)
    verify.add_argument("platform", choices=("windows", "linux"))
    verify.add_argument("version")
    verify.add_argument("source", type=Path)
    verify.add_argument("--signed-host", type=Path)
    args = parser.parse_args()
    if args.command == "stage-windows":
        pins = stage_windows(Path("target/guided-input"), Path("target/guided-signed"), os.environ)
        with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
            for name, value in pins.items():
                print(f"{name}={value}", file=env)
    elif args.command == "verify-windows-installation":
        verify_windows_installation(args.directory, Path("target/nsh-out/Aleph"), Path("VERSION").read_text().strip())
    elif args.command == "stage-linux":
        stage_linux(Path(os.environ["ALEPH_LINUX_IDENTITY_BUNDLE"]), os.environ["ALEPH_LINUX_IDENTITY_SHA256"], args.app)
    else:
        verify_members(args.archive, args.platform, args.version, args.source, args.signed_host)
