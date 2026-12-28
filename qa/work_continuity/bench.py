"""Measure Aleph session and task stores with the frozen T02 workload."""

import argparse
import hashlib
import json
import math
import os
import platform
import sqlite3
import statistics
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path

from probe import REPO, driver, restart_after_ack, run_case

OUTPUT = REPO / "target" / "work-continuity"
SEED = 20261222


def run_store(root: Path, seed: int, role: str, events=0, sessions=408) -> dict:
    env = dict(
        os.environ,
        CONTINUITY_ROOT=str(root),
        CONTINUITY_SEED=str(seed),
        CONTINUITY_ROLE=role,
        CONTINUITY_EVENTS=str(events),
        CONTINUITY_SESSIONS=str(sessions),
    )
    if role == "recovery":
        home = root / "recovery-home"
        home.mkdir(mode=0o700)
        env.update(ALEPH_HOME=str(home), HOME=str(home))
    output = subprocess.check_output(
        [driver(), "--ignored", "--exact", "benchmark_driver", "--nocapture"],
        env=env,
        text=True,
    )
    (result,) = [
        json.loads(line.removeprefix("CONTINUITY "))
        for line in output.splitlines()
        if line.startswith("CONTINUITY ")
    ]
    return result


def fixture_has_real_dependencies(data: dict) -> None:
    messages = data["messages"]
    children = data["children"]
    finished, partial, blocked_task = data["tasks"]
    assert finished["status"] == "completed" and finished["result"] == "integration-v5"
    assert partial["status"] == "in_progress" and partial["dependencies"] == [
        finished["id"]
    ]
    assert partial["metadata"]["revision"] == "v5" and partial["metadata"][
        "platform_order"
    ] == ["desktop", "web", "ios"]
    assert partial["metadata"]["receipts"] == {
        "desktop": "v5",
        "web": "v5",
        "ios": "v4",
    }
    assert blocked_task["status"] == "blocked" and blocked_task["dependencies"] == [
        partial["id"]
    ]
    finished = int(finished["subject"])
    assert int(partial["subject"]) == 26
    blocked = int(blocked_task["subject"])
    assert (messages, children, finished, blocked) == (8437, 407, 25, 27)


def check_sample(writer: dict, reader: dict, events: int, sessions: int) -> None:
    for setting in ("journal_mode", "synchronous", "fullfsync", "checkpoint_fullfsync"):
        assert writer[setting] == reader[setting]
    assert reader["sessions"] == sessions and reader["events"] == events
    assert 0 < reader["first_read_ns"] <= reader["verified_ns"]
    assert len(writer["ack_ns"]) >= sessions and min(writer["ack_ns"]) > 0
    assert writer["sync_calls"] >= len(writer["ack_ns"]) and writer["written_bytes"] > 0
    assert writer["peak_rss_bytes"] > 0 and reader["peak_rss_bytes"] > 0


def check_batch_sync(root: Path):
    writer = run_store(root, SEED, "write", 100, 1)
    reader = run_store(root, SEED, "read", 100, 1)
    check_sample(writer, reader, 100, 1)
    with closing(sqlite3.connect(root / "events.sqlite")) as db:
        assert (
            db.execute("SELECT count(*) FROM session_events_fts").fetchone()[0] == 100
        )
    print(f"one batch of 100 messages: {writer['sync_calls']} successful xSync calls")
    assert 0 < writer["sync_calls"] < 100, (
        "FTS synced individually for a committed batch"
    )


