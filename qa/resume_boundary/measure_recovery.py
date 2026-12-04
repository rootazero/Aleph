#!/usr/bin/env python3
"""Measure matching, durably visible recovery outcomes from two Gateway builds."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
from statistics import median
import subprocess
import sys
import threading
import time


REPO = Path(__file__).resolve().parents[2]
CLOCKS = {"denied": "resume-1", "parked": "resume-1", "attribute": "boot-3"}
RECEIPT_FIELDS = ("replayed", "repaired", "resumed", "busy", "errors")


def session_parts(key):
    match = re.fullmatch(r"agent:([^:]+):([^:]+)(?::s(\d+))?", key)
    if not match:
        raise ValueError(f"unexpected session key: {key}")
    agent, main_key, epoch = match.groups()
    return agent, main_key, int(epoch or 0)


SESSION_PREDICATE = """json_extract(session_id, '$.type') = 'main'
    AND json_extract(session_id, '$.agent_id') = ?
    AND json_extract(session_id, '$.main_key') = ?
    AND json_extract(session_id, '$.epoch') = ?"""


def session_head(root):
    key = (root / "session_key.txt").read_text().strip()
    database = root / "home/.aleph/data/sessions.db"
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
        return db.execute(
            f"""SELECT session_id, seq, created_at FROM session_events
                WHERE {SESSION_PREDICATE} ORDER BY seq DESC LIMIT 1""",
            session_parts(key),
        ).fetchone()


def seed_history(root, session_id, head, at, count):
    database = root / "home/.aleph/data/sessions.db"
    with closing(sqlite3.connect(database)) as db, db:
        payloads = []
        for offset in range(1, count + 1):
            payload = json.dumps({"type": "hook_memo", "v": 1,
                                  "request_id": f"fixture-history-{offset}", "memo": "synthetic history", "at": at})
            payloads.append((session_id, head + offset, None, "hook_memo", payload, at))
        db.executemany(
            """INSERT INTO session_events(session_id, seq, turn_id, event_type, payload_json, created_at)
               VALUES (?, ?, ?, ?, ?, ?)""",
            payloads,
        )


def reuse_call_id(root, session_id):
    """Give the two interrupted calls the same model ID before the final boot."""
    database = root / "home/.aleph/data/sessions.db"
    with closing(sqlite3.connect(database)) as db, db:
        calls = db.execute(
            """SELECT turn_id, seq, json_extract(payload_json, '$.call_id')
               FROM session_events WHERE session_id = ? AND event_type = 'tool_call_requested'
               ORDER BY seq""",
            (session_id,),
        ).fetchall()
        if len(calls) != 2:
            raise RuntimeError(f"expected two genuine requests before reuse: {calls!r}")
        (first_turn, _, first_id), (last_turn, last_seq, last_id) = calls
        if first_turn == last_turn or first_id == last_id:
            raise RuntimeError(f"expected two distinct turns and original IDs: {calls!r}")
        kinds = ("assistant_message", "tool_call_requested", "tool_execution_tracked", "tool_execution_admitted")
        for kind in kinds:
            updated = db.execute(
                """UPDATE session_events SET payload_json = replace(payload_json, ?, ?)
                   WHERE session_id = ? AND turn_id = ? AND event_type = ? AND instr(payload_json, ?) > 0""",
                (json.dumps(last_id), json.dumps(first_id), session_id, last_turn, kind, json.dumps(last_id)),
            )
            if updated.rowcount != 1:
                raise RuntimeError(f"expected one {kind} carrying the second ID at request {last_seq}")


def invoke_resume(binary, command):
    deadline = time.monotonic() + 45
    unavailable = b"503 Service Unavailable: resume is unavailable: this server has no run executor wired"
    while True:
        completed = subprocess.run([binary, *command], capture_output=True)
        if completed.returncode == 0 or unavailable not in completed.stderr or time.monotonic() >= deadline:
            return completed
        time.sleep(0.2)


def competing_resume(binary, command, root):
    with ThreadPoolExecutor(max_workers=2) as clients:
        pending = [clients.submit(invoke_resume, binary, command) for _ in range(2)]
        responses = [client.result() for client in pending]
    failed = next((response for response in responses if response.returncode != 0), None)
    if failed:
        return failed
    receipts = [json.loads(response.stdout) for response in responses]
    (root / "competing-receipts.json").write_text(json.dumps(receipts))
    winners = [response for response, receipt in zip(responses, receipts) if receipt.get("resumed") == 1]
    busy = sum(receipt.get("busy", 0) for receipt in receipts)
    if len(winners) != 1 or busy != 1 or any(receipt.get("errors", 0) for receipt in receipts):
        raise RuntimeError(f"expected one continuation and one busy receipt: {receipts!r}")
    return winners[0]


def gateway_wrapper():
    root = Path(os.environ["QA_ROOT"])
    binary = os.environ["ZAHIR_AB_GATEWAY"]
    command = sys.argv[2:]
    if command[0] == "start":
        ordinal = len(list(root.glob("boot-*"))) + 1
        mark = root / f"boot-{ordinal}"
        if ordinal > 1:
            session_id, head, at = session_head(root)
            count = int(os.environ["ZAHIR_AB_HISTORY"])
            if count and ordinal == 2:
                seed_history(root, session_id, head, at, count)
                head += count
            if ordinal == 3 and os.environ["ZAHIR_AB_REUSE_CALL_ID"] == "1":
                reuse_call_id(root, session_id)
            mark.write_text(json.dumps([time.monotonic_ns(), session_id, head]))
        else:
            mark.touch()
    elif command[:2] == ["resume", "--json"]:
        session_id, head, _ = session_head(root)
        (root / "resume-1").write_text(json.dumps([time.monotonic_ns(), session_id, head]))
        if os.environ["ZAHIR_AB_COMPETING"] == "1":
            completed = competing_resume(binary, command, root)
        else:
            completed = invoke_resume(binary, command)
        sys.stdout.buffer.write(completed.stdout)
        sys.stderr.buffer.write(completed.stderr)
        sys.exit(completed.returncode)
    os.execv(binary, [binary, *command])


def answers_at(database, session_id, head):
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=0.1)) as db:
        rows = db.execute(
            """SELECT event_type, payload_json FROM session_events
               WHERE session_id = ? AND seq > ? AND retired_at IS NULL
                 AND event_type IN ('tool_result', 'tool_error')
               ORDER BY seq""",
            (session_id, head),
        ).fetchall()
    answers = []
    for kind, value in rows:
        payload = json.loads(value)
        answers.append({
            "kind": kind,
            "withheld": payload.get("delivery_unavailable", False),
            "value": payload.get("output", {}).get("value") if kind == "tool_result" else payload["error"],
        })
    return answers


def assert_reused_call_answers(database, session_id, head):
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
        rows = db.execute(
            """SELECT event_type = 'tool_call_requested', turn_id, json_extract(payload_json, '$.call_id')
               FROM session_events WHERE session_id = ? AND retired_at IS NULL AND
               ((seq <= ? AND event_type = 'tool_call_requested') OR
                (seq > ? AND event_type IN ('tool_error', 'tool_result')))
               ORDER BY seq""",
            (session_id, head, head),
        ).fetchall()
    requests = [(turn, call) for requested, turn, call in rows if requested]
    answers = [(turn, call) for requested, turn, call in rows if not requested]
    if (len(requests) != 2 or requests[0][0] == requests[1][0] or requests[0][1] != requests[1][1]
            or sorted(requests) != sorted(answers)):
        raise RuntimeError(f"expected one answer per reused call ID and turn: {rows!r}")


def observe_commits(root, anchor, stopped, observed):
    clock = root / anchor
    database = root / "home/.aleph/data/sessions.db"
    boundary = None
    while not stopped.wait(0.005):
        try:
            if boundary is None:
                _, session_id, head = json.loads(clock.read_text())
                boundary = (session_id, head)
            answers = answers_at(database, *boundary)
        except (FileNotFoundError, ValueError, sqlite3.OperationalError):
            continue
        if len(answers) > len(observed):
            seen_ns = time.monotonic_ns()
            observed.extend([seen_ns] * (len(answers) - len(observed)))


def run_sample(root, stage, label, sample, binary, wrapper, gateway_port, mock_port, history, reuse_id, competing):
    root.mkdir()
    env = dict(os.environ, QA_ROOT=str(root), KEEP="1", SKIP_BUILD="1",
               ALEPH_QA_SERVER_BIN=str(wrapper), ZAHIR_AB_GATEWAY=str(binary),
               ZAHIR_AB_HISTORY=str(history), ZAHIR_AB_REUSE_CALL_ID="1" if reuse_id else "0",
               ZAHIR_AB_COMPETING="1" if competing else "0",
               GATEWAY_PORT=str(gateway_port), MOCK_PORT=str(mock_port))
    anchor = CLOCKS[stage]
    stopped = threading.Event()
    observed = []
    observer = threading.Thread(target=observe_commits, args=(root, anchor, stopped, observed))
    observer.start()
    try:
        with (root / "qa.log").open("w") as log:
            completed = subprocess.run(["bash", "qa/resume_boundary/run.sh", stage], cwd=REPO,
                                       env=env, stdout=log, stderr=subprocess.STDOUT)
        if completed.returncode:
            raise RuntimeError(f"{stage} fixture exited {completed.returncode}, see {root / 'qa.log'}")
    finally:
        stopped.set()
        observer.join()

    started_ns, session_id, head = json.loads((root / anchor).read_text())
    boot = sorted(root.glob("boot-*"))[-1]
    boot_ns, _, _ = json.loads(boot.read_text())
    database = root / "home/.aleph/data/sessions.db"
    answers = answers_at(database, session_id, head)
    if reuse_id:
        assert_reused_call_answers(database, session_id, head)
    expected_count = 2 if stage == "attribute" else 1
    if len(observed) != expected_count or len(answers) != expected_count:
        raise RuntimeError(f"{root} expected {expected_count} answers, recorded {len(answers)}, observed {len(observed)} commits")
    model_requests = [json.loads(line)["body"] for line in (root / "requests.jsonl").read_text().splitlines()]
    tool_requests = [body for body in model_requests if body.get("tools")]
    # Child requests may reach the mock before each Gateway kill. The parent
    # can quote the task later, so identify the child by its opening message.
    first_messages = [body["messages"][0] for body in tool_requests if body.get("messages")]
    child_turns = sum(
        message.get("role") == "user" and message.get("content") == "qa-child-slow: wait for the operator"
        for message in first_messages
    )
    tool_turns = len(tool_requests) - child_turns
    if tool_turns != expected_count + 1 or child_turns > (2 if stage == "attribute" else 0):
        raise RuntimeError(f"{root} expected {expected_count + 1} parent tool requests, "
                           f"observed {tool_turns} parent and {child_turns} child requests")
    receipt_path = root / "receipt.json"
    receipt = json.loads(receipt_path.read_text()) if receipt_path.is_file() else None
    signature = {"answers": answers, "parent_tool_surfaced_model_requests": tool_turns,
                 "resume_receipt": None if receipt is None else {key: receipt.get(key, 0) for key in RECEIPT_FIELDS}}
    timings = {"action_to_first_ms": round((observed[0] - started_ns) / 1_000_000, 3),
               "action_to_last_ms": round((observed[-1] - started_ns) / 1_000_000, 3),
               "boot_to_last_ms": round((observed[-1] - boot_ns) / 1_000_000, 3)}
    result = dict(stage=stage, label=label, sample=sample, signature=signature,
                  child_tool_surfaced_model_requests=child_turns, **timings)
    if competing:
        receipts = json.loads((root / "competing-receipts.json").read_text())
        result["competing_busy"] = sum(receipt.get("busy", 0) for receipt in receipts)
    print(json.dumps(result), flush=True)
    return timings, signature


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path, help="new directory for fixture databases and logs")
    parser.add_argument("--stages", nargs="+", choices=CLOCKS, default=["denied", "parked"])
    parser.add_argument("--pairs", type=int, default=5, help="measured pairs after one warm-up pair")
    parser.add_argument("--gateway-port", type=int, default=19493)
    parser.add_argument("--mock-port", type=int, default=19494)
    parser.add_argument("--history-rows", type=int, default=0,
                        help="add synthetic hook memos while the parked fixture is stopped")
    parser.add_argument("--reuse-call-id", action="store_true",
                        help="reuse the first model call ID across both attribute turns while the Gateway is stopped")
    parser.add_argument("--competing", action="store_true", help="issue two concurrent CLI resumes in the parked fixture")
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    if args.history_rows < 0 or (args.history_rows and args.stages != ["parked"]):
        parser.error("--history-rows requires --stages parked and a nonnegative count")
    if args.reuse_call_id and args.stages != ["attribute"]:
        parser.error("--reuse-call-id requires --stages attribute")
    if args.competing and args.stages != ["parked"]:
        parser.error("--competing requires --stages parked")
    binaries = {"A": args.baseline.resolve(strict=True), "B": args.candidate.resolve(strict=True)}
    result = args.output.resolve()
    result.mkdir(parents=True)
    wrapper = result / "gateway"
    script = Path(__file__).resolve()
    wrapper.write_text(f"#!/usr/bin/env python3\nimport os\nimport sys\n"
                       f"os.execv({sys.executable!r}, [{sys.executable!r}, {str(script)!r}, "
                       f"'--invoke-gateway', *sys.argv[1:]])\n")
    wrapper.chmod(0o700)
    for stage in args.stages:
        reference = None
        samples = {"A": [], "B": []}
        for sample in range(args.pairs + 1):
            order = "AB" if sample % 2 == 0 else "BA"
            for label in order:
                root = result / f"{stage}-{sample}-{label}"
                timings, signature = run_sample(root, stage, label, sample, binaries[label], wrapper,
                                                args.gateway_port, args.mock_port, args.history_rows,
                                                args.reuse_call_id, args.competing)
                if reference is None:
                    reference = signature
                if signature != reference:
                    raise RuntimeError(f"unequal outcomes for {root}: {signature!r} and {reference!r}")
                if sample:
                    samples[label].append(timings)
        summary = {}
        for label, rows in samples.items():
            summary[label] = {}
            for metric in rows[0]:
                values = [row[metric] for row in rows]
                summary[label][metric] = dict(median=round(median(values), 3), min=min(values), max=max(values))
        print(json.dumps(dict(stage=stage, history_rows=args.history_rows, reused_call_id=args.reuse_call_id,
                              competing=args.competing, pairs=args.pairs, summary=summary)), flush=True)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--invoke-gateway"]:
        gateway_wrapper()
    else:
        main()
