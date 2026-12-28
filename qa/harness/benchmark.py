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


CALLS = {"answer": 0, "tool": 1, "retry": 2, "many": 32, "history": 1}


def measure(output):
    samples = {name: [] for name in CALLS}
    for line in output.splitlines():
        if line.startswith("sample "):
            _, name, ns, steps = line.split()
            if name not in CALLS or int(steps) != CALLS[name]:
                raise ValueError(f"unexpected workload: {line}")
            samples[name].append(int(ns))
    if any(len(v) != 1000 for v in samples.values()):
        raise ValueError("incomplete run")
    return samples


def paired(root, programs):
    groups = {label: {case: [] for case in CALLS} for label in programs}
    for i in range(20):
        order = programs if i % 2 == 0 else reversed(programs)
        for label in order:
            output = subprocess.check_output(
                [programs[label], "--ignored", "--nocapture"], cwd=root, text=True)
            for case, values in measure(output).items():
                groups[label][case].extend(values)
    for label, cases in groups.items():
        print(label, {case: summarize(values) for case, values in cases.items()})
    out = root / "target/qa/harness"
    out.mkdir(parents=True, exist_ok=True)
    (out / "paired.json").write_text(json.dumps(groups))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--label", choices=["baseline", "after"])
    mode.add_argument("--paired", nargs=2, metavar=("BEFORE", "AFTER"), type=Path)
    args = parser.parse_args()
    if args.paired:
        return paired(args.root, dict(zip(("baseline", "after"), args.paired)))

    def run(*cmd):
        return subprocess.check_output(cmd, cwd=args.root, text=True)

    cmd = "cargo test --locked --release -p aleph-harness-runtime --test control -- --ignored --nocapture".split()
    samples = measure(run(*cmd))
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
                lines=lines, real_service=None, scripted_calls=CALLS, success=1.0,
                timing={k: summarize(v) for k, v in samples.items()})
    print(json.dumps(data, ensure_ascii=False))
    out = args.root / "target/qa/harness"
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{args.label}.json").write_text(json.dumps(dict(data, samples=samples)))


if __name__ == "__main__":
    main()
