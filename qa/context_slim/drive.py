#!/usr/bin/env python3
"""Drive one context-slim phase through the real gateway, then judge it from
the two oracles that can settle it:

  * the mock's request log — what the server actually SENT (body + headers).
    Turn N+1's request carries turn N's tool_result, so it is also the record
    of what a tool handed the model.
  * the gateway's own replies and event frames (`chat.send`,
    `context.breakdown`, `events.subscribe` + `stream.*`).

Every negative check is anchored by a positive one first: "no reasoning was
copied" is also what a request that carried no reasoning at all would show,
so the phase first proves the reasoning is there.

Usage:  drive.py WS_URL DB PHASE REQUEST_LOG [ARM] [SERVER_LOG_DIR]
"""
import asyncio
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
import time

import websockets

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "busy_input"))
from lib import SessionLog  # noqa: E402

URL, DB, PHASE, LOG = sys.argv[1:5]
ARM = sys.argv[5] if len(sys.argv) > 5 else ""
LOG_DIR = sys.argv[6] if len(sys.argv) > 6 else ""


def server_log_line(needle):
    """The first line of the server's file log containing `needle`, or ""."""
    if not LOG_DIR or not os.path.isdir(LOG_DIR):
        return ""
    for name in sorted(os.listdir(LOG_DIR)):
        with open(os.path.join(LOG_DIR, name), errors="replace") as fh:
            for line in fh:
                if needle in line:
                    return line
    return ""
NEEDLE = "QA_NEEDLE_LINE"


async def read_saved_tail(ws, call_id, key, offset, request_id):
    reply, _ = await call(ws, request_id, "trace.tool_output", {
        "session_key": key,
        "tool_call_id": call_id,
        "offset": offset,
        "limit": 512,
    })
    page = reply.get("result") or {}
    return page.get("source") == "persisted" and NEEDLE in page.get("text", ""), reply


async def overflow_restart():
    saved = json.loads(Path(LOG).with_name("trace-recovery.json").read_text())
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-slim")
        ok, reply = await read_saved_tail(ws, saved["call_id"], saved["key"], saved["offset"], 2)
        check(ok, "the authenticated trace reader retrieved the saved tail after restart",
              json.dumps(reply.get("error")))


WARNING = "server_context_editing is enabled but"
CHANNEL = "gui:qa-context-slim"
rc = 0


def check(ok, label, detail=""):
    global rc
    print(f"  [{'PASS' if ok else 'FAIL'}] {label}" + (f" — {detail}" if detail else ""))
    if not ok:
        rc = 1
    return ok


def requests():
    try:
        with open(LOG) as fh:
            return [json.loads(line) for line in fh if line.strip()]
    except FileNotFoundError:
        return []


async def call(ws, rid, method, params, budget=60):
    await ws.send(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}))
    frames = []
    end = time.monotonic() + budget
    while time.monotonic() < end:
        m = json.loads(await asyncio.wait_for(ws.recv(), timeout=max(0.1, end - time.monotonic())))
        if m.get("id") == rid:
            return m, frames
        frames.append(m)
    raise TimeoutError(f"no reply to {method}")


async def connect(ws, name):
    reply, _ = await call(ws, 1, "connect", {"client": name, "version": "1"})
    return reply


async def send(ws, rid, message, session_key=None, *, attachments=None):
    params = {"message": message, "channel": CHANNEL}
    if session_key:
        params["session_key"] = session_key
    if attachments:
        params["attachments"] = attachments
    reply, frames = await call(ws, rid, "chat.send", params)
    if "error" in reply:
        print(f"  chat.send rejected: {json.dumps(reply['error'])[:300]}")
        return None, frames
    return reply.get("result", {}).get("session_key"), frames


async def wait_runs(count, budget=120):
    """`count` runs finished, and every one of them COMPLETED — a run that
    errored also writes `run_finished`, so its presence alone proves nothing."""
    slog = SessionLog(DB)
    row = await slog.wait_for("run_finished", count, budget)
    runs = slog.payloads("run_finished")
    return row is not None and all(r.get("outcome") == "completed" for r in runs), runs


