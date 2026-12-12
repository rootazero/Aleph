#!/usr/bin/env python3
"""Replay SQLite Workflow settlement and compare sweep timings across checkouts."""

import argparse
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def build(workspace, source, side, output, offline):
    harness = HERE / "store_probe"
    manifest = (harness / "Cargo.toml").read_text()
    manifest = manifest.replace('"fallible_uint"', '"fallible_uint", "trace"')
    manifest = manifest.replace(
        "[profile.release]", 'tracing-subscriber = "0.3"\n\n[profile.release]'
    )
    (workspace / "Cargo.toml").write_text(manifest)
    shutil.copyfile(harness / "build.rs", workspace / "build.rs")
    shutil.copyfile(source / "Cargo.lock", workspace / "Cargo.lock")
    lib = (harness / "src/lib.rs").read_text()
    lib = lib.replace(
        "pub mod gateway {",
        """pub mod gateway {
    pub use crate::workflow_probe::{channel, event_emitter};
    pub mod channel_registry {
        pub use crate::workflow_probe::channel::Recorder as ChannelRegistry;
    }""",
    )
    lib = lib.replace(
        "pub mod workflow {",
        "pub mod workflow {\n    pub use crate::workflow_probe::workflow_metadata::*;\n    pub use compile::{WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY};",
    )
    lib += """
mod workflow_probe;
pub use workflow_probe::run;
mod loop_graph {
    pub mod service {
        pub async fn notify_workflow_settled(_: &str) -> bool { true }
    }
}
"""
    (workspace / "src/lib.rs").write_text(lib)
    compile_rs = (source / "src/workflow/compile.rs").read_text()
    keys = re.findall(
        r"^pub const (?:WORKFLOW_(?:NAME|ORIGIN|NOTIFIED|NOTIFIED_BY)_KEY|NOTIFIED_BY_(?:CANCEL|SETTLE)):.+;$",
        compile_rs,
        re.MULTILINE,
    )
    origin = compile_rs.split("pub fn workflow_origin(", 1)[1].split("\n}", 1)[0]
    (workspace / "src/workflow_metadata.rs").write_text(
        "\n".join(keys) + "\npub fn workflow_origin(" + origin + "\n}\n"
    )
    settle = source / "src/teams/dispatcher/schedule/settle.rs"
    probe = (
        (HERE / "workflow_probe.rs")
        .read_text()
        .replace("SETTLE_SOURCE", json.dumps(str(settle), ensure_ascii=False))
    )
    (workspace / "src/workflow_probe.rs").write_text(probe)
    (workspace / "src/main.rs").write_text(
        '#[tokio::main(flavor = "current_thread")] async fn main() { coordination_probe::run().await; }\n'
    )
    target = output.parent / "workflow-probe-target"
    env = dict(os.environ, ALEPH_PROBE_SOURCE=str(source), CARGO_TARGET_DIR=str(target))
    cargo = ["cargo", "--offline"] if offline else ["cargo"]
    with (output / f"{side}-build.log").open("w") as log:
        subprocess.run(
            [*cargo, "build", "--release", "-j", "1"],
            cwd=workspace,
            env=env,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    with (output / f"{side}-tests.log").open("w") as log:
        subprocess.run(
            [*cargo, "test", "--release", "-j", "1", "--lib"],
            cwd=workspace,
            env=env,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    binary_name = "coordination-probe.exe" if os.name == "nt" else "coordination-probe"
    executable = output / f"{side}-{binary_name}"
    shutil.copy2(target / "release" / binary_name, executable)
    return executable


def summarize(samples):
    durations = sorted(value for run in samples for value in run["ns"])
    queries = {
        role: {"calls_per_sweep": query["calls_per_sweep"], "plan": query["plan"]}
        for role, query in samples[0]["queries"].items()
    }
    return {
        "n": len(durations),
        "p50_ns": statistics.median(durations),
        "p95_ns": durations[math.ceil(len(durations) * 0.95) - 1],
        "run_p50_ns": [statistics.median(run["ns"]) for run in samples],
        "failures": sum(run["failures"] for run in samples),
        "queries": queries,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--baseline", type=lambda value: Path(value).resolve(), required=True
    )
    parser.add_argument("--candidate", type=lambda value: Path(value).resolve())
    parser.add_argument(
        "--output", type=lambda value: Path(value).resolve(), required=True
    )
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--compare-index", action="store_true",
                        help="Also compare the candidate large sweep with its index removed")
    args = parser.parse_args()
    if args.compare_index and not args.candidate:
        parser.error("--compare-index requires --candidate")
    args.output.mkdir(parents=True, exist_ok=False)
    sources = {"baseline": args.baseline}
    if args.candidate:
        sources["candidate"] = args.candidate
    with tempfile.TemporaryDirectory(prefix="aleph-workflow-probe-") as scratch:
        workspace = Path(scratch)
        (workspace / "src").mkdir()
        binaries = {
            side: build(workspace, source, side, args.output, args.offline)
            for side, source in sources.items()
        }
    summary = {
        side: {
            "commit": subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=source, text=True
            ).strip()
        }
        for side, source in sources.items()
    }
    for side, binary in binaries.items():
        raw = subprocess.check_output([binary, "replay", side], text=True)
        (args.output / f"{side}-replay.json").write_text(raw)
        summary[side]["replay"] = json.loads(raw)
    if args.candidate:
        for workload in ("small", "large", "small-malformed", "large-malformed"):
            samples = {side: [] for side in binaries}
            for index in range(6):
                order = list(binaries) if index % 2 == 0 else list(reversed(binaries))
                for side in order:
                    raw = subprocess.check_output(
                        [binaries[side], workload, side], text=True
                    )
                    (args.output / f"{workload}-{side}-{index + 1}.json").write_text(
                        raw
                    )
                    samples[side].append(json.loads(raw))
            for side, runs in samples.items():
                summary[side][workload] = summarize(runs)
    if args.compare_index:
        samples = {"indexed": [], "without-index": []}
        for index in range(2):
            order = list(samples) if index == 0 else list(reversed(samples))
            for side in order:
                raw = subprocess.check_output(
                    [binaries["candidate"], "large", "candidate", side], text=True
                )
                (args.output / f"index-{side}-{index + 1}.json").write_text(raw)
                samples[side].append(json.loads(raw))
        summary["index_comparison"] = {side: summarize(runs) for side, runs in samples.items()}
    raw = json.dumps(summary, indent=2) + "\n"
    (args.output / "summary.json").write_text(raw)
    print(raw, end="")


if __name__ == "__main__":
    main()
