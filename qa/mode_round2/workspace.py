#!/usr/bin/env python3
"""Run Debian Cargo suites in bounded batches, retaining per-binary inventories and logs."""

import argparse
import hashlib
import itertools
import json
import os
import re
from .evidence import inventory, results
from pathlib import Path
import shutil
import subprocess
import time


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_outputs(listing, ignored, run):
    def blocks(text, end):
        text = re.sub(
            r"^all doctests ran in \d+\.\d+s; merged doctests compilation took \d+\.\d+s$",
            "",
            text,
            flags=re.M,
        )
        matches = list(re.finditer(end, text, re.M))
        if not matches or text[matches[-1].end() :].strip():
            raise ValueError("missing or incomplete test output")
        return [
            text[start : match.end()]
            for start, match in zip([0] + [m.end() for m in matches], matches)
        ]

    footer = r"^\d+ tests?, 0 benchmarks?$"
    for names, skips, output in zip(
        blocks(listing, footer),
        blocks(ignored, footer),
        blocks(run, r"^test result: .*?$"),
        strict=True,
    ):
        expected, skipped = inventory(names), inventory(skips)
        output = re.sub(
            r" - (?:should panic|compile)(?= \.\.\. ok$)", "", output, flags=re.M
        )
        observed = list(results(output, len(expected)))
        if (
            len(observed) != len(expected)
            or set(observed) != {(name, name in skipped) for name in expected}
            or skipped - expected
        ):
            raise ValueError("test or ignored inventory mismatch")