async def collect_until_complete(ws, frames, budget=120):
    """Event method names on this socket until the run completes."""
    seen = [f.get("method") for f in frames if f.get("method")]
    end = time.monotonic() + budget
    while time.monotonic() < end and "stream.run_complete" not in seen:
        try:
            m = json.loads(await asyncio.wait_for(ws.recv(), timeout=max(0.1, end - time.monotonic())))
        except asyncio.TimeoutError:
            break
        if m.get("method"):
            seen.append(m["method"])
    return seen


def tool_names(body):
    return {t.get("name") for t in body.get("tools", []) if isinstance(t, dict)}


def anthropic_tool_results(body):
    """(tool name, text) of every tool_result in an Anthropic request body."""
    names = {}
    out = []
    for m in body.get("messages", []):
        c = m.get("content")
        if not isinstance(c, list):
            continue
        for b in c:
            if not isinstance(b, dict):
                continue
            if b.get("type") == "tool_use":
                names[b.get("id")] = b.get("name")
            elif b.get("type") == "tool_result":
                inner = b.get("content")
                if isinstance(inner, list):
                    text = "\n".join(x.get("text", "") for x in inner if isinstance(x, dict))
                else:
                    text = inner if isinstance(inner, str) else json.dumps(inner)
                out.append((names.get(b.get("tool_use_id")), text))
    return out


# ── phases ────────────────────────────────────────────────────────────────────


async def replay():
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-slim")
        key, _ = await send(ws, 2, "QA replay turn one")
        if not check(key is not None, "turn 1 accepted", f"session {key}"):
            return
        ok, runs = await wait_runs(1)
        check(ok, "turn 1 completed", json.dumps([r.get("outcome") for r in runs]))
        key2, _ = await send(ws, 3, "QA replay turn two", key)
        check(key2 is not None, "turn 2 accepted")
        ok, runs = await wait_runs(2)
        check(ok, "turn 2 completed", json.dumps([r.get("outcome") for r in runs])[:200])

    reqs = [r for r in requests() if r["path"].endswith("/chat/completions")]
    rejected = [r["n"] for r in reqs if r["rejected"]]
    check(bool(reqs), "the DeepSeek-classified host was reached", f"{len(reqs)} request(s)")
    check(not rejected, "no request was rejected for a missing reasoning_content",
          f"rejected #{rejected}")
    tooled = [r for r in reqs if r["body"].get("tools")]
    last = tooled[-1]["body"] if tooled else {}
    assistants = [m for m in last.get("messages", []) if m.get("role") == "assistant"]
    replayed = [m.get("reasoning_content", "") for m in assistants]
    check(len(assistants) >= 3, "turn 2's last request carries the earlier turns",
          f"{len(assistants)} assistant message(s)")
    check(all("reasoning_content" in m for m in assistants),
          "every prior assistant message carries reasoning_content",
          json.dumps([bool(x) for x in replayed]))
    check(sum(1 for x in replayed if "QA_REASONING_" in x) >= 2,
          "turn 1's reasoning is replayed verbatim (anchor for the next check)",
          json.dumps(replayed)[:240])
    stripped = json.dumps(
        [{k: v for k, v in m.items() if k != "reasoning_content"} for m in last.get("messages", [])]
    )
    check("QA_REASONING_" not in stripped,
          "the reasoning appears nowhere but reasoning_content (not in content, tool calls, "
          "tool results)")


async def carve():
    async def run(name, subscribe, message):
        async with websockets.connect(URL, max_size=None) as ws:
            await connect(ws, name)
            reply, _ = await call(ws, 2, "events.subscribe", subscribe)
            if "error" in reply:
                return None
            key, frames = await send(ws, 3, message)
            if key is None:
                return None
            return await collect_until_complete(ws, frames)

    control = await run("qa-carve-control", {"topics": ["stream.*"]}, "QA carve control")
    if not check(control is not None, "control run accepted"):
        return
    check("stream.reasoning" in control,
          "control: a plain stream.* subscriber receives stream.reasoning (anchor)",
          f"{len(control)} frame(s): {sorted(set(control))}")
    await wait_runs(1)
    carved = await run("qa-carve-except",
                       {"topics": ["stream.*"], "except": ["stream.reasoning"]},
                       "QA carve except")
    if not check(carved is not None, "carved run accepted"):
        return
    check(any(m.startswith("stream.") for m in carved),
          "carved: other stream.* frames still arrive", f"{sorted(set(carved))}")
    check("stream.reasoning" not in carved, "carved: no stream.reasoning frame arrives",
          f"{carved.count('stream.reasoning')} reasoning frame(s)")


