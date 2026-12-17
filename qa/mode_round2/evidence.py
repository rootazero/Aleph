"""Check a declared evidence bundle with `python qa/mode_round2/evidence.py RUN_DIR`.

RUN_DIR/evidence.json contains sha256 (relative path -> hex), server (path),
model (Pi model ID without provider), live and plugin captures, and suites
(target -> {list: capture, ignored: capture, shards: [capture, ...]}).
Each capture is [relative path, exit code]. Use separate plain libtest stdout
for --list, --ignored --list and default pretty runs of each test binary.
Use live.py stdout for one successful three-case bridge run. Plugin JSON names
old/new generations and lists actual dispatch generations under old_name,
captured_lease, in_flight, pending_approval and fresh. See the unit test for
an example. Only nonempty inventories of one binary per target are supported.

Coverage is relative to supplied inventories. The collector must establish
which commands ran, binary identity, plugin observations and manifest trust.
This checks no native timing, Core clock alignment, performance or quality
claims. Historical aggregates cannot replace per-name results or live logs.
"""

import argparse
import hashlib
import json
import re
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate JSON key")
    return result


def windows_failures(history):
    """Extract only the three archived Windows shards, excluding retries."""
    windows = history["windows"]
    names = set()
    for i, counts in enumerate([(10366, 27, 17, 101), (5930, 0, 11, 0), (5261, 4, 13, 101)]):
        key = f"runpart{i}"
        row = windows[key]
        require(tuple(row[k] for k in ("passed", "failed", "ignored", "exit")) == counts, key)
        failures = row["failures"]
        require(isinstance(failures, list) and len(failures) == row["failed"], key)
        for name in failures:
            require(isinstance(name, str) and name.strip() and name not in names, key)
            names.add(name)
    return names


def inventory(text):
    lines = [line for line in text.splitlines() if line]
    require(lines, "empty libtest list")
    count = re.fullmatch(r"(\d+) tests?, 0 benchmarks?", lines.pop())
    require(count and int(count[1]) == len(lines), "incomplete libtest list")
    names = set()
    for line in lines:
        name, suffix = line.rsplit(": ", 1)
        require(
            name.strip() and suffix == "test" and name not in names, f"invalid list entry {name}"
        )
        names.add(name)
    return names


def results(text, total):
    lines = [line for line in text.splitlines() if line]
    require(len(lines) >= 2, "empty or truncated shard")
    start = re.fullmatch(r"running (\d+) tests?", lines[0])
    end = re.fullmatch(
        r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; "
        r"0 measured; (\d+) filtered out; finished in \d+(?:\.\d+)?s",
        lines[-1],
    )
    require(start and end and int(start[1]) == len(lines) - 2, "invalid shard summary")
    require(int(start[1]) + int(end[3]) == total, "shard inventory mismatch")
    ignored = 0
    for line in lines[1:-1]:
        entry = re.fullmatch(r"test (.+) \.\.\. (ok|ignored(?:, .*)?)", line)
        require(entry, "unexpected libtest output or failure")
        skip = entry[2] != "ok"
        ignored += skip
        yield entry[1], skip
    require((int(end[1]), int(end[2])) == (len(lines) - 2 - ignored, ignored), "wrong totals")


def verify_suite(suite, read):
    require(set(suite) == {"list", "ignored", "shards"}, "unexpected suite fields")
    remaining = inventory(read(suite["list"]))
    ignored = inventory(read(suite["ignored"]))
    require(remaining and ignored <= remaining, "missing tests or unknown ignored names")
    total = len(remaining)
    for shard in suite["shards"]:
        for name, skip in results(read(shard), total):
            require(name in remaining, f"duplicate or unknown test {name}")
            require(skip == (name in ignored), f"wrong ignore status for {name}")
            remaining.remove(name)
    if remaining:
        raise ValueError(f"missing {len(remaining)} tests including {min(remaining)}")
    return {"passed": total - len(ignored), "ignored": len(ignored)}


def verify_plugin(record):
    old, new = record["old"], record["new"]
    require(
        all(isinstance(g, str) and g.strip() == g and g for g in (old, new)) and old != new,
        "expected distinct plugin generations",
    )
    expected = {
        "old": old,
        "new": new,
        "old_name": [],
        "captured_lease": [],
        "in_flight": [old],
        "pending_approval": [],
        "fresh": [new],
    }
    require(record == expected, "unexpected plugin dispatch or generation")


