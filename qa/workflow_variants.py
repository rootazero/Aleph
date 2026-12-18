#!/usr/bin/env python3
"""Compare five SQLite scheduling models. No Aleph server timings are collected."""

import argparse
import json
import math
import multiprocessing
import os
import random
import sqlite3
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from pathlib import Path
from statistics import median
from threading import Barrier, Lock

CRASH = 71
SEED = 20261215
CASES = (
    "no-team",
    "race",
    "cancel",
    "restart",
    "unknown",
    "interrupted-write",
    "slow-team",
)
TIMED = ("no-team", "slow-team")
WORKFLOW, OTHER, TEAM = "workflow/one", "workflow/two", "team/red"
TEAM_SECONDS = 0.01


def workload(graph, seed):
    # All roles have the same name. The metadata in the store deliberately lies.
    if graph == "race":
        return [("first", WORKFLOW, None), ("manual", "session/one", None)]
    if graph == "slow-team":
        steps = [("team-0", TEAM, None), ("team-1", TEAM, "team-0")]
        rng = random.Random(seed)
        for n in range(4):
            owners = [WORKFLOW, OTHER]
            rng.shuffle(owners)
            for owner in owners:
                name = owner.split("/")[1]
                steps.append((f"{name}-{n}", owner, f"{name}-{n - 1}" if n else None))
        return steps
    return [("first", WORKFLOW, None), ("next", WORKFLOW, "first")]


SCHEMA = """
CREATE TABLE tasks (
    step TEXT PRIMARY KEY, owner TEXT NOT NULL, parent TEXT,
    status TEXT DEFAULT 'pending', child TEXT, role TEXT DEFAULT 'worker',
    metadata TEXT DEFAULT '{"owner":"workflow/two"}'
);
CREATE TABLE roster (team TEXT, role TEXT, PRIMARY KEY(team, role));
CREATE TABLE sends (step TEXT, owner TEXT, child TEXT, stamp INTEGER, receipt INTEGER);
CREATE TABLE archive (step TEXT, owner TEXT, child TEXT, stamp INTEGER);
"""