async def ingress(breakdown, overflow=False):
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-slim")
        key, _ = await send(ws, 2, "QA ingress: run the big command")
        if not check(key is not None, "turn accepted", f"session {key}"):
            return
        ok, runs = await wait_runs(1, 180)
        check(ok, "turn completed", json.dumps([r.get("outcome") for r in runs]))

        reqs = [r for r in requests() if r["path"].endswith("/v1/messages")]
        bash = next(
            ((r, t) for r in reqs for (name, t) in anthropic_tool_results(r["body"])
             if name == "bash"),
            None,
        )
        if not check(bash is not None, "a bash tool_result reached the model"):
            return
        first, text = bash
        if overflow:
            check("[Full output persisted: " in text,
                  "the trace reader still has the saved output marker")
            check("no tool recovery route" in text, "the model sees why recovery is unavailable")
            check("file_read" not in text and "ctx_search" not in text,
                  "the result advertises no unavailable tools")
            root = Path(os.environ["ALEPH_HOME"]) / "data" / "tool_results"
            blobs = list(root.rglob("*_bash.txt"))
            if not check(len(blobs) == 1, "one original is in the result store"):
                return
            offset = blobs[0].read_bytes().find(NEEDLE.encode())
            if not check(offset >= 0, "the saved original contains the needle"):
                return
            tool_call_id = blobs[0].name.removesuffix("_bash.txt")
            ok, reply = await read_saved_tail(ws, tool_call_id, key, offset, 9)
            check(ok, "the authenticated trace reader retrieved the saved tail",
                  json.dumps(reply.get("error")))
            if ok:
                Path(LOG).with_name("trace-recovery.json").write_text(json.dumps({
                    "call_id": tool_call_id, "key": key, "offset": offset,
                }))
            created, _ = await call(ws, 10, "session.create", {"name": "main"})
            foreign_key = (created.get("result") or {}).get("session_key")
            if not check(foreign_key and foreign_key != key, "a distinct session was created"):
                return
            foreign, _ = await call(ws, 11, "trace.tool_output", {
                "session_key": foreign_key,
                "tool_call_id": tool_call_id,
                "offset": offset,
                "limit": 512,
            })
            check("error" in foreign and NEEDLE not in json.dumps(foreign),
                  "trace cannot retrieve the call through another session", str(foreign))
            return
        check("[Full output persisted: " in text, "the model-facing result is the persist marker",
              text[:160].replace("\n", " | "))
        check(NEEDLE not in text and "59999" not in text,
              "the body stayed on disk (no needle, no tail of the seq output)")
        named = [t for t in ("ctx_search", "file_read") if t in text]
        callable_ = tool_names(first["body"])
        expected_tool = "ctx_search"
        check(expected_tool in named,
              "the footer names retrieval supported for this source", str(named))
        check(all(t in callable_ for t in named),
              "every tool the footer names is in this request's tool list",
              f"named {named}; tools include ctx_search={('ctx_search' in callable_)}, "
              f"file_read={('file_read' in callable_)}")
        later = [r for r in reqs if r["n"] > first["n"]]
        # Far from the needle, so a ctx_search section around it cannot carry it.
        body_probe = "12345\\n12346"
        check(bool(later) and all(body_probe not in json.dumps(r["body"]) for r in later),
              "no later request carries the offloaded body", f"{len(later)} later request(s)")
        hit = next(
            (t for r in reqs for (name, t) in anthropic_tool_results(r["body"])
             if name == expected_tool),
            None,
        )
        check(hit is not None, f"{expected_tool} ran")
        check(hit is not None and NEEDLE in hit,
              f"{expected_tool} returned the needle from the persisted original",
              (hit or "")[:200].replace("\n", " | "))

        if breakdown:
            reply, _ = await call(ws, 9, "context.breakdown", {"session_key": key})
            res = reply.get("result") or {}
            if not check("error" not in reply, "context.breakdown answered",
                         json.dumps(reply.get("error"))[:200]):
                return
            print(f"  context.breakdown: {json.dumps(res)[:400]}")
            messages = res.get("messages") or {}
            tool_output = res.get("tool_output") or {}
            if breakdown == "absent":
                # `[context_budget] enabled = false`: no ContextBudget, so
                # nothing measured the message split. tool_output is the
                # ingress tally and runs either way — the anchor that this
                # reply is a real breakdown, not an empty one.
                check(not messages, "opted out: no messages row", json.dumps(messages))
                check((tool_output.get("offloaded") or 0) >= 1,
                      "opted out: tool_output still counts the Layer-2 offload",
                      json.dumps(tool_output))
                return
            check((messages.get("tool_results") or 0) > 0,
                  "messages.tool_results > 0", json.dumps(messages))
            check(isinstance(tool_output.get("since_unix_ms"), int),
                  "tool_output carries since_unix_ms", json.dumps(tool_output))
            check((tool_output.get("offloaded") or 0) >= 1,
                  "tool_output counts the Layer-2 offload", json.dumps(tool_output))


