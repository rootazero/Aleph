#!/usr/bin/env python3
"""Reproduce the plugin-ingestion corpus and record matched CLI/probe trials."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


LAYOUTS = (
    "claude-toml", "claude-json", "aleph-toml", "codex", "cursor",
    "conventional", "pi", "dsh",
)


def write(root, relative, content):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def plant(root, copies):
    for layout in LAYOUTS:
        for index in range(copies):
            name = f"bench-{layout}-{index:02}"
            pkg = root / name
            json_manifest = json.dumps({"name": name, "description": name}) + "\n"
            toml_manifest = (
                f'[plugin]\nid = "{name}"\nname = "{name}"\nversion = "1.0.0"\nkind = "static"\n'
            )
            if layout == "claude-toml":
                write(pkg, ".claude-plugin/plugin.toml", f'name = "{name}"\ndescription = "{name}"\n')
            elif layout == "claude-json":
                write(pkg, ".claude-plugin/plugin.json", json_manifest)
            elif layout == "aleph-toml":
                write(pkg, "aleph.plugin.toml", toml_manifest)
            elif layout in ("codex", "cursor"):
                write(pkg, f".{layout}-plugin/plugin.json", json_manifest)
            elif layout == "pi":
                write(pkg, "package.json", json.dumps({
                    "name": name, "keywords": ["pi-package"],
                    "pi": {"skills": ["./skills"], "prompts": ["./prompts"]},
                }) + "\n")
                write(pkg, "prompts/describe.md", "---\ndescription: Describe\n---\nDescribe the sample.\n")
            elif layout == "dsh":
                write(pkg, "package.json", json.dumps({
                    "name": name, "dsh": {"bundle": {"patch": "./cordis.patch.yml"}},
                }) + "\n")
                write(pkg, "cordis.patch.yml", "[]\n")
            write(pkg, "skills/example/SKILL.md", (
                "---\nname: example\ndescription: Example skill\n---\nDescribe the sample.\n"
            ))


def digest(root):
    result = hashlib.sha256()
    for file in sorted(root.rglob("*")):
        if file.is_symlink():
            raise ValueError(f"Fixture contains a symlink: {file}")
        if file.is_file():
            for value in (file.relative_to(root).as_posix().encode(), file.read_bytes()):
                result.update(len(value).to_bytes(8, "big"))
                result.update(value)
    return result.hexdigest()


def timed_process(argv, env, cwd, required_output=()):
    started = time.perf_counter_ns()
    result = subprocess.run(argv, env=env, cwd=cwd, capture_output=True, text=True, timeout=30)
    duration = time.perf_counter_ns() - started
    if result.returncode:
        raise RuntimeError(f"{argv[0]} exited {result.returncode}\n{result.stderr}")
    loaded = set()
    for line in result.stdout.splitlines():
        fields = line.split(maxsplit=3)
        if len(fields) >= 3 and fields[2] == "loaded":
            loaded.add(fields[0])
    missing = sorted(set(required_output) - loaded)
    if missing:
        raise RuntimeError(f"Process did not load expected plugins: {missing}\n{result.stdout}\n{result.stderr}")
    return duration, result.stdout


def local_git_source(fixture, scratch):
    package = min(fixture.iterdir())
    source = scratch / package.name
    shutil.copytree(package, source)
    git = ["git", "-c", "core.hooksPath=/dev/null", "-C", source]
    subprocess.run([*git, "init", "-q"], check=True, capture_output=True)
    subprocess.run([*git, "add", "--all"], check=True, capture_output=True)
    subprocess.run([
        *git, "-c", "user.name=Aleph QA", "-c", "user.email=qa@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Plugin fixture",
    ], check=True, capture_output=True)
    return source.as_uri()


def run_case(variants, fixture, repetitions, scratch):
    home = scratch / "home"
    installed = home / "plugins/installed"
    installed.parent.mkdir(parents=True)
    requests = sorted(file.name for file in fixture.iterdir() if file.is_dir())
    shutil.copytree(fixture, installed)
    env = {**os.environ, "HOME": str(home), "ALEPH_HOME": str(home), "NO_COLOR": "1"}
    source = local_git_source(fixture, scratch)
    trials = {
        label: {"cli_discovery_ns": [], "cli_install_ns": [], "probe": []}
        for label, _, _ in variants
    }
    for index in range(repetitions):
        order = variants if index % 2 == 0 else reversed(variants)
        for label, server, probe in order:
            measure_trial(trials[label], server, probe, installed, source, requests, env,
                          scratch, scratch / f"install-{label}-{index}")
    return {
        label: {"package_count": len(requests), "fixture_sha256": digest(fixture), **samples}
        for label, samples in trials.items()
    }


def measure_trial(trials, server, probe, installed, source, requests, env, scratch, install_home):
    elapsed, _ = timed_process([server, "plugins", "list"], env, scratch, requests)
    trials["cli_discovery_ns"].append(elapsed)
    install_env = {**env, "ALEPH_HOME": str(install_home)}
    elapsed, _ = timed_process([server, "plugins", "install", source], install_env, scratch)
    trials["cli_install_ns"].append(elapsed)
    timed_process([server, "plugins", "list"], install_env, scratch, requests[:1])
    if probe:
        _, output = timed_process([
            probe, "--exact", "extension::manifest::bench::measure_ingestion", "--ignored", "--nocapture",
        ], {**env, "ALEPH_PLUGIN_BENCH_ROOT": str(installed)}, scratch)
        prefix = "plugin_ingestion_sample="
        samples = [json.loads(line[len(prefix):]) for line in output.splitlines() if line.startswith(prefix)]
        if len(samples) != 1 or samples[0]["package_count"] != len(requests):
            raise RuntimeError("Probe did not report one complete sample")
        trials["probe"].append(samples[0])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--plant", action="store_true", help="Create single and mixed fixtures")
    parser.add_argument("--server", type=Path)
    parser.add_argument("--probe", type=Path, help="alephcore lib-test executable containing the ignored probe")
    parser.add_argument("--repetitions", type=int, default=9)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--compare", type=Path, help="Require matching fixtures in this earlier output")
    parser.add_argument("--baseline-server", type=Path, help="Interleave trials with this archived server")
    parser.add_argument("--baseline-probe", type=Path)
    parser.add_argument("--baseline-output", type=Path)
    args = parser.parse_args()
    if args.plant:
        args.fixture.mkdir(parents=True, exist_ok=False)
        plant(args.fixture / "mixed", 24)
        plant(args.fixture / "one-per-layout", 1)
        return
    if not args.server or not args.output or args.repetitions < 1:
        parser.error("measurement requires --server, --output, and at least one repetition")
    variants = [("candidate", args.server.resolve(), args.probe.resolve() if args.probe else None)]
    outputs = {"candidate": args.output}
    if args.baseline_server:
        if not args.baseline_output or args.baseline_output.resolve() == args.output.resolve():
            parser.error("interleaved trials require a separate --baseline-output")
        if bool(args.probe) != bool(args.baseline_probe):
            parser.error("provide probes for both servers or neither server")
        variants.insert(0, ("baseline", args.baseline_server.resolve(),
                            args.baseline_probe.resolve() if args.baseline_probe else None))
        outputs["baseline"] = args.baseline_output
    elif args.baseline_probe or args.baseline_output:
        parser.error("baseline options require --baseline-server")
    fixtures = {"mixed": args.fixture / "mixed"}
    fixtures.update({f"single-{layout}": args.fixture / "one-per-layout" / f"bench-{layout}-00"
                     for layout in LAYOUTS})
    reports = {label: {} for label in outputs}
    compare = json.loads(args.compare.read_text())["cases"] if args.compare else None
    for name, fixture in fixtures.items():
        with tempfile.TemporaryDirectory(prefix="aleph-plugin-bench-") as temporary:
            scratch = Path(temporary)
            if name.startswith("single-"):
                parent = scratch / "fixture"
                shutil.copytree(fixture, parent / fixture.name)
                fixture = parent
            if compare is not None and compare[name]["fixture_sha256"] != digest(fixture):
                raise ValueError(f"Fixture digest changed for {name}")
            for label, samples in run_case(variants, fixture, args.repetitions, scratch).items():
                reports[label][name] = samples
    for label, output in outputs.items():
        output.write_text(json.dumps({"cases": reports[label]}, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
