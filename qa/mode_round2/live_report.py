"""Summarize captured bridge trials without treating missing replies as valid labels."""

import argparse
import hashlib
import json
import math
import random
from pathlib import Path

EXPECTED = ("chat", "code", "work")


def parse(text, server, model):
    lines = text.splitlines()
    if not lines or lines.pop(0) != "sha256 " + server:
        raise ValueError("unverified server")
    cases = []
    current = {}
    exits = 0
    for line in lines:
        fields = line.partition(" request ")[0].split()
        if not fields:
            continue
        if fields[0] == "client_exit":
            exits += 1
            current["clients_ok"] = current.get("clients_ok", True) and fields == [
                "client_exit",
                "0",
            ]
            if exits == 2:
                cases.append(current)
                current = {}
                exits = 0
            continue
        if fields[0] not in (
            "network",
            "raw_mode",
            "first_ms",
            "route_ms",
            "invalid_reply",
        ):
            continue
        key = fields[0] if fields[0] != "network" else fields[1]
        if key == "invalid_reply":
            if "invalid_reply" in current:
                raise ValueError("duplicate invalid_reply")
            current[key] = fields[1] if len(fields) == 3 else "unknown"
            continue
        if key in current:
            raise ValueError("duplicate " + key)
        if fields[0] == "network" and key not in ("route", "execution"):
            raise ValueError("unexpected network stage")
        if key in ("route", "execution"):
            if len(fields) != 9 or fields[2] != model:
                raise ValueError("unexpected model or network record")
            current[key] = dict(
                stop=fields[3],
                first=None if fields[6] == "None" else float(fields[6]),
                end=float(fields[7]),
            )
        elif key == "raw_mode":
            current[key] = fields[1]
        elif key == "first_ms":
            current.update(
                first_ms=float(fields[1]),
                selected=fields[2],
                reason=fields[3],
                answer_ok=fields[4:] == ["answer_ok", "True", "[]"],
            )
        else:
            current.update(route_ms=int(fields[1]), core_ok=fields[2:] == ["exit", "0"])
    if current:
        current["incomplete"] = True
        cases.append(current)
    if len(cases) > len(EXPECTED):
        raise ValueError("unexpected extra trials")
    return [
        dict(expected=mode, **(cases[i] if i < len(cases) else {"missing": True}))
        for i, mode in enumerate(EXPECTED)
    ]


def completed(row, stage):
    record = row.get(stage, {})
    return (
        record.get("stop") == "stop"
        and record.get("first") is not None
        and 0 <= record["first"] <= record["end"] < math.inf
    )


def observed_invalid(row):
    return completed(row, "route") and (
        row.get("invalid_reply") == "route" or row.get("raw_mode") == "invalid"
    )


def consistent_decision(row):
    if observed_invalid(row):
        return (
            row.get("raw_mode", "invalid") == "invalid"
            and row["reason"] in ("invalid_output", "timeout")
            and row["selected"] == "chat"
        )
    return (
        row["reason"] == "model" and row["selected"] == row["raw_mode"]
    ) or (row["reason"] == "timeout" and row["selected"] == "chat")


def counts(rows):
    valid = [
        r
        for r in rows
        if r.get("raw_mode") in (*EXPECTED, "design")
        and completed(r, "route")
        and r.get("invalid_reply") not in ("route", "unknown")
    ]
    return dict(
        scheduled=len(rows),
        eligible=sum("selected" in r for r in rows),
        usable=sum(
            bool(
                r.get("exit", 0) == 0
                and r.get("clients_ok")
                and r.get("core_ok")
                and r.get("answer_ok")
                and not r.get("incomplete")
                and r.get("invalid_reply") in (None, "route")
                and completed(r, "execution")
                and (r in valid or observed_invalid(r))
                and 0 <= r["first_ms"] < math.inf
                and r["route_ms"] >= 0
                and consistent_decision(r)
            )
            for r in rows
        ),
        valid=len(valid),
        correct=sum(r["raw_mode"] == r["expected"] for r in valid),
        final=sum(r.get("selected") == r["expected"] for r in rows),
        invalid=sum(observed_invalid(r) for r in rows),
        bridge_failure=sum(r.get("invalid_reply") == "failure" for r in rows),
        timeout=sum(r.get("reason") == "timeout" for r in rows),
    )


def report(rows):
    result = {}
    for mode in ("all", *EXPECTED):
        selected = [r for r in rows if mode == "all" or r["expected"] == mode]
        pairs = sorted({r["pair"] for r in selected})
        table = {
            side: counts([r for r in selected if r["side"] == side]) for side in "AB"
        }
        samples = [
            [
                counts([r for r in selected if r["pair"] == p and r["side"] == side])
                for side in "AB"
            ]
            for p in pairs
        ]
        if pairs and all(
            t["scheduled"] == len(pairs) * (len(EXPECTED) if mode == "all" else 1)
            and t["scheduled"] == t["usable"] == t["eligible"]
            for t in table.values()
        ):
            rng = random.Random(1216)
            for field in ("correct", "final", "invalid", "timeout"):
                denominator = "valid" if field == "correct" else "eligible"
                deltas = []
                for _ in range(10000):
                    draw = rng.choices(samples, k=len(samples))
                    rates = []
                    for group in zip(*draw):
                        n = sum(r[denominator] for r in group)
                        if n:
                            rates.append(sum(r[field] for r in group) / n)
                    if len(rates) == 2:
                        deltas.append(rates[1] - rates[0])
                deltas.sort()
                table[field + "_ci"] = (
                    [deltas[math.ceil(q * len(deltas)) - 1] for q in (0.025, 0.975)]
                    if len(deltas) == 10000
                    else None
                )
        result[mode] = table
    return result


def load(folder, model, pairs):
    index = [
        json.loads(line) for line in (folder / "index.jsonl").read_text().splitlines()
    ]
    if [(r["pair"], r["side"]) for r in index] != [
        (p, side) for p in range(pairs) for side in ("AB" if p % 2 == 0 else "BA")
    ]:
        raise ValueError("incomplete or reordered captures")
    for key in ("server", "cli", "bridge"):
        for group in ("A", "B") if key == "bridge" else ("AB",):
            if len({r[key] for r in index if r["side"] in group}) != 1:
                raise ValueError("changed " + key)
    rows = []
    for row in index:
        key = f"{row['pair']:02}-{row['side']}"
        for ext in ("out", "err"):
            data = (folder / (key + "." + ext)).read_bytes()
            if hashlib.sha256(data).hexdigest() != row["std" + ext]:
                raise ValueError("digest mismatch " + key)
            if ext == "out":
                rows.extend(
                    dict(pair=row["pair"], side=row["side"], exit=row["exit"], **case)
                    for case in parse(data.decode(), row["server"], model)
                )
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("model")
    parser.add_argument("--pairs", type=int, choices=range(1, 17), default=16)
    args = parser.parse_args()
    rows = load(args.folder, args.model, args.pairs)
    print(json.dumps(dict(rows=rows, summary=report(rows)), allow_nan=False))
