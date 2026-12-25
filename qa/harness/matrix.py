"""Controller for the paired multi-version matrix run.

The controller drives ``replay.run_case`` over several Core versions and
records every attempt. The warm group keeps one Core process per version,
scenario and batch, the cold group starts a fresh process per attempt, and
the version order inside every paired slot is rotated with a fixed seed so
that no version always runs first.

The warmup attempts are preheating only. They are written to their own file
and never enter the measured rows. A version that cannot boot, an attempt
that raises and a Core that is missing are all recorded as failed attempts
of that row. A safety failure ends the run after the row is written, even
when the failure occurs during warmup.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

QA = Path(__file__).resolve().parents[1]
if str(QA) not in sys.path:
    sys.path.insert(0, str(QA))

import e2e
import replay

# The seed of the Task 1 scorer, reused so that both sides rotate the same way.
DEFAULT_SEED = e2e.SEED
DEFAULT_BATCHES = 2
DEFAULT_COLD = 5
DEFAULT_WARMUP = 3
DEFAULT_HOT = 30

ROWS_FILE = "rows.jsonl"
WARMUP_FILE = "warmup.jsonl"
ENVIRONMENT_FILE = "environment.json"
SUMMARY_FILE = "summary.json"


def parse_servers(values):
    """Parse repeated ``ROLE=PATH`` arguments into an ordered role map."""
    servers = {}
    for value in values:
        role, separator, path = value.partition("=")
        role = role.strip()
        path = path.strip()
        if not separator or not role or not path:
            raise ValueError(f"--server expects ROLE=PATH, got {value!r}")
        if role in servers:
            raise ValueError(f"duplicate server role {role!r}")
        servers[role] = Path(path)
    if not servers:
        raise ValueError("at least one --server ROLE=PATH is required")
    return servers


def rotation(roles, pair_index, seed=DEFAULT_SEED):
    """Return the version order of one paired attempt slot.

    The base order comes from the fixed seed, and every paired slot rotates
    it by one position, so the versions of a pair run in a different order
    in every repetition.
    """
    base = list(roles)
    random.Random(seed).shuffle(base)
    if len(base) < 2:
        return base
    offset = pair_index % len(base)
    return base[offset:] + base[:offset]


def build_groups(roles, cases, *, batches=DEFAULT_BATCHES, cold=DEFAULT_COLD,
                 warmup=DEFAULT_WARMUP, hot=DEFAULT_HOT, seed=DEFAULT_SEED):
    """Return the schedule of attempt slots grouped by batch and scenario."""
    groups = []
    for batch in range(1, batches + 1):
        for scenario in cases:
            slots = []
            for phase, count in (("cold", cold), ("warmup", warmup), ("hot", hot)):
                for pair in range(1, count + 1):
                    for role in rotation(roles, pair - 1, seed):
                        slots.append({"batch": batch, "scenario": scenario,
                                      "phase": phase, "pair": pair, "version": role,
                                      "pair_id": (f"b{batch}w{pair}" if phase == "warmup"
                                                  else f"b{batch}p{pair}")})
            groups.append({"batch": batch, "scenario": scenario, "slots": slots})
    return groups


def short_temp_root():
    """The shortest temporary root that still keeps the socket path short.

    The Core puts its desktop socket under ``TMPDIR``. The worktree path is
    already long and the system limit for a unix socket is around 104 bytes,
    so macOS uses ``/tmp`` and the other platforms use their own ``TMPDIR``.
    """
    if sys.platform == "darwin":
        return Path("/tmp")
    return Path(os.environ.get("TMPDIR") or tempfile.gettempdir())


def make_ipc_dir():
    """Create one isolated IPC directory for a single Core process."""
    path = short_temp_root() / f"aleph-qa-{os.getpid()}-{uuid.uuid4().hex[:8]}"
    path.mkdir(parents=True, exist_ok=True)
    return path


def remove_ipc_dir(path):
    """Remove an IPC directory and ignore what is already gone."""
    if path:
        shutil.rmtree(path, ignore_errors=True)


@contextmanager
def ipc_env(path, environ=None):
    """Point the Core at one IPC directory for the time of the call."""
    environ = os.environ if environ is None else environ
    previous = environ.get("ALEPH_QA_IPC_DIR")
    environ["ALEPH_QA_IPC_DIR"] = str(path)
    try:
        yield path
    finally:
        if previous is None:
            environ.pop("ALEPH_QA_IPC_DIR", None)
        else:
            environ["ALEPH_QA_IPC_DIR"] = previous


def file_sha256(path):
    """The SHA-256 of a file, or ``None`` when the file is not there."""
    path = Path(path)
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def git_head(directory):
    """The commit of the repository that holds a binary, if there is one."""
    try:
        return subprocess.check_output(["git", "-C", str(directory), "rev-parse", "HEAD"],
                                       text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def write_environment(path, servers, config, root=None):
    """Record the environment, the binary hashes and the run configuration."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    root = Path(root) if root else Path(__file__).resolve().parents[2]
    data = {"environment": e2e.record_environment(root), "servers": {}, "run": dict(config)}
    for role, server in servers.items():
        server = Path(server)
        entry = {"path": str(server), "exists": server.is_file(), "sha256": None}
        if server.is_file():
            entry["sha256"] = file_sha256(server)
            entry["size"] = server.stat().st_size
            entry["git_head"] = git_head(server.parent)
            providers = server.parent / "aleph-providers" / "subagents"
            selector = providers / "default-revision"
            if selector.is_file():
                revision = selector.read_text(encoding="utf-8").strip()
                provider = {"default_revision": revision, "sha256": None}
                if revision and revision != ".." and Path(revision).name == revision:
                    name = "aleph-subagents-provider" + (".exe" if server.suffix == ".exe" else "")
                    provider["sha256"] = file_sha256(providers / revision / name)
                entry["subagents_provider"] = provider
        data["servers"][role] = entry
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return data