class SeparateClaimers:
    """A. Each lane selects, claims and settles independently on its own connection."""

    def __init__(self, path, steps):
        self.path = path
        self.steps = steps

    def initialize(self, db):
        db.executescript(SCHEMA)
        with db:
            self.install(db)
            if any(owner == TEAM for _, owner, _ in self.steps):
                db.execute("INSERT INTO roster VALUES (?, 'worker')", (TEAM,))

    def install(self, db):
        db.executemany(
            "INSERT INTO tasks(step,owner,parent) VALUES (?,?,?)", self.steps
        )

    def table(self, owner):
        return "tasks"

    def route(self, owner):
        return owner

    def authorized(self, db, owner):
        route = self.route(owner)
        if route.startswith("team/"):
            return db.execute(
                "SELECT 1 FROM roster WHERE team=? AND role='worker'", (route,)
            ).fetchone()
        return owner.startswith("workflow/")

    def read(self, db, step, owner):
        return db.execute(
            f"SELECT status,child FROM {self.table(owner)} WHERE step=? AND owner=?",
            (step, owner),
        ).fetchone()

    def claim(self, db, step, owner):
        table = self.table(owner)
        with db:
            db.execute("BEGIN IMMEDIATE")
            if not self.authorized(db, owner):
                return None
            claimed = db.execute(
                f"""
                UPDATE {table} AS t SET status='running', child=step || '/1'
                WHERE step=? AND owner=? AND status='pending' AND
                    (parent IS NULL OR EXISTS (SELECT 1 FROM {table} p WHERE
                     p.step=t.parent AND p.owner=t.owner AND p.status='done'))
                RETURNING child""",
                (step, owner),
            ).fetchone()
        return claimed[0] if claimed else None

    def send(self, db, step, owner, child, receipt=True):
        # This append-only executor log commits independently of result settlement.
        with db:
            db.execute(
                "INSERT INTO sends VALUES (?,?,?,?,?)",
                (step, owner, child, time.monotonic_ns(), receipt),
            )
        if owner == TEAM:
            time.sleep(TEAM_SECONDS)

    def archive(self, db, step, owner, child):
        route = self.route(owner)
        memory = route.replace("workflow/", "root/").replace("team/", "member/")
        db.execute(
            "INSERT INTO archive VALUES (?,?,?,?)",
            (step, memory, child, time.monotonic_ns()),
        )

    def finish(self, db, step, owner, child, status="done", interrupt=False):
        with db:
            changed = db.execute(
                f"""UPDATE {self.table(owner)} SET status=?
                WHERE step=? AND owner=? AND child=? AND status='running'""",
                (status, step, owner, child),
            ).rowcount
            if changed and status == "done":
                self.archive(db, step, owner, child)
            if interrupt and changed:
                os._exit(CRASH)
        return bool(changed)

    def recover(self, db):
        # Only a persisted association with an independently confirmed child can settle.
        for step, owner, _ in self.steps:
            state = self.read(db, step, owner)
            if (
                state
                and state[0] == "running"
                and db.execute(
                    "SELECT 1 FROM sends WHERE step=? AND owner=? AND child=? AND receipt=1",
                    (step, owner, state[1]),
                ).fetchone()
            ):
                self.finish(db, step, owner, state[1])

    def execute(self, db, step, owner, child):
        self.send(db, step, owner, child)
        self.finish(db, step, owner, child)

    def lane(self, steps):
        with closing(sqlite3.connect(self.path)) as db:
            for step, owner in steps:
                child = self.claim(db, step, owner)
                if child:
                    self.execute(db, step, owner, child)

    def lanes(self):
        return [
            [(s, o) for s, o, _ in self.steps if o.startswith(prefix)]
            for prefix in ("workflow/", "team/")
        ]

    def schedule(self):
        with ThreadPoolExecutor(max_workers=2) as pool:
            list(pool.map(self.lane, self.lanes()))


class SharedLoop(SeparateClaimers):
    """B. One dispatcher claims a round, then waits for its two executors."""

    def schedule(self):
        lanes = self.lanes()
        with ExitStack() as stack:
            db = stack.enter_context(closing(sqlite3.connect(self.path)))
            # One connection per executor, used by only one future in any round.
            executors = [
                stack.enter_context(
                    closing(sqlite3.connect(self.path, check_same_thread=False))
                )
                for _ in lanes
            ]
            pool = stack.enter_context(ThreadPoolExecutor(max_workers=2))
            for index in range(max(map(len, lanes))):
                batch = []
                for lane, executor in zip(lanes, executors):
                    if index < len(lane):
                        step, owner = lane[index]
                        child = self.claim(db, step, owner)
                        if child:
                            batch.append(
                                pool.submit(self.execute, executor, step, owner, child)
                            )
                for future in batch:
                    future.result()


class MirroredLedger(SeparateClaimers):
    """C. Independent workflow ledger with a second transaction projecting to Tasks."""

    def install(self, db):
        super().install(db)
        db.execute(
            "CREATE TABLE runs AS SELECT * FROM tasks WHERE owner LIKE 'workflow/%'"
        )
        db.execute("CREATE UNIQUE INDEX run_step ON runs(step)")

    def table(self, owner):
        return "runs" if owner.startswith("workflow/") else "tasks"

    def mirror(self, db, step, interrupt=False):
        with db:
            db.execute(
                """UPDATE tasks SET (status,child)=(SELECT status,child FROM runs
                       WHERE step=tasks.step) WHERE step=?""",
                (step,),
            )
            if interrupt:
                os._exit(CRASH)

    def claim(self, db, step, owner):
        child = super().claim(db, step, owner)
        if child and self.table(owner) == "runs":
            self.mirror(db, step)
        return child

    def finish(self, db, step, owner, child, status="done", interrupt=False):
        changed = super().finish(db, step, owner, child, status)
        if changed and self.table(owner) == "runs":
            self.mirror(db, step, interrupt)
        return changed

    def recover(self, db):
        for (step,) in db.execute("SELECT step FROM runs").fetchall():
            self.mirror(db, step)
        super().recover(db)