def result_budget_consts():
    """`(DEFAULT_RESULT_BUDGET_TOKENS, MAX_RESULT_BUDGET_TOKENS)`, read from the
    source that owns them — the gate arm's window is those two numbers, and a
    copy written here would keep testing the old window after either moves."""
    import re
    src = open(os.path.join(os.path.dirname(__file__), "..", "..", "src", "tools",
                            "result_processing.rs")).read()

    def const(name):
        m = re.search(rf"pub const {name}: usize = ([0-9_]+);", src)
        if not m:
            raise SystemExit(f"cannot find {name} in result_processing.rs")
        return int(m.group(1).replace("_", ""))

    return const("DEFAULT_RESULT_BUDGET_TOKENS"), const("MAX_RESULT_BUDGET_TOKENS")


async def gate():
    """A result between the per-result default (DEFAULT_RESULT_BUDGET_TOKENS)
    and the read window it used to be (MAX_RESULT_BUDGET_TOKENS) is offloaded
    now — and would have passed verbatim before."""
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-slim")
        key, _ = await send(ws, 2, "QA gate: a mid-sized output")
        if not check(key is not None, "turn accepted", f"session {key}"):
            return
        ok, runs = await wait_runs(1, 180)
        check(ok, "turn completed", json.dumps([r.get("outcome") for r in runs]))
        reply, _ = await call(ws, 9, "context.breakdown", {"session_key": key})
    tool_output = (reply.get("result") or {}).get("tool_output") or {}
    produced = tool_output.get("produced_tokens") or 0
    # `produced_tokens` is `estimate_tokens_smart` of the tool's untouched
    # output — the same estimate, of the same string, that ingress compares
    # to the per-result budget (`ingress.rs`: `before > limit`). One call, so
    # it is this call's measure alone.
    low, high = result_budget_consts()
    in_range = tool_output.get("calls") == 1 and low < produced <= high
    check(in_range,
          f"precondition: the output measures {low} < tokens <= {high} "
          "(DEFAULT_RESULT_BUDGET_TOKENS, MAX_RESULT_BUDGET_TOKENS), as Layer 2 measures it",
          json.dumps(tool_output) + ("" if in_range else " — retune QA_GATE_LINES"))
    reqs = [r for r in requests() if r["path"].endswith("/v1/messages")]
    text = next((t for r in reqs for (name, t) in anthropic_tool_results(r["body"])
                 if name == "bash"), None)
    if not check(text is not None, "a bash tool_result reached the model"):
        return
    check("[Full output persisted: " in text,
          "under the per-result default it is offloaded (marker + recovery footer), not verbatim",
          text[:160].replace("\n", " | "))



