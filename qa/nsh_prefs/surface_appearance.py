"""Run paired shared-ui-logic microbenchmarks on two local worktrees (Linux/macOS).

python3 qa/nsh_prefs/surface_appearance.py --base ../surface-base --candidate . \
    --out .superpowers/appearance/prefs

Only Rust preference operations are timed. The candidate also measures an atomic
write through notification and reread. Host rendering and transport are excluded.
"""

import argparse
import json
import math
import os
import platform
import shutil
import subprocess
from pathlib import Path

PAIRS = 5
SAMPLES = 100
WARMUP = 20
IDLE_SECONDS = 30
PROBE = Path(__file__).with_suffix(".rs")


def save(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def environment(directory):
    home = directory / "home"
    home.mkdir(mode=0o700, exist_ok=True)
    env = os.environ.copy()
    for name, default in (("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")):
        env[name] = str(Path(env.get(name) or Path.home() / default).resolve())
    env.update(
        HOME=str(home),
        ALEPH_HOME=str(home / ".aleph"),
        CARGO_BUILD_JOBS="1",
        CARGO_NET_OFFLINE="true",
        CARGO_TARGET_DIR=str(directory / "target"),
    )
    return env


def build(tree, directory, side):
    directory.mkdir()
    env = environment(directory)
    prefs = tree / "shared/ui_logic/src/prefs"
    features = []
    if side == "candidate":
        features.append("parser")
        if (prefs / "store.rs").is_file():
            features.append("watch")
    manifest = f"""[workspace]
[package]
name = "surface-probe"
version = "0.0.0"
edition = "2021"
[features]
default = {json.dumps(features)}
parser = []
watch = []
[dependencies]
shared-ui-logic = {{ path = {json.dumps(str(prefs.parents[1]))}, default-features = false }}
serde_json = "1"
libc = "0.2"
"""
    (directory / "Cargo.toml").write_text(manifest)
    (directory / "src").mkdir(exist_ok=True)
    shutil.copyfile(PROBE, directory / "src/main.rs")
    # Let Cargo prune a private copy for the standalone probe, offline.
    shutil.copyfile(tree / "Cargo.lock", directory / "Cargo.lock")
    info = {
        "tree": str(tree),
        "features": features,
        "head": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=tree, text=True
        ).strip(),
        "source_status": subprocess.check_output(
            [
                "git",
                "status",
                "--porcelain",
                "--",
                "Cargo.toml",
                "Cargo.lock",
                "shared",
            ],
            cwd=tree,
            text=True,
        ),
    }
    print(f"Building {side} {info['head'][:10]} in {directory}", flush=True)
    with (directory / "build.log").open("w") as log:
        subprocess.run(
            ["cargo", "build", "--offline", "--release"],
            cwd=directory,
            env=env,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    return info


def distribution(values):
    ordered = sorted(values)
    return {
        "n": len(values),
        **{f"p{p}": ordered[math.ceil(p * len(values) / 100) - 1] for p in (50, 95)},
    }


def summarize(runs):
    active = [r for r in runs if r["mode"] == "active"]
    idle = [r for r in runs if r["mode"] == "idle"]
    return {
        "latency_ns": {
            key: distribution([x for r in active for x in r["ns"][key]])
            for key in active[0]["ns"]
        },
        "active_peak_rss_bytes": max(r["peak_rss_bytes"] for r in active),
        "idle_peak_rss_bytes": max(r["peak_rss_bytes"] for r in idle),
        "idle_listener": idle[0]["listener"],
        "idle_cpu_us": distribution([r["cpu_us"] for r in idle]),
        "idle_cpu_percent_one_core": distribution(
            [100 * r["cpu_us"] / r["wall_us"] for r in idle]
        ),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("base", "candidate", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    trees = {side: getattr(args, side).resolve() for side in ("base", "candidate")}
    if out.is_relative_to(trees["base"]) or any(
        (out / side).exists() for side in trees
    ):
        parser.error("choose a fresh output directory outside the baseline tree")
    out.mkdir(parents=True, exist_ok=True)
    metadata = {
        "scope": "Shared Rust preferences CPU paths only. Latency uses monotonic wall time. "
        "Idle CPU covers the probe process, including a Desktop subscription when available. "
        "persist_notify_read includes atomic storage and local delivery. No host, RPC or rendering timing.",
        "platform": platform.platform(),
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "build": "cargo build --offline --release, CARGO_BUILD_JOBS=1, no default shared features",
        "pairs": PAIRS,
        "warmup_per_path": WARMUP,
        "samples_per_path": SAMPLES,
        "idle_seconds_per_run": IDLE_SECONDS,
        "percentiles": "pooled nearest rank",
        "sources": {
            side: build(tree, out / side, side) for side, tree in trees.items()
        },
    }
    save(out / "metadata.json", metadata)
    runs = []
    with (out / "runs.jsonl").open("w") as raw:
        for mode, params in (("active", [WARMUP, SAMPLES]), ("idle", [IDLE_SECONDS])):
            for pair in range(PAIRS):
                for side in list(trees) if pair % 2 == 0 else reversed(trees):
                    directory = out / side
                    binary = directory / "target/release/surface-probe"
                    print(f"{mode} {pair + 1}/{PAIRS} {side}", flush=True)
                    data = json.loads(
                        subprocess.check_output(
                            [binary, mode, *map(str, params)],
                            cwd=directory,
                            env=environment(directory),
                        )
                    )
                    run = dict(side=side, pair=pair + 1, mode=mode, **data)
                    raw.write(json.dumps(run) + "\n")
                    raw.flush()
                    runs.append(run)
    report = {side: summarize([r for r in runs if r["side"] == side]) for side in trees}
    save(out / "summary.json", report)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
