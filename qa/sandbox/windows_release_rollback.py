"""Verify Windows standalone Sandbox release installation and selector rollback.

All assets are local fixtures. Run in an operator-owned QA directory with
production-compatible ancestor permissions. The installer performs its usual
DACL, immutable-revision, executable digest, and selector checks.
"""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import uuid


TRIPLE = "x86_64-pc-windows-msvc"
KINDS = ("terminal", "webhook", "graph", "sandbox")
VERSIONS = ("26.9.1", "26.9.2")


def stage_assets(root, revision, *, kinds=KINDS, corrupt_sandbox=False):
    release = root / f"v{revision}"
    release.mkdir(exist_ok=True)
    contents = [revision + " 1" * len(kinds)]
    names = ["aleph-server", *(f"aleph-{kind}-provider" for kind in kinds)]
    for name in names:
        filename = f"{name}-{TRIPLE}.exe"
        payload = f"{revision} {name}\n".encode()
        digest = hashlib.sha256(payload).hexdigest()
        contents.append(f"{digest} {filename}")
        if corrupt_sandbox and name == "aleph-sandbox-provider":
            payload += b"damaged download"
        (release / filename).write_bytes(payload)
    (release / f"aleph-checksums-{TRIPLE}.txt").write_text("\n".join(contents) + "\n", encoding="utf-8")


def validate_installation(destination, revision, kinds=KINDS):
    for kind in kinds:
        provider = destination / "aleph-providers" / kind
        assert (provider / "default-revision").read_text().strip() == revision, provider
        executable = provider / revision / f"aleph-{kind}-provider.exe"
        payload = executable.read_bytes()
        assert payload == f"{revision} aleph-{kind}-provider\n".encode(), executable
        manifest = json.loads((executable.parent / "manifest.json").read_text())
        assert manifest == {
            "platform": "windows-x86_64",
            "protocol": 1,
            "revision": revision,
            "sha256": hashlib.sha256(payload).hexdigest(),
        }, manifest
    assert (destination / "aleph-server.exe").read_bytes() == f"{revision} aleph-server\n".encode()
    assert set(kinds) == {p.name for p in (destination / "aleph-providers").iterdir()}


def install(wrapper, env, destination, revision, error=None):
    result = subprocess.run(
        ["pwsh", "-NoProfile", "-Command", wrapper],
        env={**env, "ALEPH_INSTALL_DIR": str(destination), "ALEPH_VERSION": f"v{revision}"},
        capture_output=True, text=True, timeout=30, check=False,
    )
    if error is None:
        assert result.returncode == 0, result.stdout + result.stderr
    else:
        assert result.returncode != 0 and error in result.stderr, result.stdout + result.stderr
    print(f"destination={destination.name} requested={revision} exit={result.returncode}")


@contextmanager
def fixture_directory(parent):
    # Inherit the operator-owned QA directory's DACL. Python 3.14 applies
    # a separate Windows DACL when tempfile creates a mode-0700 directory.
    path = parent / f"aleph-sandbox-install-{uuid.uuid4().hex}"
    path.mkdir()
    try:
        yield path.resolve()
    finally:
        shutil.rmtree(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work-root", type=Path, required=True)
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows is required")
    args.work_root.mkdir(parents=True, exist_ok=True)
    installer = Path(__file__).resolve().parents[2] / "scripts" / "install.ps1"
    wrapper = """
        function Invoke-WebRequest {
            param([switch]$UseBasicParsing, [string]$Uri, [string]$OutFile)
            $parts = ([uri]$Uri).Segments
            $tag = $parts[-2].TrimEnd('/')
            if ($tag -ne $env:ALEPH_VERSION) { throw "Unexpected test asset tag: $tag" }
            $asset = Join-Path (Join-Path $env:ALEPH_QA_ASSETS $tag) $parts[-1]
            Copy-Item -LiteralPath $asset -Destination $OutFile
        }
        & $env:ALEPH_QA_INSTALLER
    """
    with fixture_directory(args.work_root) as root:
        assets = root / "assets"
        assets.mkdir()
        destination = root / "installed"
        first, second = VERSIONS
        stage_assets(assets, first)
        stage_assets(assets, second, corrupt_sandbox=True)
        env = {
            **os.environ,
            "ALEPH_AUTOSTART": "0",
            "NO_COLOR": "1",
            "ALEPH_QA_ASSETS": str(assets),
            "ALEPH_QA_INSTALLER": str(installer),
        }
        install(wrapper, env, destination, first)
        validate_installation(destination, first)
        install(wrapper, env, destination, second, "SHA-256 mismatch")
        validate_installation(destination, first)
        stage_assets(assets, second)

        sandbox = destination / "aleph-providers" / "sandbox"
        manifest = sandbox / first / "manifest.json"
        original = manifest.read_bytes()
        incompatible = json.loads(original)
        incompatible["protocol"] = 2
        manifest.write_text(json.dumps(incompatible, separators=(",", ":")) + "\n", encoding="utf-8")
        try:
            install(wrapper, env, destination, second, "Incumbent manifest or protocol is incompatible")
        finally:
            manifest.write_bytes(original)
        validate_installation(destination, first)

        install(wrapper, env, destination, second)
        validate_installation(destination, second)
        install(wrapper, env, destination, first)
        validate_installation(destination, first)
        assert all((sandbox / version / "aleph-sandbox-provider.exe").is_file() for version in VERSIONS)

        for index, kinds in enumerate((KINDS[:2], KINDS[:3]), start=1):
            revision = f"26.8.{index}"
            stage_assets(assets, revision, kinds=kinds)
            legacy = root / f"legacy-{len(kinds)}-providers"
            install(wrapper, env, legacy, revision)
            validate_installation(legacy, revision, kinds)


if __name__ == "__main__":
    main()
