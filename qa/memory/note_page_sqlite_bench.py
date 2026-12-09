"""Pair the old full scan and current page SQL on identical SQLite fixtures."""

import argparse
import json
import re
import sqlite3
import subprocess
from pathlib import Path
from statistics import median, quantiles
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[2]
SCHEMA = "src/memory/store/sqlite/schema/ddl.rs"
SCOPE = ("main", "scoped-main")
PAGE_SIZE = 30
SAMPLES = 9


def at_revision(revision, path):
    return subprocess.check_output(
        ["git", "show", f"{revision}:{path}"], cwd=ROOT, encoding="utf-8"
    )


def sql_literal(source, start):
    sql = re.search(r'"(' + start + r'[^"]*)"', source)[1]
    return sql.replace("\\n\\" + "\n", " ").replace("\\\n", " ")


def queries(baseline):
    schema = at_revision(baseline, SCHEMA)
    store = at_revision(baseline, "src/memory/store/sqlite/notes/store_impl.rs")
    ddl = [
        re.search(name + r': &str = r#"([\s\S]*?)"#', schema)[1]
        for name in ("NOTES_INDEX_DDL", "NOTES_LINKS_DDL")
    ]
    before = sql_literal(store.split("async fn list_notes(&self,", 1)[1], "SELECT")
    schema = (ROOT / SCHEMA).read_text(encoding="utf-8")
    index = re.search(r"CREATE INDEX IF NOT EXISTS idx_notes_agent_updated_path[^;]*;", schema)[0]
    store = (ROOT / "src/memory/store/sqlite/notes/query.rs").read_text(encoding="utf-8")
    count = sql_literal(store, r"SELECT COUNT\(\*\) FROM notes_index n WHERE n.agent_id IN").format(
        placeholders=", ".join("?" for _ in SCOPE), facet=""
    )
    scan = sql_literal(store, "SELECT n.agent_id, n.path, n.updated_at").format(facet="")
    page = sql_literal(store, "WITH page AS").format(scans=" UNION ALL ".join([scan] * len(SCOPE)))
    return ddl, index, before, count, page


def fixture(count, ddl):
    connection = sqlite3.connect(":memory:")
    for statement in ddl:
        connection.executescript(statement)
    rows = []
    for i in range(count + count // 5):
        partition = SCOPE[i % 2] if i < count else "outside-scope"
        name = f"note-{i // 2 if i < count else i:06d}"
        rows.append((f"fact/{name}", name, partition, "fact", i, i, "hash"))
    connection.executemany(
        "INSERT INTO notes_index(path,filename,agent_id,category,created_at,updated_at,content_hash) "
        "VALUES (?,?,?,?,?,?,?)",
        rows,
    )
    connection.executemany(
        "INSERT INTO notes_links(agent_id,from_note,to_note,to_raw) VALUES (?,?,?,?)",
        ((partition, path, f"link-{j}", f"link-{j}") for path, _, partition, *_ in rows for j in range(2)),
    )
    connection.commit()
    return connection


def benchmark(count, ddl, index, before_sql, count_sql, page_sql):
    baseline = fixture(count, ddl)
    current = sqlite3.connect(":memory:")
    baseline.backup(current)
    current.execute(index)
    results = []
    for offset in (0, count // 3):
        bindings = (*SCOPE, PAGE_SIZE, offset)

        def before():
            rows = [row for partition in SCOPE for row in baseline.execute(before_sql, (partition,))]
            rows.sort(key=lambda row: -row[7])
            return len(rows), rows[offset:offset + PAGE_SIZE]

        def after():
            current.execute("BEGIN")
            total = current.execute(count_sql, SCOPE).fetchone()[0]
            rows = list(current.execute(page_sql, bindings))
            current.commit()
            return total, rows

        expected = before()
        assert expected[0] == count and expected == after()
        times = {before: [], after: []}
        for sample in range(SAMPLES):
            for read in ((before, after) if sample % 2 == 0 else (after, before)):
                start = perf_counter_ns()
                result = read()
                times[read].append((perf_counter_ns() - start) / 1e6)
                assert result == expected
        before_p50 = median(times[before])
        after_p50 = median(times[after])
        results.append({
            "visible_notes": count,
            "offset": offset,
            "rows": len(expected[1]),
            "before_p50_ms": round(before_p50, 3),
            "after_p50_ms": round(after_p50, 3),
            "before_p95_ms": round(quantiles(times[before], n=20, method="inclusive")[18], 3),
            "after_p95_ms": round(quantiles(times[after], n=20, method="inclusive")[18], 3),
            "p50_ratio": round(before_p50 / after_p50, 1),
            "matching_pairs": SAMPLES,
            "page_query_plan": [row[3] for row in current.execute("EXPLAIN QUERY PLAN " + page_sql, bindings)],
        })
    baseline.close()
    current.close()
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", help="Git revision of the full-scan implementation")
    baseline = parser.parse_args().baseline
    sql = queries(baseline)
    print(json.dumps({
        "sqlite": sqlite3.sqlite_version,
        "baseline": baseline,
        "fixture": "in-memory, two visible partitions, one excluded partition, two links per note",
        "results": [row for size in (1000, 10000, 100000) for row in benchmark(size, *sql)],
    }, indent=2))


if __name__ == "__main__":
    main()
