#!/usr/bin/env python3
"""Recreate the matcher comparison from the pinned Aleph baseline source."""

from pathlib import Path
from statistics import median
import shutil
import subprocess
import tempfile

BENCH = Path(__file__).resolve().parent
REPO = BENCH.parents[4]
BASELINE = "ddc1ca9d0c"


def source(path):
    return subprocess.check_output(["git", "show", f"{BASELINE}:{path}"], cwd=REPO, text=True)


def item(text, prefix, suffix="\n}"):
    start = text.index(prefix)
    end = text.index(suffix, start) + len(suffix)
    return text[start:end]


def prepare(project):
    src = project / "src"
    src.mkdir()
    shutil.copyfile(BENCH / "Cargo.toml", project / "Cargo.toml")
    (project / "Cargo.lock").write_text(source("Cargo.lock"))
    for path in (
        "src/config/types/policies/tool_permissions.rs",
        "crates/aleph-sandbox-provider-ipc/src/safe_regex.rs",
    ):
        (src / Path(path).name).write_text(source(path))

    agents = source("src/extension/types/agents.rs")
    action = item(agents, '#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]\n#[serde(rename_all = "lowercase")]\npub enum PermissionAction')
    glob_key = item(source("crates/aleph-skills-parser/src/frontmatter.rs"), "pub fn is_glob_pattern(")
    approval = source("src/approval/config.rs")
    matcher = [
        item(approval, "fn glob_to_regex_str(").replace("fn ", "pub fn ", 1),
        item(approval, "const GLOB_CACHE_MAX:", ";\n"),
        item(approval, "fn cached_glob_regex(").replace("fn ", "pub fn ", 1),
        item(approval, "pub fn matches_glob("),
        item(approval, "pub fn try_matches_glob("),
    ]
    modules = [
        "extern crate self as aleph_skills_parser;",
        f"mod frontmatter {{ {glob_key} }}",
        f"mod extension {{ use serde::{{Serialize, Deserialize}}; use schemars::JsonSchema; {action} }}",
        "mod sync_primitives { pub use std::sync::Mutex; }",
        '#[path = "safe_regex.rs"] pub mod safe_regex; mod security { pub use super::safe_regex; }',
        'mod approval { use std::collections::HashMap; use tracing::error; '
        'fn redact_target(_: &str) -> &\'static str { "[synthetic fixture]" }\n'
        + "\n".join(matcher) + "\n}",
        "mod tool_permissions;",
    ]
    (src / "main.rs").write_text("\n".join(modules) + "\n" + (BENCH / "matcher.rs").read_text())


def run(project):
    subprocess.run(["cargo", "build", "--offline", "--release"], cwd=project, check=True)
    probe = project / "target" / "release" / "aleph-tool-policy-baseline"
    for args in (["--baseline"], []):
        subprocess.run([probe, *args], cwd=project, check=True)
    for size in (8, 32, 64):
        for candidate in ("legacy", "ordered", "set"):
            elapsed = []
            for _ in range(31):
                result = subprocess.check_output([probe, "--first", candidate, str(size)], text=True)
                elapsed.append(int(result.strip()))
            print(f"rules={size} {candidate} fresh-process n=31 "
                  f"p50={median(elapsed)}ns p95={sorted(elapsed)[29]}ns", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="aleph-matcher-") as directory:
        project = Path(directory)
        prepare(project)
        run(project)