def verify_trial(lines, model):
    requests = {}
    global_events = {}
    last = -1
    milestones = []
    for line in lines:
        match = re.fullmatch(r"(.+) request (None|[1-9]\d*) ns (\d+)", line)
        require(match, "invalid bridge event or client exit")
        event, request, timestamp = match.groups()
        require(int(timestamp) >= last, "bridge clock reversed")
        last = int(timestamp)
        if request == "None":
            key, value = event.split(" ", 1)
            require(key not in global_events, f"duplicate {key}")
            if key == "client_content":
                milestones.append(key)
            global_events[key] = value
        else:
            if event in ("label_checked", "dispatch execution", "first_text execution"):
                milestones.append(event)
            requests.setdefault(int(request), []).append(event)
    require(
        global_events.keys() == {"run_id", "client_content", "first_ms", "route_ms"},
        "incomplete trial events",
    )
    require(
        milestones
        == ["label_checked", "dispatch execution", "first_text execution", "client_content"],
        "invalid route and execution order",
    )
    require(list(global_events)[2:] == ["first_ms", "route_ms"], "invalid client event order")
    run = global_events["run_id"]
    require(run == global_events["client_content"] and re.fullmatch(r"\S+", run), "wrong run ID")
    require(
        re.fullmatch(r"\d+ exit 0", global_events["route_ms"]), "missing Core timer or bad exit"
    )
    require(set(requests) == set(range(1, len(requests) + 1)), "missing request")
    calls = {}
    for events in requests.values():
        if events == ["received", "flushed"]:
            continue
        require(len(events) in (5, 7), "incomplete HTTP request")
        kind = events[1].removeprefix("dispatch ")
        require(kind in ("route", "execution") and kind not in calls, "unexpected dispatch")
        require(
            events[:3] == ["received", f"dispatch {kind}", f"first_text {kind}"]
            and events[-1] == "flushed",
            "invalid HTTP sequence",
        )
        network = re.fullmatch(
            rf"network {kind} {re.escape(model)} stop (?:\d+|None) (?:\d+|None) "
            r"(\d+(?:\.\d+)?) (\d+(?:\.\d+)?) ([1-9]\d*)",
            events[3],
        )
        require(network and float(network[1]) <= float(network[2]), "invalid Pi completion")
        if kind == "route":
            require(len(events) == 7 and events[4] == "label_checked", "unchecked route")
            mode = events[5].removeprefix("raw_mode ")
            require(
                events[5] == f"raw_mode {mode}"
                and mode in ("chat", "work", "code", "design")
                and int(network[3]) == len(mode),
                "inconsistent route label",
            )
            calls[kind] = mode
        else:
            require(len(events) == 5, "unexpected execution events")
            calls[kind] = None
    require(calls.keys() == {"execution", "route"}, "missing calls")
    mode = calls["route"]
    require(
        re.fullmatch(rf"\d+(?:\.\d+)? {mode} model answer_ok True \[\]", global_events["first_ms"]),
        "unexpected fallback, mode or answer",
    )
    return run


def verify_live(text, server_digest, model):
    header, *lines = text.splitlines()
    require(header == f"sha256 {server_digest}", "live server digest mismatch")
    require(isinstance(model, str) and re.fullmatch(r"\S+", model), "invalid model")
    # Pre-trace captures emitted bare exit rows. New rows are process-scoped.
    lines = ["client_exit 0" if re.fullmatch(r"client_exit 0 request None ns [0-9]+", line)
             else line for line in lines]
    runs = set()
    trial = []
    for line in lines:
        if line == "client_exit 0" and trial and trial[-1] == line:
            runs.add(verify_trial(trial[:-1], model))
            trial.clear()
        else:
            trial.append(line)
    require(
        not trial and len(runs) == 3 and lines.count("client_exit 0") == 6, "incomplete live run"
    )


def verify(root):
    root = Path(root).resolve()
    data = json.loads((root / "evidence.json").read_bytes(), object_pairs_hook=unique)
    require(
        set(data) == {"sha256", "suites", "server", "model", "live", "plugin"},
        "invalid manifest fields",
    )
    digests = data["sha256"]
    paths = {}
    for name, digest in digests.items():
        path = (root / name).resolve(strict=True)
        require(
            not Path(name).anchor and path.is_relative_to(root) and path.is_file(), "unsafe path"
        )
        with path.open("rb") as stream:
            require(
                hashlib.file_digest(stream, "sha256").hexdigest() == digest, f"wrong digest {name}"
            )
        paths[name] = path

    used = set()

    def read(capture):
        name, status = capture
        require(type(status) is int and status == 0, f"failed command for {name}")
        require(name in paths, f"unpinned log {name}")
        require(paths[name] not in used, f"reused capture {name}")
        used.add(paths[name])
        return paths[name].read_text(encoding="utf-8-sig")

    require(data["suites"], "no test inventories")
    summary = {target: verify_suite(suite, read) for target, suite in data["suites"].items()}
    verify_plugin(json.loads(read(data["plugin"]), object_pairs_hook=unique))
    verify_live(read(data["live"]), digests[data["server"]], data["model"])
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", type=Path)
    try:
        print(json.dumps(verify(parser.parse_args().run_dir), sort_keys=True))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        parser.exit(1, f"invalid evidence: {error}\n")
