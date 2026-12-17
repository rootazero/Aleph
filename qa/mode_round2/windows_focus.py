"""Run the archived Windows failures in isolated libtest processes."""

import hashlib
import json
from pathlib import Path
import re
import subprocess as sp
import sys

from mode_round2.core_shards import (
    create_temp_root,
    executable,
    inventory,
    test_environment,
)

CONTROL = (
    Path(__file__).resolve().parents[2]
    / "docs/superpowers/runs/2026-12-16-mode-recovery/candidate/windows-control.json"
)


def checked_results(text, names, code):
    rows = re.findall(
        r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)\b",
        text.split("\nfailures:")[0],
        re.M,
    )
    actual = dict(rows)
    if (
        len(rows) != len(names)
        or actual.keys() != names
        or "ignored" in actual.values()
        or code != (101 if "FAILED" in actual.values() else 0)
    ):
        raise ValueError((code, names - actual.keys(), rows))
    return actual


def focus(root: Path, output: Path) -> int:
    control = json.loads(CONTROL.read_text())["m3rv"]
    pending = set(control["failed"])
    if len(pending) != 25 or len(control["failed"]) != 25:
        raise ValueError("wrong control inventory")
    output.mkdir(mode=0o700)
    tmp = create_temp_root(output)
    jobs = []
    for part in sorted(root.glob("[0-9]*")):
        if not part.is_dir() or not part.name.isdecimal():
            continue
        binary = executable(part).resolve()
        with binary.open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        if digest != (part / "sha256").read_text().strip():
            raise ValueError("wrong binary")
        selected = pending & inventory(part / "all")
        if selected & inventory(part / "ignored", allow_empty=True):
            raise ValueError("ignored target")
        pending -= selected
        if selected:
            jobs.extend(
                (binary, digest, {name}, 1, "single") for name in sorted(selected)
            )
            jobs.extend((binary, digest, selected, t, "group") for t in (1, 4))
    if pending:
        raise ValueError(pending)
    failed = False
    with (output / "results.jsonl").open("x", encoding="utf8") as out:
        for i, (binary, digest, names, threads, variant) in enumerate(jobs):
            folder = output / str(i)
            folder.mkdir(mode=0o700)
            env = test_environment(folder, tmp, i)
            effective = sp.check_output(
                [
                    sys.executable,
                    "-I",
                    "-B",
                    "-c",
                    "import tempfile;print(tempfile.gettempdir())",
                ],
                env=env,
                text=True,
            ).strip()
            if not Path(effective).samefile(env["TMPDIR"]):
                raise ValueError("temporary directory mismatch")
            with (folder / "log").open("xb") as log:
                rc = sp.call(
                    [
                        binary,
                        "--exact",
                        "--color",
                        "never",
                        f"--test-threads={threads}",
                        *sorted(names),
                    ],
                    env=env,
                    stdout=log,
                    stderr=sp.STDOUT,
                    timeout=180,
                )
            text = (folder / "log").read_text(errors="replace")
            results = checked_results(text, names, rc)
            failed |= rc != 0
            for name, status in results.items():
                section = text.partition(f"---- {name} stdout ----")[2].split(
                    "\n---- "
                )[0]
                match = re.search(r"panicked at (.*?\.rs:\d+:\d+)", section)
                print(
                    json.dumps(
                        dict(
                            name=name,
                            binary=digest,
                            threads=threads,
                            variant=variant,
                            exit=rc,
                            status=status,
                            location=match[1] if match else None,
                            job=i,
                        )
                    ),
                    file=out,
                    flush=True,
                )
    return int(failed)


if __name__ == "__main__":
    sys.exit(focus(Path(sys.argv[1]), Path(sys.argv[2]).resolve()))