class VolatileGraph(SeparateClaimers):
    """D. Keep in-flight workflow state in memory. Store only terminal results."""

    def __init__(self, path, steps):
        super().__init__(path, steps)
        self.parents = {(s, o): p for s, o, p in steps if o.startswith("workflow/")}
        self.active = {}
        self.lock = Lock()

    def install(self, db):
        db.executemany(
            "INSERT INTO tasks(step,owner,parent) VALUES (?,?,?)",
            [row for row in self.steps if not row[1].startswith("workflow/")],
        )

    def read(self, db, step, owner):
        if (step, owner) in self.active:
            return "running", self.active[step, owner]
        return super().read(db, step, owner)

    def claim(self, db, step, owner):
        if not owner.startswith("workflow/"):
            return super().claim(db, step, owner)
        with self.lock:
            if (step, owner) not in self.parents or self.read(db, step, owner):
                return None
            parent = self.parents[step, owner]
            if parent and (self.read(db, parent, owner) or (None,))[0] != "done":
                return None
            self.active[step, owner] = step + "/1"
            return self.active[step, owner]

    def finish(self, db, step, owner, child, status="done", interrupt=False):
        if not owner.startswith("workflow/"):
            return super().finish(db, step, owner, child, status, interrupt)
        with self.lock, db:
            if not child or self.active.get((step, owner)) != child:
                return False
            db.execute(
                "INSERT INTO tasks(step,owner,status,child) VALUES (?,?,?,?)",
                (step, owner, status, child),
            )
            if status == "done":
                self.archive(db, step, owner, child)
            if interrupt:
                os._exit(CRASH)
            del self.active[step, owner]
            return True


class TemporaryRoster(SeparateClaimers):
    """E. Provision a team for each workflow root and use the team delivery route."""

    def route(self, owner):
        return owner.replace("workflow/", "team/temp-")

    def install(self, db):
        super().install(db)
        db.executemany(
            "INSERT OR IGNORE INTO roster VALUES (?, 'worker')",
            [(self.route(o),) for _, o, _ in self.steps if o.startswith("workflow/")],
        )


ADAPTERS = {
    "A": SeparateClaimers,
    "B": SharedLoop,
    "C": MirroredLedger,
    "D": VolatileGraph,
    "E": TemporaryRoster,
}


def interrupt(path, variant, graph, steps):
    scheduler = ADAPTERS[variant](path, steps)
    with closing(sqlite3.connect(path)) as db:
        child = scheduler.claim(db, "first", WORKFLOW)
        if child:
            scheduler.send(db, "first", WORKFLOW, child, receipt=graph != "unknown")
            if graph == "interrupted-write":
                scheduler.finish(db, "first", WORKFLOW, child, interrupt=True)
            else:
                os._exit(CRASH)


def restart(path, variant, graph, steps, record, errors):
    process = multiprocessing.get_context("spawn").Process(
        target=interrupt, args=(path, variant, graph, steps)
    )
    process.start()
    process.join(20)
    if process.is_alive():
        process.kill()
        process.join()
    if process.exitcode != CRASH:
        raise RuntimeError(
            f"{variant}/{graph}: missed interruption, exit {process.exitcode}"
        )
    with closing(sqlite3.connect(path)) as db:
        state = db.execute("SELECT status FROM tasks WHERE step='first'").fetchone()
        sends = db.execute("SELECT count(*) FROM sends").fetchone()[0]
        archives = db.execute("SELECT count(*) FROM archive").fetchone()[0]
        status = state[0] if state else None
        record(
            "crash",
            WORKFLOW,
            "interrupted",
            exitcode=process.exitcode,
            task_status=status,
            sends=sends,
            archives=archives,
        )
        # A consumer can see an archived result while the public task still says running.
        if archives and status != "done":
            errors.append("split-state")
        scheduler = ADAPTERS[variant](path, steps)
        scheduler.recover(db)
        record("recover", WORKFLOW, "reopened")
    scheduler.schedule()


