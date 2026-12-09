#!/usr/bin/env python3
"""Measure the current trace queries and migration against the pre-refactor SQL."""
import argparse
import json
import math
import platform
import random
import re
import sqlite3
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TRACE = Path("src/resilience/database/traces.rs")
BASE = "e8e2aafcc3"
TEAM_BASE = "a4e8abd9b3"
SEED = 20261209


def measure(operation, repeats):
    samples = []
    for _ in range(repeats):
        start = time.perf_counter_ns()
        operation()
        samples.append((time.perf_counter_ns() - start) / 1e6)
    return {"p50_ms": statistics.median(samples), "p95_ms": sorted(samples)[math.ceil(repeats * 0.95) - 1]}


def member_query(source, count, window):
    block = source.split("pub async fn aggregate_usage_by_agents(", 1)[1]
    sql = re.search(r'r#"\s*(SELECT.*?ORDER BY agent_id ASC)\s*"#', block, re.S)[1]
    return sql.replace("{in_list}", ",".join("?" for _ in range(count))).replace(
        "{extra_sql}", " AND timestamp >= ?" if window else ""
    )


def schema(table):
    source = (ROOT / "src/resilience/database/state_database/schema.rs").read_text()
    return re.search(rf"CREATE TABLE IF NOT EXISTS {table}\s*\(.+?\n\s*\);", source, re.S)[0]


def connect(path):
    db = sqlite3.connect(path)
    db.execute("PRAGMA journal_mode = WAL")
    db.execute("PRAGMA synchronous = NORMAL")
    return db


def insert(db, rows):
    with db:
        db.executemany("INSERT INTO task_traces(task_id,step_index,event_kind,event_json,timestamp) VALUES(?,?,?,?,?)", rows)


def usage_rows(size):
    rand = random.Random(SEED)
    for index in range(size):
        usage = rand.random() < 0.75
        agent_index = rand.randrange(1000)
        agent_id = f"agent-{agent_index:04}"
        status, amount = (("complete", 0.0), ("partial_missing_price", 0.00043), ("unknown", None))[agent_index % 3]
        usage_data = {"agent_id": agent_id, "input_tokens": 100, "output_tokens": 29,
                      "cache_read_tokens": (None, 0, 55)[index % 3], "cache_creation_tokens": 5,
                      "thinking_tokens": 9, "facts": {"provider": "fixture", "dispatched_model": f"model-{index % 2}",
                      "cost": {"status": status, "usd": amount,
                               **({"rate_basis": ("direct", "configured", "vendor_inferred")[index % 3]}
                                  if amount is not None and index % 11 else {})}}}
        payload = usage_data if usage else {"turn": index, "name": "text", "content": "fixture " * 20}
        yield ("fixture", index, "provider_usage" if usage else "text_delta", json.dumps(payload), index)


def team_query(source):
    return re.search(r'r#"\s*(WITH visible AS \(.*?FROM facts GROUP BY agent_id, provider, dispatched_model, reported_model)\s*"#', source, re.S)[1]