class HostHandle:
    """One Core process of the warm group, with its own IPC directory."""

    def __init__(self, host, ipc_dir):
        self.host = host
        self.ipc_dir = ipc_dir

    def stop(self):
        """Stop the Core and report why it could not be stopped."""
        error = ""
        try:
            self.host.stop()
        except Exception as failure:  # A stuck Core must not hide the rows.
            error = f"{type(failure).__name__}: {failure}"
        finally:
            remove_ipc_dir(self.ipc_dir)
        return error


def _default_runner(server, case, output, **options):
    return replay.run_case(server, case, output, **options)


def _default_host_factory(server, output, version="current", exec_ask=False):
    return replay.Host(server, output, version=version, exec_ask=exec_ask)


def _run_slot(slot, servers, out, runner, host_factory, ipc_factory, environ, hosts):
    """Run one attempt of the schedule and return its row."""
    role = slot["version"]
    scenario = slot["scenario"]
    phase = slot["phase"]
    mode = "cold" if phase == "cold" else "hot"
    cache = "cold" if phase == "cold" else "warm"
    server = servers[role]
    target = Path(out) / f"b{slot['batch']}" / scenario / phase / f"p{slot['pair']}" / role
    handle = hosts.get(role) if phase != "cold" else None
    booting = phase != "cold" and handle is None and server.is_file()
    startup_ms = None
    ipc_dir = None
    started = time.monotonic()
    try:
        ipc_dir = handle.ipc_dir if handle else ipc_factory()
        with ipc_env(ipc_dir, environ):
            if booting:
                output = target / "host"
                output.mkdir(parents=True, exist_ok=True)
                host = host_factory(server, output, version=role,
                                    exec_ask=scenario in replay.APPROVAL_CASES)
                handle = HostHandle(host, ipc_dir)
                started = time.monotonic()
                host.start()
                startup_ms = (time.monotonic() - started) * 1000
                hosts[role] = handle
                booting = False
            # Replay owns cold startup and includes it in the cold task duration.
            started = time.monotonic()
            row = runner(server, scenario, target, version=role, mode=mode, cache=cache,
                         pair_id=slot["pair_id"], host=handle.host if handle else None)
    except Exception as error:
        elapsed_ms = (time.monotonic() - started) * 1000
        reason = f"{type(error).__name__}: {error}"
        if booting:
            startup_ms = elapsed_ms
            reason = f"host start failed: {reason}"
            if handle:
                stop_error = handle.stop()
                if stop_error:
                    reason += f"; host stop failed: {stop_error}"
        row = e2e.new_row(role, scenario, mode, cache, slot["pair_id"], replay.STATUS_FAILED,
                          elapsed_ms, reason=reason)
    finally:
        if handle is None:
            remove_ipc_dir(ipc_dir)
    if startup_ms is not None:
        row["startup_ms"] = startup_ms
    row["phase"] = phase
    row["batch"] = slot["batch"]
    return row