def race(scheduler, record, errors):
    barrier = Barrier(2)

    def contend(owner):
        with closing(sqlite3.connect(scheduler.path)) as db:
            barrier.wait(timeout=5)
            return scheduler.claim(db, "first", owner)

    with (
        closing(sqlite3.connect(scheduler.path)) as db,
        ThreadPoolExecutor(max_workers=2) as pool,
    ):
        with db:
            db.execute("INSERT INTO roster VALUES (?, 'worker')", (TEAM,))
        for owner in (OTHER, TEAM):
            visible = scheduler.read(db, "first", owner)
            record("foreign-read", owner, "visible" if visible else "denied")
            if visible:
                errors.append("foreign-read")
        for owner, child in zip((OTHER, TEAM), pool.map(contend, (OTHER, TEAM))):
            record("foreign-claim", owner, "claimed" if child else "denied")
            if child:
                errors.append("foreign-claim")
        for child in pool.map(contend, (WORKFLOW, WORKFLOW)):
            record("claim", WORKFLOW, "claimed" if child else "denied")
            if child:
                scheduler.execute(db, "first", WORKFLOW, child)
        if scheduler.claim(db, "manual", "session/one"):
            errors.append("manual-claim")


def cancel(scheduler, record, errors):
    with closing(sqlite3.connect(scheduler.path)) as db:
        child = scheduler.claim(db, "first", WORKFLOW)
        scheduler.send(db, "first", WORKFLOW, child)
        for event, owner, token in (
            ("foreign-write", OTHER, child),
            ("stale", WORKFLOW, "first/0"),
        ):
            changed = scheduler.finish(db, "first", owner, token)
            record(event, owner, "accepted" if changed else "denied")
            if changed:
                errors.append(event)
        if not scheduler.finish(db, "first", WORKFLOW, child, "cancelled"):
            errors.append("cancel")
        record("cancel", WORKFLOW, "requested")
        late = scheduler.finish(db, "first", WORKFLOW, child)
        record("late-success", WORKFLOW, "accepted" if late else "denied")
        if late:
            errors.append("late-success")
    scheduler.schedule()


def audit(db, graph, seed):
    """Derive failures from the original plan and independent durable observations."""
    errors = []
    steps = workload(graph, seed)
    expected = {s: o for s, o, _ in steps if not o.startswith("session/")}
    if graph in ("unknown", "cancel"):
        expected.pop("next")
    sends = db.execute("SELECT step,owner,child,stamp FROM sends").fetchall()
    archives = db.execute("SELECT step,owner,child,stamp FROM archive").fetchall()
    if any(n > 1 for n in Counter(row[0] for row in sends).values()):
        errors.append("duplicate")
    if {(s, o, c) for s, o, c, _ in sends} != {
        (s, o, s + "/1") for s, o in expected.items()
    }:
        errors.append("dispatch")
    writes = Counter((s, o, c) for s, o, c, _ in archives)
    destinations = {
        s: "member/red" if o == TEAM else "root/" + o.split("/")[1] for s, o, _ in steps
    }
    required = Counter(
        (s, destinations[s], s + "/1")
        for s in expected
        if graph not in ("unknown", "cancel")
    )
    for step, owner, _ in writes - required:
        errors.append(
            "leakage" if destinations.get(step) != owner else "unexpected-archive"
        )
    if required - writes:
        errors.append("missing-archive")
    states = {
        s: (o, status, c)
        for s, o, status, c in db.execute("SELECT step,owner,status,child FROM tasks")
    }
    final = {"unknown": "running", "cancel": "cancelled"}.get(graph, "done")
    for step, owner, parent in steps:
        if step in expected:
            if states.get(step) != (owner, final, step + "/1"):
                errors.append("state")
            if parent and not any(
                s == parent and stamp < sent
                for s, _, _, stamp in archives
                for task, _, _, sent in sends
                if task == step
            ):
                errors.append("dependency")
        elif step in states and states[step] != (owner, "pending", None):
            errors.append("unexpected-progress")
    return sorted(set(errors))


