"""Measure scripted control costs. Run in the checkout under test."""
import argparse
import json
import platform
import subprocess
from pathlib import Path


def summarize(samples):
    if not samples or min(samples) <= 0:
        raise ValueError("expected positive timing samples")
    values = sorted(samples)
    return dict(n=len(values), p50_ns=values[(len(values)-1)//2],
                p95_ns=values[(95*len(values)-1)//100])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--label", choices=["baseline", "after"], required=True)
    args = parser.parse_args()

    def run(*cmd):
        return subprocess.check_output(cmd, cwd=args.root, text=True)

    cmd = "cargo test --locked --release -p aleph-harness-runtime --test control -- --ignored --nocapture".split()
    samples, calls = {}, {}
    for line in run(*cmd).splitlines():
        if line.startswith("sample "):
            _, name, ns, steps = line.split()
            samples.setdefault(name, []).append(int(ns))
            calls[name] = int(steps)
    if set(samples) != {"answer", "tool", "retry", "many", "history"} or any(
            len(v) != 1000 for v in samples.values()):
        raise ValueError("incomplete run")
    lines = dict(rust=0, harness=0)
    for file in run("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.rs").split("\0"):
        p = args.root / file
        if not p.is_file() or {"tests", "examples", "benches", "test", "archive"}.intersection(Path(file).parts) or file.endswith(("tests.rs", "_test.rs")):
            continue
        n = len(p.read_bytes().splitlines())
        lines["rust"] += n
        if file.startswith(("src/harness/", "crates/aleph-harness-runtime/src/", "crates/aleph-subagents-provider/src/")):
            lines["harness"] += n
    data = dict(label=args.label, revision=run("git", "rev-parse", "HEAD").strip(),
                machine=platform.platform(), rust=run("rustc", "-V").strip(), command=cmd,
                lines=lines, real_service=None, scripted_calls=calls, success=1.0,
                timing={k: summarize(v) for k, v in samples.items()})
    print(json.dumps(data, ensure_ascii=False))
    out = args.root / "graphify-out"
    out.mkdir(exist_ok=True)
    (out / f"{args.label}.json").write_text(json.dumps(dict(data, samples=samples)))


if __name__ == "__main__":
    main()