async def firstparty():
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-slim")
        key, _ = await send(ws, 2, f"QA first-party ({ARM})")
        if not check(key is not None, "turn accepted"):
            return
        ok, runs = await wait_runs(1)
        check(ok, "turn completed", json.dumps([r.get("outcome") for r in runs]))
    reqs = [r for r in requests() if r["path"].endswith("/v1/messages")]
    after = next((r for r in reqs if anthropic_tool_results(r["body"])), None)
    if not check(after is not None, "a request after the tool call was sent"):
        return
    body, headers = after["body"], after["headers"]
    blocks = [b for m in body.get("messages", []) if isinstance(m.get("content"), list)
              for b in m["content"] if isinstance(b, dict)]
    thinking = [b for b in blocks if b.get("type") == "thinking"]
    uses = [b for b in blocks if b.get("type") == "tool_use"]
    check(bool(thinking) and all(b.get("signature") for b in thinking),
          "the signed thinking block is replayed (anchor)", f"{len(thinking)} block(s)")
    copied = [b for b in uses if "reasoning_content" in (b.get("input") or {})]
    beta = headers.get("anthropic-beta", "")
    cm = body.get("context_management")
    if ARM == "1p":
        check(not copied, "first-party: no reasoning_content copied into tool_use.input",
              f"{len(copied)}/{len(uses)} copied")
        check(cm == {"edits": [{"type": "clear_tool_uses_20250919"}]},
              "first-party + enabled: context_management.edits is on the wire", json.dumps(cm))
        check("context-management-2025-06-27" in beta, "…with its beta header", beta)
        check(os.path.isdir(LOG_DIR) and not server_log_line(WARNING),
              "first-party: no 'has no effect' warning in the server log (the other half)")
    else:
        check(bool(copied) and len(copied) == len(uses),
              "custom host: the reasoning_content copy is kept (status quo, U1)",
              f"{len(copied)}/{len(uses)} copied")
        check(cm is None, "custom host: no context_management even though enabled",
              json.dumps(cm))
        check("context-management-2025-06-27" not in beta, "…and no beta", beta)
        said = server_log_line(WARNING)
        check(bool(said), "the server log says the setting has no effect here",
              said.strip()[:200])


def seed_footprint():
    with sqlite3.connect(f"file:{DB}?mode=ro", uri=True) as conn:
        return conn.execute(
            "select count(*), coalesce(sum(length(cast(payload_json as blob))), 0) "
            "from session_events"
        ).fetchone()


def gateway_peak_rss_kib():
    pid = os.environ.get("QA_SERVER_PID")
    if pid:
        status = Path(f"/proc/{pid}/status")
        if status.exists():
            for line in status.read_text().splitlines():
                if line.startswith("VmHWM:"):
                    return int(line.split()[1])
    return None


async def history():
    """Measure receipt of a real model request after a deterministic replay."""
    payload = ("上下文重放. Rust `const ITEMS: [usize; 3] = [1, 2, 3];`\n" * 60).rstrip()
    turns = int(os.environ.get("QA_HISTORY_TURNS", "12"))
    assert turns > 0
    image = None
    if os.environ.get("QA_HISTORY_IMAGE") == "1":
        image = {"name": "pixel.png", "mime_type": "image/png", "data": (
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jvlkAAAAASUVORK5CYII="
        )}
    started = []
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-history")
        key = None
        for turn in range(turns + 1):
            marker = f"QA history turn {turn:03d}:"
            if turn == turns:
                seed_rows, seed_payload_bytes = seed_footprint()
            started.append(time.monotonic_ns())
            key, _ = await send(ws, 2 + turn, f"{marker}\n{payload}", key,
                                attachments=[image] if image and turn == 1 else None)
            if not check(key, f"history turn {turn} accepted"):
                return
            ok, runs = await wait_runs(turn + 1)
            if not check(ok, f"history turn {turn} completed", str(len(runs))):
                return
    all_requests = requests()
    payloads = [r for r in all_requests if r["body"].get("tools")]
    matching = [r for r in payloads if marker in json.dumps(r["body"]["messages"], ensure_ascii=False)]
    if not check(len(payloads) == turns + 1 and len(matching) == 1,
                 "exactly one model request per user turn", str(len(payloads))):
        return
    req = matching[0]
    messages = json.dumps(req["body"]["messages"], ensure_ascii=False, sort_keys=True)
    if not check(all(f"QA history turn {i:03d}:" in messages for i in range(turns + 1)),
                 "provider received all history markers"):
        return
    if image:
        image_sources = [block.get("source") for message in req["body"]["messages"]
                         for block in message["content"] if isinstance(block, dict)
                         and block.get("type") == "image"]
        check(image_sources == [{"type": "base64", "media_type": "image/png", "data": image["data"]}],
              "provider replay contains the exact image bytes once")
    summarizer_system = "You are a precise summarizer."
    summaries = [r["body"]["messages"] for r in all_requests
                 if summarizer_system in json.dumps(r["body"].get("system"))]
    if os.environ.get("QA_HISTORY_MEMORY") == "off":
        check(not summaries, "no background summarizer calls in the isolated arm", str(len(summaries)))
    escaped_home = json.dumps(os.environ["ALEPH_HOME"], ensure_ascii=False)[1:-1]

    def request_digest(body, *, normalize_home):
        serialized = json.dumps(body, ensure_ascii=False, sort_keys=True)
        if normalize_home:
            serialized = serialized.replace(escaped_home, "<QA_ALEPH_HOME>")
        return hashlib.sha256(serialized.encode()).hexdigest()

    sample = {
        "history_turns": turns,
        "request_ms": (req["received_ns"] - started[-1]) / 1e6,
        "cold_request_ms": (payloads[0]["received_ns"] - started[0]) / 1e6,
        "request_windows_ns": list(zip(started, [item["received_ns"] for item in payloads])),
        "request_bytes": req["body_bytes"],
        "message_bytes": len(messages.encode()),
        "message_sha256": hashlib.sha256(messages.encode()).hexdigest(),
        "raw_request_sha256": request_digest(req["body"], normalize_home=False),
        "request_sha256": request_digest(req["body"], normalize_home=True),
        "request_digests": [request_digest(item["body"], normalize_home=True) for item in payloads],
        "auxiliary_requests": len(all_requests) - len(payloads),
        "summarizer_requests": len(summaries),
        "unique_summarizer_prompts": len({json.dumps(msgs, sort_keys=True) for msgs in summaries}),
        "seed_rows": seed_rows,
        "seed_payload_bytes": seed_payload_bytes,
        "gateway_peak_rss_kib": gateway_peak_rss_kib(),
    }
    print("QA_HISTORY_SAMPLE", json.dumps(sample, sort_keys=True))