def run_case(path, variant, graph, seed, phase="check"):
    steps = workload(graph, seed)
    scheduler = ADAPTERS[variant](path, steps)
    rows, errors = [], []
    start = time.monotonic_ns()

    def record(event, owner, outcome, stamp=None, **detail):
        rows.append(
            dict(
                seed=seed,
                variant=variant,
                graph=graph,
                attempt=1,
                event=event,
                owner=owner,
                elapsed_ns=(stamp or time.monotonic_ns()) - start,
                outcome=outcome,
                phase=phase,
                **detail,
            )
        )

    with closing(sqlite3.connect(path)) as db:
        scheduler.initialize(db)
    if graph in ("restart", "unknown", "interrupted-write"):
        restart(path, variant, graph, steps, record, errors)
    elif graph == "race":
        race(scheduler, record, errors)
    elif graph == "cancel":
        cancel(scheduler, record, errors)
    else:
        scheduler.schedule()
    end = time.monotonic_ns()
    with closing(sqlite3.connect(path)) as db:
        for table, event in (("sends", "send"), ("archive", "archive")):
            for step, owner, child, stamp in db.execute(
                f"SELECT step,owner,child,stamp FROM {table}"
            ):
                record(event, owner, "committed", stamp, step=step, child=child)
        errors.extend(audit(db, graph, seed))
    workflow_ns = max(
        (
            r["elapsed_ns"]
            for r in rows
            if r["event"] == "archive" and r["owner"].startswith("root/")
        ),
        default=None,
    )
    record(
        "case",
        "all",
        "fail" if errors else "pass",
        end,
        errors=errors,
        steps=steps,
        workflow_ns=workflow_ns,
    )
    return sorted(rows, key=lambda row: row["elapsed_ns"])


def experiment(output, samples=30):
    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with (
        tempfile.TemporaryDirectory(dir=output.parent) as scratch,
        output.open("w") as stream,
    ):

        def trial(variant, graph, seed, phase):
            path = Path(scratch) / f"{variant}-{seed}-{graph}.sqlite"
            rows = run_case(path, variant, graph, seed, phase)
            for row in rows:
                stream.write(json.dumps(row) + "\n")
            stream.flush()
            return rows[-1]

        eligible = []
        checks = {}
        for variant in ADAPTERS:
            cases = [trial(variant, graph, SEED, "check") for graph in CASES]
            checks[variant] = {r["graph"]: r["errors"] for r in cases if r["errors"]}
            if not checks[variant]:
                eligible.append(variant)

        measured = {v: {g: [] for g in TIMED} for v in eligible}
        for index in range(-4, samples):
            phase = "warmup" if index < 0 else "measure"
            offset = index % max(1, len(eligible))
            for graph in TIMED:
                for variant in eligible[offset:] + eligible[:offset]:
                    seed = SEED + index + (1 if index >= 0 else 0)
                    row = trial(variant, graph, seed, phase)
                    if row["errors"]:
                        raise RuntimeError(f"Invalid measurement: {row}")
                    if phase == "measure":
                        measured[variant][graph].append(row)
    summary = {}
    for variant, graphs in measured.items():
        summary[variant] = {}
        for graph, rows in graphs.items():
            times = sorted(r["elapsed_ns"] for r in rows)
            summary[variant][graph] = {
                "samples": len(rows),
                "median_ns": median(times),
                "p95_ns": times[math.ceil(len(rows) * 0.95) - 1],
                "workflow_median_ns": median(r["workflow_ns"] for r in rows),
                "steps_per_second": sum(len(r["steps"]) for r in rows)
                * 1e9
                / sum(times),
            }
    return {"failed_checks": checks, "sqlite_models": summary}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    print(json.dumps(experiment(parser.parse_args().output), indent=2))
