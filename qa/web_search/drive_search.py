#!/usr/bin/env python3
"""What the model received, and what the backend was asked.

Two oracles, and the phases need both:

  * the mock provider's request log — turn N+1 carries turn N's `tool_result`
    verbatim, so it is the only record of what the search tool actually handed
    back. The tool's RPC reply is a different object on a different path.
  * each mock SearXNG's request log — the query string that went over the
    wire, which is the only place a claim like "`recency` reaches the backend"
    can be settled.

Every phase anchors before it negates. "the notes do not say X" and "no
request arrived" are both satisfied by a turn that never ran, so each phase
first proves the search returned something before asserting anything about
what it says.

Usage:  drive_search.py WS_URL PHASE LLM_LOG SEARX_LOG [SEARX_LOG_2]
"""
import asyncio
import json
import os
import sys
import time

URL, PHASE, LLM_LOG = sys.argv[1], sys.argv[2], sys.argv[3]
SEARX_LOGS = sys.argv[4:]
BUDGET = float(60 if PHASE in ("reach", "degrade", "empty") else 120)  # two-arm phases get 120

# Markers carried in the query text, because `SearchOutput` echoes `query`.
# Attribution by content, never by turn number: a run opens with a
# strategy-planner call that advances the mock's counter without emitting a
# tool call, so "turn 2 holds turn 1's result" is false.
ARM_DOMAINS = "QA_ARM_DOMAINS"
ARM_PLAIN = "QA_ARM_PLAIN"
ARM_FANOUT = "QA_ARM_FANOUT"
ARM_SOLO = "QA_ARM_SOLO"
ARM_DEMOTE_1 = "QA_ARM_DEMOTE_ONE"
ARM_DEMOTE_2 = "QA_ARM_DEMOTE_TWO"

rc = 0


def check(ok, label, detail=""):
    global rc
    print(f"  [{'PASS' if ok else 'FAIL'}] {label}" + (f" — {detail}" if detail else ""))
    if not ok:
        rc = 1


def tool_results():
    """Every `tool_result` payload the LLM log has seen, oldest first, deduped."""
    out, seen = [], set()
    try:
        fh = open(LLM_LOG)
    except FileNotFoundError:
        return out
    with fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            for m in json.loads(line)["body"].get("messages", []):
                content = m.get("content")
                if not isinstance(content, list):
                    continue
                for block in content:
                    if not isinstance(block, dict) or block.get("type") != "tool_result":
                        continue
                    c = block.get("content")
                    if isinstance(c, str):
                        text = c
                    elif isinstance(c, list):
                        text = " ".join(b.get("text", "") for b in c if isinstance(b, dict))
                    else:
                        text = json.dumps(c)
                    if text not in seen:
                        seen.add(text)
                        out.append(text)
    return out


def wait_for(predicate):
    end = time.monotonic() + BUDGET
    while time.monotonic() < end:
        for text in tool_results():
            if predicate(text):
                return text
        time.sleep(0.5)
    return None


def payload(text):
    """The `SearchOutput` inside a tool_result, as a dict.

    A tool_result's content is the JSON document *encoded as a JSON string*,
    so a naive substring test sees `provider\\":\\"alpha` and a check written
    for `"provider"` reports a missing field that is right there. That is how
    this fixture's first run reported a false FAIL next to a true one — the
    instrument and the defect were both real, and only parsing tells them
    apart. Phases asserting on structure (counts, per-row fields) use this;
    the substring phases above are asserting on prose, where it does not
    matter.
    """
    for _ in range(2):
        if isinstance(text, dict):
            return text
        try:
            text = json.loads(text)
        except (TypeError, ValueError):
            return None
    return text if isinstance(text, dict) else None


def requests_to(path):
    try:
        with open(path) as fh:
            return [line.strip() for line in fh if line.strip()]
    except FileNotFoundError:
        return []


async def ask(message):
    """One real message, through the surface a Panel uses."""
    import websockets
    async with websockets.connect(URL, max_size=None) as ws:
        await ws.send(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "connect",
                    "params": {"client": "qa-web-search", "version": "1"},
                }
            )
        )
        await ws.send(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "chat.send",
                    "params": {"message": message, "channel": "gui:qa-web-search"},
                }
            )
        )
        end = time.monotonic() + 30
        while time.monotonic() < end:
            m = json.loads(await asyncio.wait_for(ws.recv(), timeout=30))
            if m.get("id") == 2:
                if "error" in m:
                    print(f"  chat.send rejected: {json.dumps(m['error'])[:300]}")
                    return False
                return True
    return False


