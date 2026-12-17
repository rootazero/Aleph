"""Build and audit Core test shards in a disposable, exclusive Git worktree."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import uuid


def sha(data):
    return hashlib.sha256(data).hexdigest()


def scan():
    from tree_sitter import Language, Parser, Query, QueryCursor
    import tree_sitter_rust

    lang = Language(tree_sitter_rust.language())
    parser = Parser(lang)
    query = Query(lang, "(attribute_item) @attr")
    for name in sp.check_output(["git", "ls-files", "src/*.rs"]).decode().splitlines():
        raw = Path(name).read_bytes().replace(b"\r\n", b"\n")
        if b"#[test]" not in raw and b"#[tokio::test" not in raw:
            continue
        matches = []
        for node in (
            QueryCursor(query).captures(parser.parse(raw).root_node).get("attr", [])
        ):
            if not re.fullmatch(
                rb"#\[(?:test|tokio::test(?:\([^\]]*\))?)\]", node.text
            ):
                continue
            item = node.next_named_sibling
            while item and item.type in (
                "attribute_item",
                "line_comment",
                "block_comment",
            ):
                item = item.next_named_sibling
            if item and item.type == "function_item":
                matches.append(node.start_byte)
        if matches:
            yield name, (sha(raw), sorted(matches))


def inventory(path, *, allow_empty=False):
    lines = [s for s in path.read_text(encoding="utf8").splitlines() if s]
    # Union files contain names only. Raw libtest lists also declare the total.
    if lines and (footer := re.fullmatch(r"(\d+) tests?, 0 benchmarks?", lines[-1])):
        lines.pop()
        if int(footer[1]) != len(lines):
            raise ValueError(f"incomplete inventory in {path}")
    if any(not line.endswith(": test") or not line[:-6].strip() for line in lines):
        raise ValueError(f"unexpected inventory record in {path}")
    names = [line[:-6] for line in lines]
    if len(names) != len(set(names)) or (not names and not allow_empty):
        raise ValueError(path)
    return set(names)


def executable(part):
    return part / ("core.exe" if os.name == "nt" else "core")


def build(out, files, index, count):
    if (
        not os.environ.get("CARGO_TARGET_DIR")
        or os.environ.get("CARGO_BUILD_JOBS") != "1"
    ):
        raise RuntimeError("set an isolated CARGO_TARGET_DIR and CARGO_BUILD_JOBS=1")
    part = out / str(index)
    part.mkdir()
    saved = {}
    try:
        for name, (digest, offsets) in files.items():
            if int(sha(name.encode())[:4], 16) % count == index:
                continue
            path = Path(name)
            original = path.read_bytes()
            data = original.replace(b"\r\n", b"\n")
            if sha(data) != digest:
                raise ValueError(name)
            prefix = b"#[cfg(any())] "
            for pos in reversed(offsets):
                if not data.startswith((b"#[test]", b"#[tokio::test"), pos):
                    raise ValueError((name, pos))
                data = data[:pos] + prefix + data[pos:]
            if sha(data.replace(prefix, b"")) != digest:
                raise ValueError("non-reversible " + name)
            saved[path] = (original, sha(data))
            path.write_bytes(data)
        with (
            (part / "artifacts").open("xb") as log,
            (part / "build.log").open("xb") as err,
        ):
            sp.run(
                [
                    "cargo",
                    "test",
                    "--offline",
                    "--locked",
                    "-p",
                    "alephcore",
                    "--lib",
                    "--no-run",
                    "--message-format=json-render-diagnostics",
                ],
                stdout=log,
                stderr=err,
                check=True,
            )
    finally:
        for path, (data, digest) in saved.items():
            if sha(path.read_bytes()) != digest:
                raise RuntimeError("unexpected concurrent change to " + str(path))
            path.write_bytes(data)
    (exe,) = [
        r["executable"]
        for r in map(json.loads, (part / "artifacts").read_text().splitlines())
        if r.get("executable")
        and r["profile"]["test"]
        and r["target"]["name"] == "alephcore"
    ]
    binary = executable(part)
    shutil.copy2(exe, binary)
    with binary.open("rb") as f:
        (part / "sha256").write_text(hashlib.file_digest(f, "sha256").hexdigest())
    for label, flags in [("all", []), ("ignored", ["--ignored"])]:
        (part / label).write_bytes(sp.check_output([binary, *flags, "--list"]))
    print(index, len(inventory(part / "all")), flush=True)


def expected_additions(platform):
    additions = {
        "cancellation_then_deadline_win_when_the_model_is_also_ready",
        "shell_publisher_barrier_catches_late_notices",
        "lost_ack_retains_slot_until_reap_wakes_both_waiters",
        "workspace_prefix_respects_native_separators_and_component_boundaries",
        "missing_descendants_keep_the_existing_ancestor_identity",
        "cancel_after_disconnect_preserves_only_received_terminal_evidence",
        "dropping_cancelled_job_drains_without_a_second_cancel",
        "retired_input_rejects_first_late_descriptor",
        "cancel_fences_before_close",
        "stale_terminal_receipt_preserves_newer_pending_revision",
        "project_verification_counts_reads_separately",
        "equal_length_rewrite_invalidates_a_package_even_when_stamps_match",
        "rejects_mixed_reads_even_if_the_original_bytes_return",
    }
    if platform != "win32":
        additions.add("replaced_fifo_is_rejected_without_waiting_for_a_writer")
    if platform in ("linux", "darwin"):
        additions.update(
            {
                "equal_stat_does_not_hide_changed_config_bytes",
                "equal_stat_does_not_hide_changed_glob_names",
            }
        )
    if platform != "linux":
        additions.difference_update(
            {
                "shell_publisher_barrier_catches_late_notices",
                "retired_input_rejects_first_late_descriptor",
                "cancel_fences_before_close",
            }
        )
    if platform == "win32":
        additions.add("windows_dual_requires_tcp_but_desktop_only_authenticates_without_it")
    return additions


def create_temp_root(output):
    explicit = os.environ.get("ALEPH_QA_TMP_ROOT")
    if not explicit and os.name == "nt":
        parent = Path.home() / ".worktrees"
        parent.mkdir(exist_ok=True)
        explicit = parent / f"aleph-qa-{uuid.uuid4().hex}"
    root = Path(explicit or output / "tmp").resolve()
    # Python 3.13+ maps 0700 to an OWNER RIGHTS grant on Windows. Use an
    # operator-private parent outside the checkout for provider trust tests.
    if os.name == "nt":
        root.mkdir()
    else:
        root.mkdir(mode=0o700)
    return root


def test_environment(part, temp_root, i, *, windows=os.name == "nt"):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PI_", "ALEPH_", "AWS_", "OPENAI_", "ANTHROPIC_"))
        and not re.search("KEY|TOKEN|PASSWORD|SECRET", k, re.I)
    }
    keys = "HOME ALEPH_HOME TMPDIR XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME XDG_RUNTIME_DIR"
    if windows:
        keys += " APPDATA LOCALAPPDATA"
        cargo = sp.check_output(["rustup", "which", "cargo"], text=True).strip()
        env["PATH"] = os.pathsep.join(
            [str(Path(cargo).parent), str(Path(sys.executable).parent), env["PATH"]]
        )
        git = shutil.which("git")
        if git:
            usr = Path(git).resolve().parents[1] / "usr" / "bin"
            if (usr / "cat.exe").is_file():
                env["PATH"] += os.pathsep + str(usr)
    # Unix socket paths depend on HOME as well as the temporary directory.
    short_paths = {"HOME": temp_root / f"h{i}", "TMPDIR": temp_root / str(i)}
    for key in keys.split():
        loc = short_paths.get(key, part / key)
        loc.mkdir(mode=0o777 if windows and key == "TMPDIR" else 0o700)
        env[key] = str(loc)
    if windows:
        # Wasmtime cannot discover a default cache in an isolated Windows profile.
        env.update(
            USERPROFILE=env["HOME"],
            TMP=env["TMPDIR"],
            TEMP=env["TMPDIR"],
            EXTISM_CACHE_CONFIG="",
            # Nested worktree checkouts can exceed MAX_PATH even with a short TEMP.
            GIT_CONFIG_COUNT="1",
            GIT_CONFIG_KEY_0="core.longpaths",
            GIT_CONFIG_VALUE_0="true",
        )
    return env


def run(out, previous, count):
    additions = expected_additions(sys.platform)
    all_names, skipped = set(), set()
    bad = []
    temp_root = create_temp_root(out)
    for i in range(count):
        part = out / str(i)
        names = inventory(part / "all")
        ignored = inventory(part / "ignored", allow_empty=True)
        overlap = names & all_names
        if ignored - names or (ignored ^ skipped) & overlap:
            raise ValueError(f"inconsistent ignored inventory in {part}")
        selected = names - overlap
        all_names.update(names)
        skipped.update(ignored)
        with executable(part).open("rb") as f:
            if (
                hashlib.file_digest(f, "sha256").hexdigest()
                != (part / "sha256").read_text()
            ):
                raise ValueError("wrong binary")
        env = test_environment(part, temp_root, i)
        cmd = [executable(part), "--test-threads=1", "--color", "never", "--exact"]
        cmd.extend(arg for name in sorted(overlap) for arg in ["--skip", name])
        with (part / "out").open("xb") as log, (part / "err").open("xb") as err:
            rc = sp.call(cmd, env=env, stdout=log, stderr=err)
        results = re.findall(
            r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)\b",
            (part / "out").read_text(errors="replace").partition("\nfailures:\n")[0],
            re.M,
        )
        record = dict(
            exit=rc,
            overlaps=sorted(overlap),
            missing=sorted(selected - set(dict(results))),
            unexpected=sorted(set(dict(results)) - selected),
            duplicates=len(results) - len(dict(results)),
            failed=[k for k, v in results if v == "FAILED"],
            ignore_mismatch=sorted(
                (ignored - overlap) ^ {k for k, v in results if v == "ignored"}
            ),
        )
        (part / "summary.json").write_text(json.dumps(record))
        if any(v for k, v in record.items() if k != "overlaps"):
            bad.append(i)
        print(i, rc, len(results), len(record["failed"]), flush=True)
    for key, group in [("all", all_names), ("ignored", skipped)]:
        (out / ("core." + key)).write_text(
            "".join(n + ": test\n" for n in sorted(group)), encoding="utf8"
        )
    if previous is None:
        print("Unverified union", len(all_names), len(skipped), bad)
        return bool(bad)
    before = inventory(previous / "core.all")
    extra = all_names - before
    if (
        before - all_names
        or skipped != inventory(previous / "core.ignored", allow_empty=True)
        or len(extra) != len(additions)
        or {x.split("::")[-1] for x in extra} != additions
    ):
        raise ValueError(
            ("inventory changed", sorted(before - all_names), sorted(extra))
        )
    print(len(all_names), len(skipped), bad)
    return bool(bad)


if __name__ == "__main__":
    count = int(os.environ.get("CORE_SHARDS", "2"))
    if count < 1:
        raise ValueError(count)
    if sys.argv[1] == "scan":
        Path(sys.argv[2]).write_text(json.dumps(dict(scan())))
    elif sys.argv[1] == "build":
        for i in range(count):
            build(
                Path(sys.argv[2]).resolve(),
                json.loads(Path(sys.argv[3]).read_text()),
                i,
                count,
            )
    elif sys.argv[1] == "run":
        reference = Path(sys.argv[3]) if len(sys.argv) > 3 else None
        raise SystemExit(run(Path(sys.argv[2]).resolve(), reference, count))
    else:
        raise SystemExit("expected scan, build or run")