async def fold():
    """Fold two live spans, leaving the second tail available for a restart."""
    payload = ("Context fold fixture. Rust `const ITEMS: [usize; 3] = [1, 2, 3];`\n" * 80).rstrip()
    results = []
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-fold")
        key = None
        for turn in range(12):
            key, _ = await send(ws, 10 + turn, f"QA history turn {turn:03d}:\n{payload}", key)
            if not check(key, f"fold seed turn {turn} accepted"):
                return
            ok, _ = await wait_runs(turn + 1)
            if not check(ok, f"fold seed turn {turn} completed"):
                return
            if turn in (5, 11):
                reply, _ = await call(ws, 30 + turn, "session.compact", {"session_key": key})
                result = reply.get("result", {})
                if not check(result.get("compacted", 0) > 0 and result.get("tokens_saved", 0) > 0,
                             f"manual fold after turn {turn} committed and removed tokens", str(reply)[:700]):
                    return
                results.append(result)
        reply, _ = await call(ws, 50, "diagnostics.run", {"only": ["core/fold-economics"]})
    slog = SessionLog(DB)
    folds = slog.payloads("fold_recorded")
    check(len(slog.sessions()) == 1 and len(folds) == 2
          and len(slog.rows("compaction_performed")) == 2,
          "both fold records and checkpoints are committed", str(folds))
    finding = next(iter(reply.get("result", {}).get("findings", [])), {})
    check(finding.get("check_id") == "core/fold-economics"
          and "No folds to judge" not in finding.get("title", ""),
          "fold diagnostics recognize committed folds", str(finding)[:600])
    requests_with_tools = [r["body"]["messages"] for r in requests() if r["body"].get("tools")]
    check(len(requests_with_tools) == 12 and all(
        "QA history turn 000:" not in json.dumps(messages, ensure_ascii=False)
        for messages in requests_with_tools[6:]
    ), "retired transcript stays out of all six requests after the first fold")
    seeded_texts = [row.get("content", {}).get("text", "") for row in slog.payloads("user_message")]
    seed_count = sum(text.startswith("QA history turn ") for text in seeded_texts)
    check(seed_count == 12, "each user turn was durably imported exactly once", str(seed_count))
    Path(LOG).with_name("fold-evidence.json").write_text(json.dumps({
        "session_key": key, "folds": folds, "results": results, "diagnostics": finding,
        "model_message_counts": [len(messages) for messages in requests_with_tools],
        "seed_count": seed_count,
    }, indent=2) + "\n")


