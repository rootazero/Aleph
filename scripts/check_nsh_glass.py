"""Build and exercise the standalone NSH example from an isolated source copy."""

from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / "packages/nsh-liquid-glass"
IMPORT = re.compile(r"""\b(?:from\s+|import\s*(?:\(\s*)?)['"]([^'"]+)['"]""")


def check():
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target, prefix="nsh-glass-") as temp:
        package = Path(temp) / "kit"
        shutil.copytree(PACKAGE, package, ignore=shutil.ignore_patterns(".nsh", "out", "target"))
        for file in package.rglob("*.ts*"):
            for source in IMPORT.findall(file.read_text(encoding="utf-8")):
                if source in ("nsh", "nsh/base") or (
                    file.parent == package / "example" and source in ("nsh/test", "nsh/desktop")
                ):
                    continue
                if not source.startswith(".") or not (file.parent / source).resolve().is_relative_to(package):
                    raise SystemExit(f"{file.relative_to(package)} depends on {source}")
        for command in ("check", "test"):
            subprocess.run(["nsh", command, "example"], cwd=package, check=True)
        for entry, output in (("example", "out"), ("example/Mobile.tsx", "mobile")):
            subprocess.run(["nsh", "build", "-o", output, entry], cwd=package, check=True)
            if not (package / output / "bundle.js").stat().st_size:
                raise SystemExit(f"Empty bundle for {entry}")
        print("Isolated NSH glass example passed")


if __name__ == "__main__":
    check()