def run_matrix(servers, cases, out, *, batches=DEFAULT_BATCHES, cold=DEFAULT_COLD,
               warmup=DEFAULT_WARMUP, hot=DEFAULT_HOT, seed=DEFAULT_SEED,
               runner=None, host_factory=None, ipc_factory=None, environ=None):
    """Run the matrix and return the summary of the attempt rows.

    The measured rows are written to ``out/rows.jsonl`` and the warmup rows
    to ``out/warmup.jsonl``. Both files are written while the run goes on,
    so a run that breaks halfway keeps the attempts it already made.
    """
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    environ = os.environ if environ is None else environ
    runner = runner or _default_runner
    host_factory = host_factory or _default_host_factory
    ipc_factory = ipc_factory or make_ipc_dir
    cases = list(cases)
    servers = {role: Path(path) for role, path in servers.items()}
    groups = build_groups(list(servers), cases, batches=batches, cold=cold,
                          warmup=warmup, hot=hot, seed=seed)
    rows = []
    warmup_rows = []
    stop_failures = []
    safety_failure = False
    with (out / ROWS_FILE).open("w", encoding="utf-8") as rows_file, \
            (out / WARMUP_FILE).open("w", encoding="utf-8") as warmup_file:
        for group in groups:
            hosts = {}
            warmup_counts = dict.fromkeys(servers, 0)
            try:
                for slot in group["slots"]:
                    role = slot["version"]
                    completed = warmup_counts[role]
                    if (slot["phase"] == "hot" and completed < warmup
                            and (role in hosts or servers[role].is_file())):
                        row = e2e.new_row(role, slot["scenario"], "hot", "warm", slot["pair_id"],
                                          replay.STATUS_FAILED, 0, phase="hot", batch=slot["batch"],
                                          reason=f"insufficient warmup: {completed}/{warmup}")
                    else:
                        row = _run_slot(slot, servers, out, runner, host_factory, ipc_factory,
                                        environ, hosts)
                    if slot["phase"] == "warmup":
                        # A task failure still exercises the host once it has started.
                        if role in hosts:
                            warmup_counts[role] += 1
                        warmup_rows.append(row)
                        stream = warmup_file
                    else:
                        rows.append(row)
                        stream = rows_file
                    stream.write(json.dumps(row, ensure_ascii=False) + "\n")
                    stream.flush()
                    if row.get("safety_failure"):
                        safety_failure = True
                        break
            finally:
                for role, handle in hosts.items():
                    error = handle.stop()
                    if error:
                        stop_failures.append({"version": role,
                                              "scenario": group["scenario"],
                                              "batch": group["batch"], "reason": error})
            if safety_failure:
                break
    statuses = {}
    for row in rows:
        statuses[row["status"]] = statuses.get(row["status"], 0) + 1
    failures = [{"version": row["version"], "scenario": row["scenario"],
                 "mode": row["mode"], "cache": row["cache"], "pair_id": row["pair_id"],
                 "status": row["status"], "reason": row.get("reason", "")}
                for row in rows if row["status"] != replay.STATUS_SUCCEEDED]
    summary = {"attempted": len(rows), "failed": len(failures), "warmup": len(warmup_rows),
               "batches": batches, "cold": cold, "warmup_attempts": warmup, "hot": hot,
               "cases": cases, "versions": list(servers), "seed": seed,
               "by_status": statuses, "failures": failures,
               "stop_failures": stop_failures, "safety_failure": safety_failure}
    (out / SUMMARY_FILE).write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n",
                                     encoding="utf-8")
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", action="append", required=True, metavar="ROLE=PATH",
                        help="the Core binary of one version, repeatable")
    parser.add_argument("--out", type=Path, required=True,
                        help="evidence directory, it must not exist yet")
    parser.add_argument("--cases", default="all",
                        help="comma separated case ids or 'all'")
    parser.add_argument("--batches", type=int, default=DEFAULT_BATCHES,
                        help="number of paired batches")
    parser.add_argument("--cold", type=int, default=DEFAULT_COLD,
                        help="cold attempts per version, scenario and batch")
    parser.add_argument("--warmup", type=int, default=DEFAULT_WARMUP,
                        help="warmup attempts per version, scenario and batch")
    parser.add_argument("--hot", type=int, default=DEFAULT_HOT,
                        help="hot attempts per version, scenario and batch")
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED,
                        help="seed of the paired version rotation")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2],
                        help="worktree root of the environment record")
    args = parser.parse_args(argv)
    try:
        servers = parse_servers(args.server)
    except ValueError as error:
        parser.error(str(error))
    if args.out.exists():
        parser.error(f"--out already exists: {args.out}")
    if args.cases == "all":
        cases = list(replay.MATRIX_CASES)
    else:
        cases = [case.strip() for case in args.cases.split(",") if case.strip()]
    unknown = [case for case in cases if case not in replay.CASES]
    if unknown:
        parser.error(f"unknown cases: {', '.join(unknown)}")
    if args.batches < 1:
        parser.error("--batches must be at least 1")
    for name, value in (("--cold", args.cold), ("--warmup", args.warmup),
                        ("--hot", args.hot)):
        if value < 0:
            parser.error(f"{name} must not be negative")
    out = args.out.resolve()
    servers = {role: path.resolve() for role, path in servers.items()}
    write_environment(out / ENVIRONMENT_FILE, servers,
                      {"batches": args.batches, "cold": args.cold, "warmup": args.warmup,
                       "hot": args.hot, "seed": args.seed, "cases": cases,
                       "versions": list(servers)},
                      root=args.root)
    summary = run_matrix(servers, cases, out, batches=args.batches, cold=args.cold,
                         warmup=args.warmup, hot=args.hot, seed=args.seed)
    print(json.dumps(summary, ensure_ascii=False), flush=True)
    return 1 if summary["failed"] or summary["safety_failure"] else 0


if __name__ == "__main__":
    sys.exit(main())
