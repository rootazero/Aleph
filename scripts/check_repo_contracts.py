"""Check instruction sources, golden fixture line endings and Panel module names."""

import subprocess
from pathlib import Path, PurePosixPath


ROOT = Path(__file__).resolve().parent.parent
CLAUDE_IMPORT = "@AGENTS.md"
PANEL_MODULES = "interfaces/panel/modules"
MODULE_SUFFIXES = {".ts", ".tsx", ".js", ".jsx"}


def has_claude_import(root):
    entry = root / "CLAUDE.md"
    return (
        (root / "AGENTS.md").is_file()
        and entry.is_file()
        and entry.read_text(encoding="utf-8").strip() == CLAUDE_IMPORT
    )


def errors(root):
    if not has_claude_import(root):
        yield "Root CLAUDE.md must import AGENTS.md as its sole instruction source."

    fixtures = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "*.golden.txt"], cwd=root
    )
    for name in fixtures.decode("utf-8").split("\0"):
        if not name:
            continue
        attrs = subprocess.check_output(
            ["git", "check-attr", "-z", "text", "eol", "--", name], cwd=root
        ).split(b"\0")
        if attrs[2] != b"set" or attrs[5] != b"lf":
            yield f"Golden fixture must use text eol=lf: {name}"

    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", PANEL_MODULES], cwd=root)
    modules = {}
    for name in tracked.decode("utf-8").split("\0"):
        path = PurePosixPath(name)
        if path.suffix.casefold() not in MODULE_SUFFIXES:
            continue
        key = path.with_suffix("").as_posix().casefold()
        if other := modules.get(key):
            yield f"Ambiguous Panel module import: {other} and {path}"
        else:
            modules[key] = path


def main():
    failures = list(errors(ROOT))
    for failure in failures:
        print(failure)
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
