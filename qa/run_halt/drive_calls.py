#!/usr/bin/env python3
"""Real-machine QA: every tool call a turn requested gets exactly one outcome.

Four scenarios, one scripted turn each (`mock_halt.py` SCRIPTED):

  truncated  the response ends in `max_tokens` with two complete calls. Neither
             may run, both must be answered, and the run must go on.
  stop       `chat.abort` lands during the first of three serial calls. The
             other two must never be requested, and both must be answered.
  steer      a message arrives during the first of two serial calls. It must
             reach the model in the same run, after both calls are answered.
  overlap    two read-only `file_read` calls. Both must be admitted before
             either settles: the session log shows they ran at the same time.

Three independent oracles, because each can be green for a wrong reason alone:
the session log (what Core recorded), the provider's request log (what the model
was shown) and files the commands leave (what really ran). Every "did not run"
claim is paired with a call that demonstrably did.

Usage:  drive_calls.py WS_URL SCENARIO SESSIONS_DB OBSERVATIONS QA_ROOT
"""
import asyncio
import json
import os
import sys
import time

import websockets

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "busy_input"))
from lib import SessionLog, log, reply, rpc  # noqa: E402

WS_URL, SCENARIO, DB, OBS_PATH, QA_ROOT = sys.argv[1:6]
STEER_TEXT = "qa steer: look at this instead"
CALL_EVENTS = ("tool_call_requested", "tool_execution_admitted", "tool_execution_settled",
               "tool_result", "tool_error")

PASS, FAIL = [], []


def check(ok, claim, detail=""):
    (PASS if ok else FAIL).append(claim)
    log(f"[{'PASS' if ok else 'FAIL'}] {claim}" + (f" — {detail}" if detail else ""))
    return ok


def call_id_of(payload):
    return payload.get("call_id") or (payload.get("key") or {}).get("call_id")


def recorded(slog, event_type):
    return [call_id_of(p) for p in slog.payloads(event_type)]


def answers(slog):
    """call id -> every delivered answer, as `(event type, text)`."""
    found = {}
    for event_type in ("tool_result", "tool_error"):
        for payload in slog.payloads(event_type):
            found.setdefault(call_id_of(payload), []).append(
                (event_type, str(payload.get("error") or ""))
            )
    return found


def ran_on_disk():
    """Names of the calls whose command really left its file."""
    prefix = "qa-ran-"
    return sorted({
        name[len(prefix):]
        for _, _, files in os.walk(QA_ROOT)
        for name in files
        if name.startswith(prefix)
    })


def provider_turns():
    with open(OBS_PATH) as fh:
        return [r for r in map(json.loads, fh) if r["kind"] == "turn"]


def print_sequence(slog):
    """The observed event order, for the acceptance record."""
    rows = []
    for event_type in CALL_EVENTS:
        for (seq, _), payload in zip(slog.rows(event_type), slog.payloads(event_type)):
            rows.append((seq, event_type, call_id_of(payload), payload.get("error") or ""))
    for event_type in ("assistant_message", "user_message", "run_started", "run_finished"):
        for seq, _ in slog.rows(event_type):
            rows.append((seq, event_type, "", ""))
    for seq, event_type, call_id, error in sorted(rows):
        log(f"  seq {seq:>3} {event_type:<24} {call_id:<18} {error[:90]}")


async def wait_until(predicate, budget):
    end = time.monotonic() + budget
    while time.monotonic() < end:
        if predicate():
            return True
        await asyncio.sleep(0.2)
    return False