def check_fixture() -> None:
    with tempfile.TemporaryDirectory(dir=OUTPUT) as tmp:
        check_batch_sync(Path(tmp))
        print("check_batch_sync passed (11 assertions)")
    with tempfile.TemporaryDirectory(dir=OUTPUT) as tmp:
        root = Path(tmp)
        writer = run_store(root, SEED, "write")
        reader = run_store(root, SEED, "read")
        fixture_has_real_dependencies(reader)
        check_sample(writer, reader, 8437 + 407 * 2, 408)
        with closing(sqlite3.connect(root / "events.sqlite")) as db, db:
            changed = db.execute("""DELETE FROM session_events WHERE rowid = (
                SELECT rowid FROM session_events WHERE event_type = 'subagent_spawned' LIMIT 1
            )""").rowcount
            assert changed == 1
        damaged = run_store(root, SEED, "read")
        assert damaged["children"] == 406 and damaged["sessions"] == 408
        try:
            fixture_has_real_dependencies(damaged)
        except AssertionError:
            pass
        else:
            raise AssertionError(
                "fixture_has_real_dependencies accepted a missing child link"
            )
        print("fixture_has_real_dependencies passed (7 assertions)")
        print("missing_child_link_rejected passed (3 assertions)")
        print("check_sample passed (9 assertions)")
        print("4 passed, 0 failed, 30 assertions")


SCALES = [(n, s) for n in (10_000, 100_000, 1_000_000) for s in (100, 1000, 10_000)]


def save(path: Path, data: dict) -> None:
    with path.open("x") as output:
        json.dump(data, output, indent=2, ensure_ascii=False)
        output.write("\n")