def batches(core, size):
    default, helpers = [], []
    for target in core["targets"]:
        if target["kind"] == ["test"]:
            features = set(target.get("required-features", []))
            if features - {"test-helpers"}:
                raise ValueError(f"unknown feature selection {target}")
            (helpers if features else default).append(target["name"])
    for label, items, flags in [
        ("default", default, []),
        ("helpers", helpers, ["--features", "test-helpers"]),
    ]:
        for start in range(0, len(items), size):
            names = items[start : start + size]
            yield (
                label + str(start),
                [
                    "-p",
                    "alephcore",
                    *flags,
                    *(arg for name in names for arg in ("--test", name)),
                ],
                names,
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--core", type=Path, help="Pinned Core unit test executable")
    parser.add_argument("--batch", type=int, default=12)
    parser.add_argument(
        "--discard-fresh",
        action="store_true",
        help="Remove freshly linked integration binaries after testing in a dedicated target directory",
    )
    args = parser.parse_args()
    if not os.environ.get("CARGO_TARGET_DIR") or args.batch < 1:
        parser.error("set an isolated CARGO_TARGET_DIR and a positive batch size")
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir()
    # Keep Unix socket paths independent of the suite name and build directory.
    temp_root = Path(os.environ.get("ALEPH_QA_TMP_ROOT", out / "tmp")).resolve()
    temp_root.mkdir(mode=0o700)
    trials = itertools.count(1)
    failures = []
    env = dict(
        os.environ,
        CARGO_BUILD_JOBS="1",
        RUST_TEST_THREADS="1",
        RUST_MIN_STACK="134217728",
    )
    for name in "CARGO_HOME RUSTUP_HOME".split():
        env.setdefault(name, str(Path.home() / ("." + name.lower().split("_")[0])))
    env["CARGO_NET_OFFLINE"] = "true"

    def run(key, cmd, cwd=Path.cwd(), isolated=False):
        local = env.copy()
        if isolated:
            for name in "HOME ALEPH_HOME TMPDIR XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME XDG_RUNTIME_DIR".split():
                if name == "TMPDIR":
                    folder = temp_root / str(next(trials))
                else:
                    folder = out / key / (".aleph" if name == "ALEPH_HOME" else name)
                folder.mkdir(mode=0o700, parents=True)
                local[name] = str(folder)
        path = out / (key + ".out")
        start = time.monotonic()
        with path.open("xb") as stdout, path.with_suffix(".err").open("xb") as stderr:
            try:
                code = subprocess.run(
                    cmd, stdout=stdout, stderr=stderr, env=local, cwd=cwd, timeout=14400
                ).returncode
            except subprocess.TimeoutExpired:
                code = 124
        if code:
            failures.append(key)
        with (out / "index.jsonl").open("a") as log:
            print(
                json.dumps(
                    dict(
                        key=key,
                        exit=code,
                        elapsed=time.monotonic() - start,
                        sha256=digest(path),
                    )
                ),
                file=log,
            )
        print(key, code, flush=True)
        return path, code

    def check(key):
        try:
            verify_outputs(
                *[
                    (out / f"{key}-{suffix}.out").read_text(encoding="utf8")
                    for suffix in ("all", "ignored", "run")
                ]
            )
        except ValueError as exc:
            print(key, exc, flush=True)
            failures.append(key + "-inventory")

    def suite(key, exe, cwd):
        before = digest(exe)
        with (out / "pins").open("a") as log:
            print(key, before, file=log)
        if exe.name.startswith("plugin_lifecycle_roundtrip-"):
            path, code = run(key, [exe], cwd, True)
            if not code and "VERDICT: PASS" not in path.read_text().splitlines():
                failures.append(key + "-verdict")
        else:
            for suffix, flags in [
                ("all", ["--list"]),
                ("ignored", ["--ignored", "--list"]),
                ("run", ["--test-threads=1", "--color", "never"]),
            ]:
                run(key + "-" + suffix, [exe, *flags], cwd, True)
            check(key)
        if before != digest(exe):
            raise ValueError(f"changed executable {key}")

    meta, status = run(
        "metadata",
        ["cargo", "metadata", "--offline", "--locked", "--format-version", "1"],
    )
    if status:
        raise SystemExit(status)
    env["ALEPH_TASK9_METADATA_JSON"] = str(meta)
    data = json.loads(meta.read_bytes())
    (core,) = [
        p
        for p in data["packages"]
        if p["name"] == "alephcore" and p["id"] in data["workspace_members"]
    ]
    if args.core:
        suite("core", args.core.resolve(), Path.cwd())
    others = ["--workspace", "--exclude", "alephcore"]
    cargo = ["cargo", "test", "--offline", "--locked", "--no-fail-fast"]
    for label, flags, names in [*batches(core, args.batch), ("others", others, None)]:
        if shutil.disk_usage(out).free < 15 * 2**30:
            raise OSError("less than 15 GiB free before " + label)
        build, status = run(
            label,
            [*cargo, *flags, "--no-run", "--message-format=json-render-diagnostics"],
        )
        selected = []
        for line in build.read_bytes().splitlines():
            row = json.loads(line)
            if (
                row["reason"] != "compiler-artifact"
                or not row["profile"]["test"]
                or not row.get("executable")
            ):
                continue
            name = row["target"]["name"]
            exe = Path(row["executable"])
            selected.append(name)
            suite(
                f"{label}-{len(selected)}-{name}",
                exe,
                Path(row["manifest_path"]).parent,
            )
            if (
                args.discard_fresh
                and names is not None
                and name in names
                and not row["fresh"]
                and exe.resolve().parent
                == Path(env["CARGO_TARGET_DIR"]).resolve() / "debug/deps"
            ):
                # Only discard this batch's freshly linked integration executables after pinning and running them.
                exe.unlink()
        if not selected or (names is not None and sorted(names) != sorted(selected)):
            failures.append(label + "-coverage")
    for label, flags in [("docs", ["-p", "alephcore"]), ("workspace-docs", others)]:
        for suffix, options in [
            ("all", ["--list"]),
            ("ignored", ["--ignored", "--list"]),
            ("run", ["--test-threads=1"]),
        ]:
            run(
                label + "-" + suffix,
                [*cargo, *flags, "--doc", "--", *options],
                isolated=True,
            )
        check(label)
    print("failed", failures)
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
