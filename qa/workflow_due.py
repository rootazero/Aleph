#!/usr/bin/env python3
"""Benchmark dispatch candidate selection only. Does not time a workflow or Rust."""
import json
import re
import sqlite3
from pathlib import Path
from statistics import median
from time import perf_counter_ns

STORE = Path(__file__).resolve().parents[1] / 'src/tasks/coordination/store'
BASE = """SELECT root, run_id, principal, scope, snapshot
    FROM coord_workflow_runs AS r WHERE root IS NOT NULL AND principal IS NOT NULL
    AND scope IS NOT NULL AND revision IS NOT NULL AND message_id IS NOT NULL
    AND awaiting_loop = 0 AND snapshot IS NOT NULL AND EXISTS (SELECT 1 FROM coord_tasks t
        WHERE t.scope_root = r.root AND t.scope_run = r.run_id AND t.team_id IS NULL
        AND t.status IN ('pending', 'in_progress'))"""


def statement(file, pattern):
    return re.search(pattern, (STORE / file).read_text(), re.DOTALL).group(0)


def fixture(db, runs, active, width):
    db.executescript('''
        CREATE TABLE coord_workflow_runs(run_id TEXT PRIMARY KEY, root TEXT, principal TEXT,
            scope TEXT, snapshot TEXT, revision TEXT, message_id TEXT, awaiting_loop INTEGER);
        CREATE TABLE coord_tasks(team_id TEXT, scope_root TEXT, scope_run TEXT, scope_step TEXT, status TEXT);
        CREATE INDEX idx_coord_tasks_team_status ON coord_tasks(team_id, status);
        CREATE UNIQUE INDEX coord_launch_identity ON coord_workflow_runs(root, principal, scope, message_id)
            WHERE root IS NOT NULL;
    ''')
    for name in ('idx_coord_task_step', 'idx_coord_task_session', 'idx_workflow_ready'):
        db.execute(statement('schema.rs', rf'CREATE (?:UNIQUE )?INDEX IF NOT EXISTS {name}[^;]+;'))
    db.executemany("INSERT INTO coord_workflow_runs VALUES (?,?,'owner','personal','{}','v1',?,0)",
                   ((str(i), str(i % 53), str(i)) for i in range(runs)))
    db.executemany('INSERT INTO coord_tasks VALUES (NULL,?,?,?,?)', (
        (str(i % 53), str(i), str(j), 'completed' if i >= active else ('pending', 'in_progress')[j % 2])
        for i in range(runs) for j in range(width)))
    db.executescript("""
        INSERT INTO coord_tasks VALUES (NULL,'foreign','0','x','pending'),
            (NULL,'other',NULL,NULL,'pending'),('t',NULL,NULL,NULL,'in_progress');
        INSERT INTO coord_workflow_runs VALUES ('blocked','r','owner','personal','{}','v1','blocked',1);
        INSERT INTO coord_tasks VALUES (NULL,'r','blocked','y','pending');
    """)


def measure(db, runs, active, width):
    fixture(db, runs, active, width)
    queries = {'correlated': BASE, 'product': statement('dispatch.rs', r'SELECT root, run_id, principal, scope, snapshot[^"]+')}
    expected = sorted(db.execute(BASE))
    assert len(expected) == active
    timings = {key: [] for key in queries}
    for rep in range(34):
        for key in (reversed(queries) if rep % 2 else queries):
            start = perf_counter_ns()
            result = db.execute(queries[key]).fetchall()
            duration = perf_counter_ns() - start
            assert sorted(result) == expected, (key, runs, active, width)
            if rep >= 4:
                timings[key].append(duration)
    return {'sqlite': sqlite3.sqlite_version, 'runs': runs, 'active': active, 'width': width, 'ns': timings,
                'median_p95_ns': {k: [median(v), sorted(v)[28]] for k, v in timings.items()}}


if __name__ == '__main__':
    for case in [(10000, 0, 1), (10000, 1, 1), (10000, 100, 2), (1000, 1000, 2), (1, 1, 1000)]:
        connection = sqlite3.connect(':memory:')
        try:
            print(json.dumps(measure(connection, *case)))
        finally:
            connection.close()