def run(size, repeats, directory, base, current, migration, previous_team):
    path = directory / f"usage-{size}.sqlite"
    rows = list(usage_rows(size + repeats))
    with connect(path) as db:
        db.executescript(schema("agent_tasks") + schema("task_traces"))
        db.execute("CREATE INDEX idx_task_traces_task ON task_traces(task_id, step_index)")
        insert(db, rows[:size])
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        baseline_bytes = path.stat().st_size
        agents = [f"agent-{i:04}" for i in range(1000)]
        cases = {"two_all": (agents[:2], []), "two_recent": (agents[:2], [int(size * 0.8)]), "all_agents": (agents, [])}
        expected = {}

        def report(source):
            readings = {}
            for name, (ids, bounds) in cases.items():
                sql = member_query(source, len(ids), bool(bounds))
                args = ids + bounds
                collect = lambda conn: conn.execute(sql, args).fetchall()
                values = collect(db)
                assert values == expected.setdefault(name, values)

                def reconnect():
                    reader = connect(path)
                    try:
                        return collect(reader)
                    finally:
                        reader.close()

                readings[name] = {"rows": len(values), "warm": measure(lambda: collect(db), repeats),
                                  "reconnect": measure(reconnect, repeats),
                                  "plan": db.execute("EXPLAIN QUERY PLAN " + sql, args).fetchall()}
            return readings

        def writes(attributed=False):
            samples = []
            for index, row in enumerate(rows[size:size + repeats], start=size):
                start = time.perf_counter_ns()
                with db:
                    if attributed and row[2] == "provider_usage":
                        db.execute("""INSERT INTO task_traces(task_id, step_index, event_kind, event_json,
                                   timestamp, usage_attempt_id, usage_team_id, usage_session_key)
                                   VALUES (?, ?, ?, ?, ?, ?, ?, ?)""",
                                   (*row, f"write-{index}", "fixture-team", "session-0"))
                    else:
                        db.execute("""INSERT INTO task_traces(task_id, step_index, event_kind, event_json,
                                   timestamp) VALUES (?, ?, ?, ?, ?)""", row)
                samples.append((time.perf_counter_ns() - start) / 1e6)
            with db:
                db.execute("DELETE FROM task_traces WHERE task_id = 'fixture' AND step_index >= ?", (size,))
            return {"p50_ms": statistics.median(samples),
                    "p95_ms": sorted(samples)[math.ceil(len(samples) * 0.95) - 1]}

        baseline = report(base)
        baseline_writes = writes()
        start = time.perf_counter_ns()
        for column in re.findall(r'"(usage_[a-z_]+)",', migration):
            db.execute(f"ALTER TABLE task_traces ADD COLUMN {column} TEXT")
        db.executescript(re.search(r'"(CREATE UNIQUE INDEX IF NOT EXISTS idx_trace_usage_attempt.*?)"', migration, re.S)[1])
        migration_ms = (time.perf_counter_ns() - start) / 1e6
        db.execute("VACUUM")
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        candidate_bytes = path.stat().st_size
        candidate = report(current)
        candidate_writes = writes()
        attributed_writes = writes(attributed=True)
        scopes = json.dumps([["session-0", None], ["session-1", None]])
        db.execute("""UPDATE task_traces SET usage_attempt_id = 'attempt-' || id,
                      usage_team_id = 'fixture-team', usage_session_key = 'session-' || (step_index % 2)
                      WHERE event_kind = 'provider_usage' AND step_index % 10 = 0""")
        db.commit()
        sql = team_query(current)
        old_sql = team_query(previous_team)
        arguments = ("fixture-team", 0, size, scopes)
        aggregates = db.execute(sql, arguments).fetchall()
        previous = db.execute(old_sql, arguments).fetchall()
        assert sorted(row[:15] for row in aggregates) == sorted(previous)
        assert all(sum(row[15:18]) <= row[13] + row[14] for row in aggregates)
        assert sum(sum(row[15:18]) for row in aggregates) > 0
        assert sum(row[4] for row in aggregates) == db.execute(
            "SELECT count(*) FROM task_traces WHERE usage_team_id = ?", ("fixture-team",)
        ).fetchone()[0]
        assert any(row[12] == 0.0 for row in aggregates)
        assert any(row[12] is None for row in aggregates)
        assert sum(row[14] for row in aggregates) > 0
        samples = {"baseline": [], "candidate": []}
        queries = [("baseline", old_sql), ("candidate", sql)]
        for iteration in range(repeats):
            for key, statement in queries[::1 if iteration % 2 == 0 else -1]:
                samples[key].append(measure(lambda: db.execute(statement, arguments).fetchall(), 1)["p50_ms"])
        timings = {key: {"p50_ms": statistics.median(values),
                         "p95_ms": sorted(values)[math.ceil(repeats * 0.95) - 1]}
                   for key, values in samples.items()}
        team = {"warm": timings["candidate"], "baseline_warm": timings["baseline"], "baseline_ref": TEAM_BASE,
                "plan": db.execute("EXPLAIN QUERY PLAN " + sql, arguments).fetchall(),
                "attempts": sum(row[4] for row in aggregates)}
    return {"rows": size, "usage_rows": sum(row[2] == "provider_usage" for row in rows[:size]),
            "baseline": baseline, "candidate": candidate, "baseline_write": baseline_writes,
            "candidate_write": candidate_writes, "attributed_write": attributed_writes,
            "baseline_bytes": baseline_bytes,
            "candidate_bytes": candidate_bytes, "migration_ms": migration_ms, "team": team}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repeats", type=int, default=15)
    parser.add_argument("--sizes", type=int, nargs="+", default=[20_000, 200_000])
    args = parser.parse_args()
    baseline = subprocess.check_output(["git", "show", f"{BASE}:{TRACE}"], cwd=ROOT, text=True)
    current = (ROOT / TRACE).read_text()
    migration = (ROOT / "src/resilience/database/migration.rs").read_text().split("pub fn migrate_task_trace_usage", 1)[1].split("fn task_traces_table_exists", 1)[0]
    previous_team = subprocess.check_output(["git", "show", f"{TEAM_BASE}:{TRACE}"], cwd=ROOT, text=True)
    with tempfile.TemporaryDirectory(prefix="aleph-usage-bench-") as root:
        datasets = [run(size, args.repeats, Path(root), baseline, current, migration, previous_team) for size in args.sizes]
    print(json.dumps({"seed": SEED, "base": BASE, "platform": platform.platform(),
                      "sqlite": sqlite3.sqlite_version, "repeats": args.repeats, "datasets": datasets}, indent=2))


if __name__ == "__main__":
    main()