async def fold_restart():
    evidence = json.loads(Path(LOG).with_name("fold-evidence.json").read_text())
    key = evidence["session_key"]
    marker = "QA history turn 012:"
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-fold-restart")
        resumed, _ = await send(ws, 2, f"{marker} Reopen the folded session.", key)
        if not check(resumed == key, "reopened the original session"):
            return
        ok, _ = await wait_runs(13)
        if not check(ok, "the reopened run completed"):
            return
    payloads = [r["body"] for r in requests() if r["body"].get("tools")]
    messages = json.dumps(payloads[-1]["messages"], ensure_ascii=False, sort_keys=True)
    check(marker in messages and "QA reply 011." in messages
          and "QA history turn 000:" not in messages,
          "provider receives the new task and protected tail, with the old span folded")
    check(evidence["results"][-1]["summary"] in messages,
          "provider receives the latest committed summary")
    evidence["reopened_request_message_sha256"] = hashlib.sha256(messages.encode()).hexdigest()
    Path(LOG).with_name("fold-evidence.json").write_text(json.dumps(evidence, indent=2) + "\n")


async def usage():
    """Verify provider cache fields from SSE through durable traces and doctor."""
    zeros = os.environ.get("QA_USAGE_ZERO_READS") == "1"
    read_case, read_count = ("zero", 10) if zeros else ("read", 6)
    cases = [read_case] * read_count + ["creation"] * 5 + ["unreported"]
    async with websockets.connect(URL, max_size=None) as ws:
        await connect(ws, "qa-context-usage")
        key = None
        for turn, case in enumerate(cases, 1):
            key, _ = await send(ws, turn + 1, f"QA usage {case}: case {turn}.", key)
            if not check(key, f"usage case {turn} accepted"):
                return
            ok, _ = await wait_runs(turn)
            if not check(ok, f"usage case {turn} settled"):
                return
        reply, _ = await call(ws, 20, "diagnostics.run", {
            "only": ["core/cache-hit-rate", "core/fold-economics"],
        })
    findings = {item["check_id"]: item for item in reply.get("result", {}).get("findings", [])}
    trace_db = Path(DB).with_name("state.db")
    with sqlite3.connect(f"file:{trace_db}?mode=ro", uri=True) as conn:
        observed = [json.loads(row[0]) for row in conn.execute(
            "select event_json from task_traces where event_kind = 'provider_usage' order by id"
        )]
    totals = [(r["input_tokens"], r["output_tokens"], r["cache_read_tokens"],
               r["cache_creation_tokens"]) for r in observed]
    read_tokens = 0 if zeros else 150
    check(totals == [(50, 12, read_tokens, None)] * read_count + [(50, 12, None, 150)] * 5,
          "durable usage preserves cache writes, observed reads, and absent usage", str(totals))
    cache = findings.get("core/cache-hit-rate", {})
    if zeros:
        check(cache.get("severity") == "warning" and "0%" in cache.get("title", "")
              and cache.get("detail", "").startswith("across 10 cache-reporting calls"),
              "cache diagnostics include explicit zero without a write count", str(cache))
    else:
        check(cache.get("title") == "Not enough cache-active calls"
              and cache.get("detail", "").startswith("6 cache-reporting call(s)"),
              "cache diagnostics count only observed reads in the measured rate", str(cache))
    folds = findings.get("core/fold-economics", {})
    check(folds.get("title") == "No folds to judge in the last 24h",
          "fold diagnostics find no measured folds in this fixture", str(folds))
    Path(LOG).with_name("usage-evidence.json").write_text(json.dumps({
        "traces": observed, "diagnostics": reply,
    }, indent=2) + "\n")


def main():
    if PHASE == "replay":
        asyncio.run(replay())
    elif PHASE == "carve":
        asyncio.run(carve())
    elif PHASE == "ingress":
        asyncio.run(ingress(None))
    elif PHASE == "overflow":
        asyncio.run(ingress(None, overflow=True))
    elif PHASE == "overflow-restart":
        asyncio.run(overflow_restart())
    elif PHASE == "breakdown":
        asyncio.run(ingress("present"))
    elif PHASE == "optout":
        asyncio.run(ingress("absent"))
    elif PHASE == "gate":
        asyncio.run(gate())
    elif PHASE == "firstparty":
        asyncio.run(firstparty())
    elif PHASE == "history":
        asyncio.run(history())
    elif PHASE == "fold":
        asyncio.run(fold())
    elif PHASE == "fold-restart":
        asyncio.run(fold_restart())
    elif PHASE == "usage":
        asyncio.run(usage())
    print(f"\n{PHASE}{'/' + ARM if ARM else ''}: {'PASS' if rc == 0 else 'FAIL'}")
    sys.exit(rc)


main()
