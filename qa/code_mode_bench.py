#!/usr/bin/env python3
"""Build and run the Code Mode local benchmark without building Aleph Core."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parent.parent


def manifest() -> str:
    with (ROOT / "Cargo.lock").open("rb") as lock:
        packages = tomllib.load(lock)["package"]
    versions = {}
    for name in ("rquickjs", "serde_json", "tokio"):
        matches = [item["version"] for item in packages if item["name"] == name]
        if len(matches) != 1:
            raise RuntimeError(f"Expected one pinned version of {name} in Cargo.lock")
        versions[name] = matches[0]
    return f'''[package]
name = "code-mode-bench"
version = "0.0.0"
edition = "2021"

[dependencies]
rquickjs = {{ version = "={versions['rquickjs']}", default-features = false, features = ["std"] }}
serde_json = "={versions['serde_json']}"
tokio = {{ version = "={versions['tokio']}", features = ["sync"] }}

[profile.dev]
debug = 0
opt-level = 1
'''


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="Use the local Cargo cache.")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aleph-code-mode-bench-") as workspace:
        workspace = Path(workspace)
        (workspace / "src").mkdir()
        (workspace / "Cargo.toml").write_text(manifest(), encoding="utf-8")
        source = (ROOT / "qa/code_mode_bench.rs").read_text(encoding="utf-8")
        runtime = ROOT / "src/capability/codemode/runtime.rs"
        # Keep the source path in Rust source, separate from the shell and Cargo arguments.
        binding = f'#[allow(dead_code)]\n#[path = {json.dumps(runtime.as_posix(), ensure_ascii=False)}]\nmod runtime;\n'
        (workspace / "src/main.rs").write_text(source + "\n" + binding, encoding="utf-8")
        command = ["cargo", "run", "--quiet", "--jobs", "1"]
        if args.offline:
            command.append("--offline")
        command.extend(("--", str(workspace / "fixture")))
        subprocess.run(command, cwd=workspace, check=True)


if __name__ == "__main__":
    main()
