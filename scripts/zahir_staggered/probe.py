"""Build R7 source overlays on fresh git archives and verify round trips."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
HANDLER = Path("src/gateway/handlers/capabilities.rs")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inventory(root):
    result = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            value = "link:" + os.readlink(path)
        elif path.is_file():
            value = digest(path)
        else:
            continue
        result[str(path.relative_to(root))] = value
    return result


def verify_binary(path, expected):
    if digest(path) != expected:
        raise ValueError("binary mismatch")


def anchor(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"expected a unique anchor: {old!r}")
    return source.replace(old, new)


def diagnostic(handler):
    patch = (HERE / "diagnostic.patch").read_text()
    if "description_row(" not in handler:
        return patch.encode()
    row = "description_row(descriptor, (*row.contract.schema).clone())"
    anchor(handler, row, "")
    patch = anchor(
        patch,
        "             });\n         }\n     }\n-    let Ok(resources)",
        "             ));\n         }\n     }\n-    let Ok(resources)",
    )
    start = patch.index("@@ -110,10 +110,10 @@ async fn describe_mounted(")
    end = patch.index("     }));", start)
    block = patch[start:end]
    timing = block.split("+            schema: ", 1)[1].split("},\n", 1)[0] + "}"
    return anchor(
        patch,
        block,
        (
            "@@ -110,8 +110,8 @@ async fn describe_mounted(\n"
            "             });\n"
            "         }\n"
            f"-        {row}\n"
            f"+        description_row(descriptor, {timing})\n"
        ),
    ).encode()


def apply(root, patch, reverse=False):
    if patch:
        subprocess.run(
            [
                "git",
                "apply",
                "--whitespace=nowarn",
                *(["--reverse"] if reverse else []),
                "-",
            ],
            cwd=root,
            input=patch,
            check=True,
            env={**os.environ, "GIT_CEILING_DIRECTORIES": str(root.parent)},
        )


def prepare(source, diff, out, level):
    if (
        (source / ".git").exists()
        or not (source / "Cargo.lock").is_file()
        or out.is_relative_to(source)
    ):
        raise ValueError("use a clean exported source and a separate destination")
    shutil.copytree(source, out, symlinks=True)
    original = inventory(source)
    apply(out, diff)
    production = inventory(out)
    if diff and production == original:
        raise ValueError("empty change")
    overlays = [(HERE / "plain.patch").read_bytes()]
    if level == "diagnostic":
        overlays.append(diagnostic((out / HANDLER).read_text()))
    for patch in overlays:
        apply(out, patch)
    prepared = inventory(out)
    if (
        "src/r6.rs" not in prepared
        or "src/gateway/handlers/capabilities/resource_probe/discovery/round6.rs"
        not in prepared
    ):
        raise ValueError("missing probe")
    for patch in reversed(overlays):
        apply(out, patch, True)
    if inventory(out) != production:
        raise ValueError("instrumentation drift")
    apply(out, diff, True)
    if inventory(out) != original:
        raise ValueError("production drift")
    for patch in [diff, *overlays]:
        apply(out, patch)
    if inventory(out) != prepared:
        raise ValueError("non-reproducible source")
    return dict(
        original=original,
        production=production,
        prepared=prepared,
        level=level,
        diff=hashlib.sha256(diff).hexdigest(),
        overlays=[hashlib.sha256(p).hexdigest() for p in overlays],
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("source", "diff", "out"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--level", choices=("plain", "diagnostic"), required=True)
    args = parser.parse_args()
    data = prepare(
        args.source.resolve(), args.diff.read_bytes(), args.out.resolve(), args.level
    )
    with args.out.with_name(args.out.name + ".json").open("x") as file:
        json.dump(data, file, sort_keys=True)