def main(desktop_call=None):
    message = f"search please ({PHASE})"
    if desktop_call:
        if PHASE == 'reach':
            for mode in ('draft', 'saved'):
                probe = desktop_call('search_config.test', {'name': 'searxng', 'mode': mode})
                check(probe['success'] and probe['verified'] == (mode == 'saved'),
                      f'Desktop {mode} probe returned the expected verification flag', str(probe))
        reply = desktop_call('chat.send', {'message': message, 'mode': 'chat'})
        check(bool(reply.get('session_key')), 'Desktop chat.send accepted the turn')
    elif not asyncio.run(ask(message)):
        check(False, "chat.send was accepted")
        return

    if PHASE == "reach":
        hit = wait_for(lambda t: "QA result 1" in t)
        if hit is None:
            check(False, "a search result reached the model", f"{len(tool_results())} tool_result(s)")
            return
        check(True, "a search result reached the model")
        asked = requests_to(SEARX_LOGS[0])
        check(bool(asked), "the backend was asked at all", f"{len(asked)} request(s)")
        check(
            any("time_range=week" in q for q in asked),
            "the freshness the model named reached the backend's query string",
            "; ".join(asked)[:300],
        )
        check(
            "provider_used" in hit and "searxng" in hit,
            "the answer names which backend answered",
            hit[:300],
        )
        return

    if PHASE == "degrade":
        hit = wait_for(lambda t: "QA result 1" in t)
        if hit is None:
            check(False, "the search still ran", f"{len(tool_results())} tool_result(s)")
            return
        check(True, "the search still ran despite an unsupported dimension")
        check(
            "domains" in hit and "searxng" in hit,
            "the answer names the dropped dimension and the backend that dropped it",
            hit[:400],
        )
        asked = requests_to(SEARX_LOGS[0])
        check(
            not any("domain" in q for q in asked),
            "and the backend was not sent a parameter it has no name for",
            "; ".join(asked)[:300],
        )
        return

    if PHASE == "order":
        # The arm that asks for a dimension only Exa can carry.
        domains = wait_for(lambda t: ARM_DOMAINS in t)
        if domains is None:
            check(False, "the domain-filtered arm ran", f"{len(tool_results())} tool_result(s)")
            return
        check("QA result 1" in domains, "the domain-filtered arm still got results", domains[:200])
        check(
            "answered after" in domains,
            "a backend that can carry `domains` was asked first, and its failure is reported",
            domains[:400],
        )
        # The control: identical config, same backends, no dimension asked for.
        # Without it a green above only says "exa always fails".
        plain = wait_for(lambda t: ARM_PLAIN in t)
        if plain is None:
            check(False, "the control arm ran", f"{len(tool_results())} tool_result(s)")
            return
        check("QA result 1" in plain, "the control arm got results", plain[:200])
        check(
            "answered after" not in plain,
            "with no dimension asked for, the default backend was asked first",
            plain[:400],
        )
        return

    if PHASE == "demote":
        # Two searches against one dead backend (`dead`, 503) in front of one
        # live backend (`live`). The claim is not "the answer is still right" —
        # it was right before this change too, because the chain always failed
        # over. The claim is that the second search does not pay the dead
        # backend's round trip again, and the only place that shows is how many
        # requests the dead backend received.
        one = wait_for(lambda t: ARM_DEMOTE_1 in t)
        two = wait_for(lambda t: ARM_DEMOTE_2 in t)
        if one is None or two is None:
            check(False, "both arms ran", f"{len(tool_results())} tool_result(s)")
            return
        check("QA result 1" in one, "the first-written arm got results", one[:160])
        check("QA result 1" in two, "the second-written arm got results", two[:160])

        # The effect, not the call. An answer produced by asking the dead
        # backend again and failing over is byte-identical to one produced by
        # skipping it; only the backend's own log can tell them apart.
        dead, live = requests_to(SEARX_LOGS[0]), requests_to(SEARX_LOGS[1])
        check(
            len(dead) == 1,
            "the dead backend was asked exactly once across both searches",
            f"{len(dead)} request(s): {'; '.join(dead)[:200]}",
        )
        check(
            len(live) == 2,
            "while the live backend answered both",
            f"{len(live)} request(s)",
        )
        if len(dead) != 1:
            return

        # WHICH arm ran first is not ours to assume, and this fixture's first
        # run is where that was learned: the mock provider indexes its spec
        # list off a GLOBAL turn counter that side-channel calls (strategy
        # planning, titling) also advance, so `spec[0]` need not be the first
        # tool turn — and on the run that taught us this, it was not. Every
        # other two-arm phase asserts per-arm content, which is order-free, so
        # nothing had caught it. Read the order off the dead backend's one
        # request, which is the same log the counts above come from.
        marked = [m for m in (ARM_DEMOTE_1, ARM_DEMOTE_2) if m in dead[0]]
        if len(marked) != 1:
            check(False, "the dead backend's one request names exactly one arm", dead[0][:200])
            return
        by_arm = {ARM_DEMOTE_1: one, ARM_DEMOTE_2: two}
        first = by_arm.pop(marked[0])
        second = next(iter(by_arm.values()))
        check(
            "answered after" in first,
            "the search that reached the dead backend reports its failure",
            first[:400],
        )
        check(
            "answered after" not in second,
            "and the one that did not reports no failure, because nothing failed",
            second[:400],
        )
        return

    if PHASE == "empty":
        hit = wait_for(lambda t: "QA result 1" in t)
        if hit is None:
            check(False, "the chain produced results", f"{len(tool_results())} tool_result(s)")
            return
        first, second = requests_to(SEARX_LOGS[0]), requests_to(SEARX_LOGS[1])
        check(bool(first), "the first backend was asked", f"{len(first)} request(s)")
        check(
            bool(second),
            "a zero-result answer did not end the chain: the next backend was asked too",
            f"{len(second)} request(s)",
        )
        # Which instance answered, taken from the caller rather than guessed
        # from a log filename: the results themselves are tagged with the port
        # that produced them, and that tag is the only thing that tells the two
        # identical-looking backends apart.
        tag = os.environ.get("QA_EXPECT_TAG", "")
        check(
            bool(tag) and tag in hit,
            f"and the results came from the backend that had any ({tag or 'no tag given'})",
            hit[:200],
        )
        return

    if PHASE == "fanout":
        merged = wait_for(lambda t: ARM_FANOUT in t)
        if merged is None:
            check(False, "the fan-out arm ran", f"{len(tool_results())} tool_result(s)")
            return
        check("QA result 1" in merged, "the fan-out arm got results", merged[:200])

        first, second = requests_to(SEARX_LOGS[0]), requests_to(SEARX_LOGS[1])
        check(bool(first), "the first named backend was asked", f"{len(first)} request(s)")
        check(
            bool(second),
            "and so was the second — naming two backends asks both",
            f"{len(second)} request(s)",
        )
        # `fallback_providers` is empty in this phase's config, so a chain run
        # could never have reached `bravo`. That is what makes the line above
        # a claim about fan-out rather than about failover.
        check(
            "alpha" in merged and "bravo" in merged,
            "the answer names both backends as having answered",
            merged[:400],
        )
        # The shared page arrives from the two instances under two spellings
        # that differ by a tracking parameter, a `www.` and a trailing slash.
        # Collapsing them is url normalisation; keeping both would be string
        # equality, and the count is the only place the difference shows.
        check(
            "merged" in merged,
            "the same page found by both backends was merged, and the answer says so",
            merged[:400],
        )
        out = payload(merged)
        rows = out.get("results", []) if out else []
        check(
            len(rows) == 3,
            "one row for the shared page, both distinct pages kept",
            f"{len(rows)} row(s): {[r.get('url') for r in rows]}",
        )
        # Per-result attribution is the field the previous round left off the
        # tool face for want of a consumer. A merged set is that consumer —
        # and the names have to be the ones the caller used, not the provider
        # type shared by both instances, or the field cannot tell them apart.
        got = sorted({r.get("provider") for r in rows})
        check(
            got == ["alpha", "bravo"],
            "each merged row names the backend the caller named",
            f"row providers: {got}",
        )

        # Control: same config, same two backends, one of them named. If the
        # assertions above were satisfied by "every configured backend is
        # always asked", this arm would trip too.
        before_second = len(requests_to(SEARX_LOGS[1]))
        solo = wait_for(lambda t: ARM_SOLO in t)
        if solo is None:
            check(False, "the control arm ran", f"{len(tool_results())} tool_result(s)")
            return
        check("QA result 1" in solo, "the control arm got results", solo[:200])
        check(
            "bravo" not in solo,
            "naming one backend asks one backend",
            solo[:300],
        )
        check(
            len(requests_to(SEARX_LOGS[1])) == before_second,
            "and the backend that was not named received no further request",
            f"{before_second} -> {len(requests_to(SEARX_LOGS[1]))}",
        )
        solo_rows = (payload(solo) or {}).get("results", [])
        check(
            bool(solo_rows) and all("provider" not in r for r in solo_rows),
            "with one backend, per-result attribution is omitted rather than repeated",
            f"{len(solo_rows)} row(s), providers: {[r.get('provider') for r in solo_rows]}",
        )
        return

    check(False, f"unknown phase {PHASE}")


if URL == 'desktop':
    from desktop import desktop_rpc
    with desktop_rpc() as call:
        main(call)
else:
    main()
print(f"\n{'PASS' if rc == 0 else 'FAIL'} ({PHASE})")
sys.exit(rc)