def measure(root: Path, seed: int, cold: bool) -> dict:
    samples = {}
    for events, sessions in [(0, 408), *SCALES]:
        name = f"{events}-{sessions}" if events else "panel"
        if cold:
            samples[name] = {
                "status": "unavailable",
                "reason": "no verified OS cache eviction",
            }
            continue
        directory = root / name
        directory.mkdir(parents=True)
        writer = run_store(directory, seed, "write", events, sessions)
        save(directory / "writer.json", writer)
        reader = run_store(directory, seed, "read", events, sessions)
        save(directory / "reader.json", reader)
        if not events:
            fixture_has_real_dependencies(reader)
        expected = events or 8437 + 407 * 2
        check_sample(writer, reader, expected, sessions)
        ack = sorted(writer["ack_ns"])
        with closing(
            sqlite3.connect(
                f"{(directory / 'events.sqlite').as_uri()}?mode=ro", uri=True
            )
        ) as db:
            indexed = db.execute("SELECT count(*) FROM session_events_fts").fetchone()[
                0
            ]
        files = [p.stat() for p in directory.glob("events.sqlite*")]
        recovery = run_store(directory, seed, "recovery", events, sessions)
        assert recovery["events"] == (events // sessions if events else 8437)
        assert recovery["replica_lag"] == 0
        assert all(recovery[k] > 0 for k in ("replica_ns", "repair_ns", "rescue_ns"))
        save(directory / "recovery.json", recovery)
        samples[name] = {
            "events": expected,
            "sessions": sessions,
            "first_read_ns": reader["first_read_ns"],
            "verified_ns": reader["verified_ns"],
            "ack_batches": len(ack),
            "ack_ns": {
                f"p{p}": ack[math.ceil(len(ack) * p / 100) - 1] for p in (50, 95, 99)
            },
            "peak_rss_bytes": max(writer["peak_rss_bytes"], reader["peak_rss_bytes"]),
            "sync_calls": writer["sync_calls"],
            "written_bytes": writer["written_bytes"],
            "disk_bytes": sum(s.st_blocks * 512 for s in files),
            "logical_bytes": sum(s.st_size for s in files),
            "reopen_lag_events": expected - reader["events"],
            "fts_lag_messages": reader["messages"] - indexed,
            "recovery_events": recovery.pop("events"),
            **recovery,
            "pragmas": {
                k: writer[k]
                for k in (
                    "journal_mode",
                    "synchronous",
                    "fullfsync",
                    "checkpoint_fullfsync",
                )
            },
        }
        save(directory / "summary.json", samples[name])
        print(name, json.dumps(samples[name]), flush=True)
    return {"seed": seed, "cache": "cold" if cold else "warm", "samples": samples}


# Freeze event persistence, projection, repair and resume code, not entire crates.
SCOPE = (
    "session/store",
    "session/events",
    "session/actor",
    "session/boundary_repair",
    "session/tool_execution",
    "gateway/session_projector",
    "gateway/projection_reconciler",
    "gateway/resume_coordinator",
    "gateway/busy_queue/recovery",
    "gateway/handlers/resume",
    "gateway/admin_api/resume",
    "config/types/resume",
)


def line_counts(path: Path) -> dict:
    # Count nonblank, non-line-comment lines. Match rustfmt's indentation for
    # cfg(test) blocks and single test-only fields in this fixed source set.
    production = tests = 0
    test_indent = None
    field_continues = False
    for line in path.read_text().splitlines():
        text = line.strip()
        if not text or text.startswith("//"):
            continue
        indent = len(line) - len(line.lstrip())
        if test_indent is None and text == "#[cfg(test)]":
            test_indent = indent
        if test_indent is None:
            production += 1
        else:
            tests += 1
            if field_continues or (
                indent == test_indent and (text == "}" or text.endswith((";", ",")))
            ):
                field_continues = False
                test_indent = None
            elif indent == test_indent and text.endswith(":"):
                field_continues = True
    return {"production": production, "test": tests}


def command(*args: str) -> str:
    return subprocess.check_output(args, cwd=REPO, text=True).strip()


def environment() -> dict:
    paths = [f"src/{name}.rs" for name in SCOPE]
    counts = {name: line_counts(REPO / name) for name in paths}
    device = command("df", "-Pk", str(OUTPUT)).splitlines()[-1].split()[0]
    if platform.system() == "Darwin":
        hardware = command(
            "sysctl", "-n", "hw.model", "machdep.cpu.brand_string", "hw.memsize"
        )
        filesystem = [
            line.strip()
            for line in command("diskutil", "info", device).splitlines()
            if line.strip().startswith(
                ("File System Personality:", "Protocol:", "Solid State:", "Disk Size:")
            )
        ]
    else:
        hardware = platform.processor() or platform.machine()
        filesystem = command("stat", "-f", "-c", "%T", str(OUTPUT))
    return {
        "commit": command("git", "rev-parse", "HEAD"),
        "seed": SEED,
        "sha256": {
            name: hashlib.sha256((REPO / name).read_bytes()).hexdigest()
            for name in (
                "qa/work_continuity/bench.py",
                "qa/work_continuity/probe.py",
                "tests/work_continuity.rs",
                "Cargo.lock",
            )
        },
        "platform": platform.platform(),
        "hardware": hardware,
        "device": device,
        "filesystem": filesystem,
        "rust": command("rustc", "-Vv"),
        "cargo": command("cargo", "-V"),
        "python": platform.python_version(),
        "build": "cargo test --locked -p alephcore --features test-helpers --test work_continuity --no-run",
        "jobs": os.environ.get("CARGO_BUILD_JOBS"),
        "rustflags": os.environ.get("RUSTFLAGS"),
        "profile": "test",
        "cache_control": "warm reopen immediately following write, no system cache eviction",
        "line_metric": "12 Rust files, nonblank lines excluding // comments and cfg(test) items",
        "percentiles": "nearest rank per committed batch",
        "store": "SqliteEventStore.append_batch, Barrier (FULL), up to 100 events per acknowledgement",
        "commit_fullfsync": platform.system() == "Darwin",
        "pragmas_note": "Connection PRAGMAs precede Barrier. Commit uses FULL and on macOS fullfsync.",
        "io": "successful SQLite main + WAL VFS xSync and xWrite during event-store construction through close, excluding task connection",
        "read": "new reader after writer exit with OS page cache retained, from open through first session and all checks",
        "replica_lag": "remaining commits after verified encrypted publication of one separate owner session (Panel 8437 messages, scales events/sessions)",
        "replica_ns": "last Barrier acknowledgement to complete verified catch-up including registration",
        "repair_ns": "restore_local after FTS deletion, with selected primary and FTS count checked afterwards",
        "rescue_ns": "authorized query_local Export while primary is corrupt, with verified record count checked afterwards",
        "lines": counts,
        "production_lines": sum(row["production"] for row in counts.values()),
    }


def baseline() -> None:
    root = Path(tempfile.mkdtemp(prefix="baseline-", dir=OUTPUT))
    print(root, flush=True)
    save(root / "environment.json", environment())
    for backend in ("sqlite", "file"):
        result = run_case("after_ack", backend, root)
        save(root / f"after-ack-{backend}.json", result)
        restart_after_ack(result)
    for cold in (True, False):
        result = measure(root, SEED, cold)
        save(root / f"{result['cache']}.json", result)


def distribution(values):
    return dict(
        n=len(values),
        median=statistics.median(values),
        min=min(values),
        max=max(values),
        raw=values,
    )


def compare() -> None:
    root = Path(tempfile.mkdtemp(prefix="compare-", dir=OUTPUT))
    print(root, flush=True)
    env = environment()
    save(root / "environment.json", env)
    save(root / "cold.json", measure(root, SEED, True))
    # Frozen T02 was measured once. Never treat its many batches as independent runs.
    previous = []
    for path in OUTPUT.glob("baseline-*/warm.json"):
        meta = json.loads(path.with_name("environment.json").read_text())
        if meta["commit"] != "93c05c42929aed3d730d57f07642111aef9ceb0c":
            continue
        old = json.loads(path.read_text())
        for name, sample in old["samples"].items():
            writer = json.loads((path.parent / name / "writer.json").read_text())
            sample["pragmas"] = {
                k: writer[k]
                for k in (
                    "journal_mode",
                    "synchronous",
                    "fullfsync",
                    "checkpoint_fullfsync",
                )
            }
        previous.append((meta, old))
    runs = []
    for i in range(5):
        directory = root / f"run-{i}"
        current = measure(directory, SEED, False)
        save(directory / "warm.json", current)
        runs.append(current)
    report = {"baseline_runs": len(previous), "runs": len(runs), "groups": {}}
    same = len(previous) >= 5 and all(
        all(
            meta.get(k) == env[k]
            for k in (
                "commit_fullfsync",
                "hardware",
                "filesystem",
                "build",
                "store",
                "rust",
                "seed",
                "profile",
                "rustflags",
                "cache_control",
            )
        )
        for meta, _ in previous
    )
    report["comparable"] = same
    for name in runs[0]["samples"]:
        group = report["groups"][name] = {}
        samples = [r["samples"][name] for r in runs]
        old = [r["samples"][name] for _, r in previous]
        for field in (
            "events",
            "sessions",
            "pragmas",
            "reopen_lag_events",
            "fts_lag_messages",
        ):
            if any(row[field] != samples[0][field] for row in samples + old):
                raise ValueError(f"incomparable {name}: {field}")
        for key in (
            "first_read_ns",
            "verified_ns",
            "p50",
            "p95",
            "p99",
            "sync_calls",
            "written_bytes",
            "peak_rss_bytes",
            "disk_bytes",
            "replica_lag",
            "replica_ns",
            "repair_ns",
            "rescue_ns",
        ):

            def values(rows):
                return distribution(
                    [r["ack_ns"][key] if key in r["ack_ns"] else r[key] for r in rows]
                )

            after = values(samples)
            entry = group[key] = {"after": after}
            if old and all(
                row.get(key) is not None or key in row["ack_ns"] for row in old
            ):
                before = entry["before"] = values(old)
                if (
                    same
                    and before["min"] > after["max"]
                    and key.endswith(("ns", "50", "95", "99"))
                ):
                    entry["speedup"] = before["median"] / after["median"]
    save(root / "comparison.json", report)
    print(
        f"{len(report['groups'])} groups, {len(runs)} independent runs, {len(previous)} baseline runs"
    )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("fixture checks require Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--check-fixture", action="store_true")
    modes.add_argument("--baseline", action="store_true")
    modes.add_argument("--compare", action="store_true")
    args = parser.parse_args()
    OUTPUT.mkdir(parents=True, exist_ok=True)
    if args.check_fixture:
        check_fixture()
    elif args.compare:
        compare()
    else:
        baseline()
