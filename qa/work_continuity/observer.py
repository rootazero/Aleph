"""Append one external observation at a time, or replay a completed JSONL log."""

import argparse
import json
import os
from pathlib import Path


def parse_json(text):
    def unique_fields(pairs):
        fields = dict(pairs)
        if len(fields) != len(pairs):
            raise ValueError("duplicate JSON field")
        return fields

    return json.loads(text, object_pairs_hook=unique_fields)


def log_path(root: Path, name: str) -> Path:
    relative = Path(name)
    if relative.anchor or ".." in relative.parts:
        raise ValueError("expected a relative log path inside the report package")
    root = root.resolve(strict=True)
    path = (root / relative).resolve()
    if not path.is_relative_to(root) or path == root:
        raise ValueError("log outside the report package")
    return path


def append(root: Path, name: str, event: dict):
    path = log_path(root, name)
    if not isinstance(event, dict) or not isinstance(event.get("event"), str):
        raise ValueError("expected an event object")
    # One writer per case. Never overwrite a run or recreate a lost prefix.
    mode = "xb" if event["event"] == "start" else "r+b"
    with path.open(mode) as stream:
        stream.seek(0, os.SEEK_END)
        stream.write((json.dumps(event, allow_nan=False) + "\n").encode())
        stream.flush()
        os.fsync(stream.fileno())


def replay(root: Path, name: str, commit: str) -> dict:
    path = log_path(root, name)
    if not path.is_file():
        raise ValueError("missing observer log")
    row = None
    phase = "start"
    header = {"observer", "platform", "kind", "backend", "point", "machine", "seed"}
    sequences = {"ack": "acknowledged", "effect": "effects", "receipt": "receipts"}
    with path.open(encoding="utf-8") as stream:
        for number, line in enumerate(stream, 1):
            data = parse_json(line)
            if not isinstance(data, dict) or not line.endswith("\n"):
                raise ValueError(f"invalid event at line {number}")
            event = data.pop("event", None)
            if phase == "start" and event == "start":
                if (
                    data.pop("commit", None) != commit
                    or data.get("observer") != "external"
                    or type(data.get("seed")) is not int
                    or set(data) != header
                ):
                    raise ValueError("invalid start or wrong commit")
                row = dict(data, log=name, acknowledged=[], effects=[], receipts=[])
                phase = "running"
            elif (
                phase == "running" and isinstance(event, str) and event in sequences
            ) or (phase == "restarting" and event in ("effect", "receipt")):
                if (
                    set(data) != {"id"}
                    or not isinstance(data["id"], str)
                    or not data["id"].strip()
                ):
                    raise ValueError(f"invalid {event} ID")
                if data["id"] in row[sequences[event]]:
                    raise ValueError(f"duplicate {event}")
                if phase == "restarting" and event == "effect":
                    raise ValueError("unexpected effect after fault")
                if event == "receipt" and data["id"] not in row["effects"]:
                    raise ValueError("receipt before effect")
                row[sequences[event]].append(data["id"])
            elif phase == "running" and event == "fault":
                if data != {"kind": row["kind"], "point": row["point"]}:
                    raise ValueError("wrong fault trigger")
                phase = "restarting"
            elif phase == "restarting" and event == "restart_readback":
                if (
                    set(data) != {"visible", "refusals", "unauthorized_reads"}
                    or type(data["unauthorized_reads"]) is not int
                ):
                    raise ValueError("invalid restart readback")
                row.update(data)
                phase = "done"
            else:
                raise ValueError(f"unexpected event at line {number} during {phase}")
    if phase != "done":
        raise ValueError(f"incomplete observer log during {phase}")
    return row


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True, help="report directory")
    parser.add_argument(
        "--log", required=True, help="relative path inside the report directory"
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--event", help="append one JSON event and sync the log")
    mode.add_argument(
        "--commit", help="replay the log for this commit and print its observation"
    )
    args = parser.parse_args()
    try:
        if args.event is not None:
            append(args.root, args.log, parse_json(args.event))
        else:
            print(json.dumps(replay(args.root, args.log, args.commit)))
    except (OSError, ValueError, RuntimeError) as error:
        parser.error(str(error))
