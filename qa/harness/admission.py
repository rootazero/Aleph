"""Time the production admission query on completed histories and check the delivery boundary."""
import argparse
import json
import re
from pathlib import Path
import sqlite3
import tempfile
from time import perf_counter_ns

from benchmark import summarize

# The two indexes the admission query names with INDEXED BY; they are the
# write cost the query speed-up has to pay for.
ADMISSION_INDEXES = ("idx_session_attempt_settlement", "idx_session_result_delivery")


def query(source):
    segment = source.split("fn unresolved_operation(", 1)[1]
    return segment.split('prepare_cached(', 1)[1].split('"', 2)[1]


def table_ddl(source):
    """The session_events table definition taken from the Core store."""
    start = source.index("CREATE TABLE IF NOT EXISTS session_events (")
    end = source.index("CREATE INDEX IF NOT EXISTS idx_session_events_session_turn")
    return source[start:end]


def index_ddl(source, name):
    """One index definition taken from the Core store."""
    start = source.index(f"CREATE INDEX IF NOT EXISTS {name}")
    end = source.index(";", start)
    return source[start:end]


def event_rows(count, group=1):
    """The admitted, settled and delivered events of `count` tool calls."""
    rows = []
    for index in range(count):
        key = {"call_id": str(index)}
        attempt = {"attempt_id": str(index), "target": {"name": "fixture"},
                   "input": {"public_json": {"n": index}}}
        events = [
            ("tool_execution_admitted", dict(attempt=attempt, key=key)),
            ("tool_execution_settled", dict(attempt_id=str(index), key=key, settlement="succeeded")),
            ("tool_result", key),
        ]
        for state, (tag, fields) in enumerate(events):
            rows.append(("session", index * 3 + state, str(index // group), tag, json.dumps(fields)))
    return rows


def index_bytes(db, names):
    """The disk bytes held by `names`, or None when the build has no dbstat."""
    try:
        pages = db.execute("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name").fetchall()
    except sqlite3.OperationalError:
        return None
    return sum(size for name, size in pages if name in names)


def storage_cost(count, indexed):
    """Measure the write cost of the admission indexes over identical rows.

    The same events are written to an on-disk database with and without the
    two admission indexes, so the extra index creation, insert and disk cost
    is attributed separately from the query cost measured by `measure`.
    """
    source = (Path(__file__).resolve().parents[2] / "src/session/store.rs").read_text()
    rows = event_rows(count)
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "admission.sqlite"
        db = sqlite3.connect(path)
        start = perf_counter_ns()
        db.executescript(table_ddl(source))
        create_ms = (perf_counter_ns() - start) / 1e6
        table_bytes = path.stat().st_size
        index_ms = 0.0
        if indexed:
            start = perf_counter_ns()
            for name in ADMISSION_INDEXES:
                db.execute(index_ddl(source, name))
            index_ms = (perf_counter_ns() - start) / 1e6
        indexed_bytes = path.stat().st_size
        start = perf_counter_ns()
        db.executemany("INSERT INTO session_events VALUES(?,?,?,?,?,1,NULL)", rows)
        insert_ms = (perf_counter_ns() - start) / 1e6
        start = perf_counter_ns()
        db.commit()
        commit_ms = (perf_counter_ns() - start) / 1e6
        stored = db.execute("SELECT COUNT(*) FROM session_events").fetchone()[0]
        measured = index_bytes(db, ADMISSION_INDEXES) if indexed else 0
        if measured is None:
            measured = indexed_bytes - table_bytes
        db.close()
        file_bytes = path.stat().st_size
        return dict(count=count, indexed=indexed, rows=stored, index_bytes=measured,
                    create_ms=create_ms, index_ms=index_ms, insert_ms=insert_ms, commit_ms=commit_ms,
                    disk_bytes=file_bytes - table_bytes, file_bytes=file_bytes)


def measure(count, group, source, indexed=True):
    with sqlite3.connect(":memory:") as db:
        db.executescript(source[source.index("CREATE TABLE IF NOT EXISTS session_events ("):
                                source.index("CREATE INDEX IF NOT EXISTS idx_session_events_subagent_child")])
        sql = query(source)
        if not indexed:
            indexes = set(re.findall(r" INDEXED BY (idx_session_\w+)", sql))
            assert indexes == {"idx_session_attempt_settlement", "idx_session_result_delivery"}
            for index in indexes:
                db.execute(f"DROP INDEX {index}")
                sql = sql.replace(f" INDEXED BY {index}", "")

        def append(index, state):
            key = {"call_id": str(index)}
            attempt = {"attempt_id": str(index), "target": {"name": "fixture"},
                       "input": {"public_json": {"n": index}}}
            tag, fields = [
                ("tool_execution_admitted", dict(attempt=attempt, key=key)),
                ("tool_execution_settled", dict(attempt_id=str(index), key=key, settlement="succeeded")),
                ("tool_result", key),
            ][state]
            db.execute("INSERT INTO session_events VALUES(?,?,?,?,?,1,NULL)",
                       ("session", index * 3 + state, str(index // group), tag, json.dumps(fields)))

        def pending():
            return db.execute(sql, ("session", "fixture")).fetchall()

        for index in range(count):
            for state in range(3):
                append(index, state)
        append(count, 0)
        assert len(pending()) == 1
        append(count, 1)
        assert len(pending()) == 1
        append(count, 2)
        assert not pending()
        db.execute("SAVEPOINT receipt")
        # A result predating settlement is not an acknowledgement of that settlement.
        db.execute("UPDATE session_events SET seq=? WHERE seq=?", (count * 3 + 3, count * 3 + 1))
        assert len(pending()) == 1
        db.execute("ROLLBACK TO receipt")
        for column, value in (("event_type", "tool_error"), ("turn_id", "other"),
                              ("payload_json", json.dumps({"call_id": "other"}))):
            db.execute(f"UPDATE session_events SET {column}=? WHERE seq=?", (value, count * 3 + 2))
            assert len(pending()) == 1, column
            db.execute("ROLLBACK TO receipt")
        db.execute("RELEASE receipt")
        samples = []
        for _ in range(100):
            start = perf_counter_ns()
            assert not pending()
            samples.append(perf_counter_ns() - start)
        return summarize(samples)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("checks require assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--without-indexes", action="store_true", help="remove both new indexes in memory")
    indexed = not parser.parse_args().without_indexes
    source = (Path(__file__).resolve().parents[2] / "src/session/store.rs").read_text()
    for count, group in ((1, 1), (128, 1), (1024, 1), (1024, 32)):
        print(json.dumps(dict(phase="query", calls=count, indexed=indexed, calls_per_turn=group, sqlite=sqlite3.sqlite_version,
                              **measure(count, group, source, indexed))), flush=True)
    for count in (1, 128, 1024):
        print(json.dumps(dict(phase="storage", sqlite=sqlite3.sqlite_version,
                              **storage_cost(count, indexed))), flush=True)