async def main():
    # Unscoped: the scratch home holds one session, and the event table keys it
    # by the JSON session key rather than the string `chat.send` returns.
    slog = SessionLog(DB)
    async with websockets.connect(WS_URL, max_size=None) as ws:
        await rpc(ws, "connect", {"client_info": {"name": "qa-run-calls"}}, 1)
        await reply(ws, 1)
        await rpc(ws, "chat.send", {"message": "do some work", "channel": "gui:qa-calls"}, 2)
        accepted = (await reply(ws, 2))["result"]
        run_id, session_key = accepted["run_id"], accepted["session_key"]
        log(f"run accepted: {run_id} session {session_key}")

        if SCENARIO in ("stop", "steer"):
            # The session log is the clock: act once the first call is admitted.
            started = await wait_until(
                lambda: "toolu_qa_a" in recorded(slog, "tool_execution_admitted"), 60
            )
            if not check(started, "the first call is in flight before the driver acts"):
                print_sequence(slog)
                return report()
            await asyncio.sleep(1)
            if SCENARIO == "stop":
                await rpc(ws, "chat.abort", {"run_id": run_id, "session_key": session_key}, 3)
            else:
                await rpc(ws, "chat.send", {"message": STEER_TEXT, "session_key": session_key}, 3)
            sent = await reply(ws, 3)
            log("driver action ->", json.dumps(sent.get("result") or sent.get("error"))[:200])

        finished = await wait_until(lambda: slog.runs().get(run_id) is not None, 90)
        check(finished, "the run reaches a recorded outcome", f"runs={slog.runs()}")
        await asyncio.sleep(2)

    print_sequence(slog)
    answered = answers(slog)
    requested = recorded(slog, "tool_call_requested")
    # An unreadable log would satisfy every "was not requested" claim below.
    check(bool(requested), "the session log records the call that did run", str(requested))
    on_disk = ran_on_disk()
    turns = provider_turns()
    log(f"on disk: {on_disk}; provider turns: {[t['stop_reason'] for t in turns]}")

    expected_calls = {
        "truncated": ["toolu_qa_a", "toolu_qa_b", "toolu_qa_control"],
        "stop": ["toolu_qa_a", "toolu_qa_b", "toolu_qa_c"],
        "steer": ["toolu_qa_a", "toolu_qa_b"],
        "overlap": ["toolu_qa_a", "toolu_qa_b"],
    }[SCENARIO]
    counts = {call_id: len(answered.get(call_id, [])) for call_id in expected_calls}
    check(all(n == 1 for n in counts.values()), "every call has exactly one answer", str(counts))

    if SCENARIO == "truncated":
        not_run = ["toolu_qa_a", "toolu_qa_b"]
        check("control" in on_disk, "the control call really ran", str(on_disk))
        check(not {"a", "b"} & set(on_disk), "no truncated call left its file", str(on_disk))
        check(not set(not_run) & set(requested), "no truncated call was requested", str(requested))
        shown = json.dumps(turns[1]["messages"]) if len(turns) > 1 else ""
        check(
            shown.count("the response did not finish") == len(not_run),
            "the model is told about both calls on the next turn",
        )
        check(
            [t["stop_reason"] for t in turns] == ["max_tokens", "tool_use", "end_turn"],
            "the run goes on after the truncated turn without extra provider calls",
        )
    elif SCENARIO == "stop":
        not_run = ["toolu_qa_b", "toolu_qa_c"]
        check("a" in on_disk, "the first call really ran", str(on_disk))
        check(not {"b", "c"} & set(on_disk), "no pending call left its file", str(on_disk))
        check(requested == ["toolu_qa_a"], "no pending call was requested", str(requested))
        texts = [text for call_id in not_run for _, text in answered.get(call_id, [])]
        check(
            len(texts) == 2 and all("cancelled before this call started" in t for t in texts),
            "each pending call is answered as cancelled before it started",
            str(texts),
        )
        check(len(turns) == 1, "the provider is not asked again", f"{len(turns)} turns")
    elif SCENARIO == "overlap":
        def seqs(event_type):
            return {call_id_of(payload): seq for (seq, _), payload
                    in zip(slog.rows(event_type), slog.payloads(event_type))}
        admitted, settled = seqs("tool_execution_admitted"), seqs("tool_execution_settled")
        both = set(expected_calls)
        check(both <= set(admitted) and both <= set(settled),
              "both calls are admitted and settled", f"{admitted} {settled}")
        if both <= set(admitted) and both <= set(settled):
            check(max(admitted[c] for c in both) < min(settled[c] for c in both),
                  "both calls are admitted before either settles", f"{admitted} {settled}")
        results = {call_id_of(p): json.dumps(p) for p in slog.payloads("tool_result")}
        check(all(f"marker qa-read-{c[-1]}.txt" in results.get(c, "") for c in both),
              "each call returns its own file", str(answered))
        check([t["stop_reason"] for t in turns] == ["tool_use", "end_turn"],
              "the run goes on to the next turn", str([t["stop_reason"] for t in turns]))
    else:
        # A parked `bash` may return early on a steer, so the two calls are only
        # held to "answered"; the message itself is the claim.
        check("a" in on_disk, "the first call really ran", str(on_disk))
        shown = [STEER_TEXT in json.dumps(t["messages"]) for t in turns]
        check(len(shown) >= 2 and shown[0] is False and shown[1] is True,
              "the message reaches the model on the next turn", str(shown))
        check(len(slog.runs()) == 1, "it was answered by the same run", str(slog.runs()))
    return report()


def report():
    log(f"{len(PASS)} passed, {len(FAIL)} failed")
    for claim in FAIL:
        log("  FAILED:", claim)
    return len(FAIL)


if __name__ == "__main__":
    sys.exit(asyncio.run(main()) or 0)
