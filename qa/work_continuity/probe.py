"""Kill a real store writer after acknowledgement, then reopen in a new process."""

import argparse
import asyncio
import functools
import json
import os
import secrets
import random
import signal
import subprocess
import tempfile
import uuid
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]


@functools.lru_cache(maxsize=1)
def driver() -> Path:
    build = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "alephcore",
            "--features",
            "test-helpers",
            "--test",
            "work_continuity",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        cwd=REPO,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    for line in build.stdout.splitlines():
        item = json.loads(line)
        if (
            item["reason"] == "compiler-artifact"
            and item["target"]["name"] == "work_continuity"
            and item["executable"]
        ):
            return Path(item["executable"])
    raise RuntimeError("cargo did not emit the work_continuity executable")


async def child(role: str, point: str, backend: str, root: Path, seed=None) -> dict:
    root.mkdir(parents=True, exist_ok=True)
    env = dict(
        os.environ,
        CONTINUITY_ROLE=role,
        CONTINUITY_POINT=point,
        CONTINUITY_BACKEND=backend,
        CONTINUITY_ROOT=str(root),
    )
    if seed is not None:
        env["CONTINUITY_SEED"] = str(seed)
    proc = await asyncio.create_subprocess_exec(
        driver(),
        "--ignored",
        "--exact",
        "child_driver",
        "--nocapture",
        env=env,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
    )
    effects = 0
    acknowledged = []
    try:
        while line := await asyncio.wait_for(proc.stdout.readline(), timeout=30):
            if not line.startswith(b"CONTINUITY "):
                continue
            message = json.loads(line[len(b"CONTINUITY ") :])
            if role == "reader":
                if await asyncio.wait_for(proc.wait(), timeout=30) != 0:
                    raise RuntimeError("reader failed")
                return {"visible": message["visible"]}
            if "effect" in message:
                # This service lives in the parent and survives the writer's death.
                if message["effect"] != str(seed):
                    raise ValueError("unexpected effect id")
                if point != "after_commit":
                    effects += 1
                if point == "after_ack":
                    proc.stdin.write(b"ok\n")
                    await proc.stdin.drain()
                    continue
            elif point == "before_write":
                assert message == {"before_write": True}
            else:
                assert message["ack"] == str(seed)
                acknowledged.append(message["ack"])
            proc.kill()
            status = await proc.wait()
            if os.name == "posix" and status != -signal.SIGKILL:
                raise RuntimeError(f"writer exited before SIGKILL: {status}")
            return {"ack": acknowledged, "effects": effects, "exit": status}
        raise RuntimeError(f"{role} exited without a result: {await proc.wait()}")
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()


def run_case(point: str, backend: str, root: Path, seed=None) -> dict:
    seed = secrets.randbits(63) if seed is None else seed
    case_dir = root / f"case-{seed}"
    case_dir.mkdir(parents=True)
    report = asyncio.run(child("writer", point, backend, case_dir, seed))
    boots = [
        asyncio.run(child("reader", point, backend, case_dir))["visible"]
        for _ in range(2)
    ]
    report.update(visible=boots[-1], restarts=boots)
    return dict(report, seed=seed, point=point, backend=backend)


def restart_after_ack(report: dict) -> None:
    assert set(report["ack"]) <= set(report["visible"]) and report["exit"] != 0


def self_test() -> None:
    if not __debug__:
        raise RuntimeError("self-test requires Python assertions")
    passed = {}
    for backend in ("sqlite", "file"):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report = run_case("after_ack", backend, root)
            print(json.dumps(report), flush=True)
            assert report["ack"] == [str(report["seed"])]
            assert report["effects"] == 1
            restart_after_ack(report)
            passed[f"restart_after_ack[{backend}]"] = 3

            empty = asyncio.run(child("reader", "after_ack", backend, root / "empty"))
            assert empty["visible"] == []
            try:
                restart_after_ack({**report, **empty})
            except AssertionError:
                passed[f"empty_reader_detects_loss[{backend}]"] = 2
            else:
                raise AssertionError("empty reader did not detect lost acknowledgement")
    for point in SCENARIOS:
        for missing in ([], [{"boot": 1, "cut": point}]):
            try:
                check_observations(point, missing)
            except AssertionError:
                continue
            raise AssertionError(f"incomplete restart evidence passed for {point}")
    passed["missing_restart_evidence_rejected"] = len(SCENARIOS) * 2
    for point in ("tool", "model"):
        with tempfile.TemporaryDirectory() as tmp:
            result = dict(seed=20261222)
            run_scenario(point, Path(tmp), result)
        rows = result["observations"]
        check_observations(point, rows)
        mutations = {
            "pid": rows[0]["pid"],
            "attempt": str(uuid.uuid4()),
            "operation": dict(rows[1]["operation"], turn_id=str(uuid.uuid4())),
            "effects": 2,
            "receipts": 2,
            "confirmed": 1,
            "receipts_before": 1 - rows[1]["receipts_before"],
            "new_keys": 1,
            "queries": 1,
            "prepare": 1,
            "replayed": 1,
            "dispatch": 1 - rows[1]["dispatch"],
            "refusals": ["unverified"],
            "diagnostic": "effect_pending_receipt",
        }
        variants = {
            field: [rows[0], {**rows[1], field: value}]
            for field, value in mutations.items()
        }
        variants["detached_summary"] = [*rows, {"receipts": rows[1]["receipts"]}]
        for label, changed in variants.items():
            try:
                check_observations(point, changed)
            except AssertionError:
                continue
            raise AssertionError(f"accepted mutated {point} evidence: {label}")
        passed[f"{point}_restart_mutations_rejected"] = 1 + len(variants)
    for name, count in passed.items():
        print(f"{name} passed ({count} assertions)")
    print(f"{len(passed)} passed, 0 failed, {sum(passed.values())} assertions")


# These drivers own their cut-specific observations, including the checked
# repair pass, server-side effect counters, and wrong-owner reads.
SCENARIOS = {
    "input": "confirmed_batch_survives_kill",
    "tool": "manual_and_boot_do_not_send_twice",
    "projection": "recovery_p1_resume_reprojected_first_page_with_native_cursor",
    "publication": "manifest_is_only_publish_point",
    "deletion": "invalidation_restarts_at_each_durable_boundary",
    "migration_before_commit": "recovery_p1_registration_before_commit",
    "migration_after_commit": "recovery_p1_registration_after_commit",
    "switch": "restore_shared_database_is_atomic_and_fences_old_writers",
    "recovery": "artifact_cleanup_p1_kill_before_restore_publish",
    "offline": "offline_cli_needs_no_gateway_or_model",
    "owner": "file_recovery_views_are_personal_and_do_not_expand_offline_access",
    "model": "missing_catalog_holds_before_tool_replay_repair_or_attempt",
}


def run_scenario(point, root, result):
    name = SCENARIOS[point]
    case = result["seed"]
    result["test"] = name
    proc = subprocess.run(
        [driver(), "--exact", name, "--nocapture"],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=180,
        env=dict(
            os.environ,
            CONTINUITY_SEED=str(case),
            ALEPH_HOME=str(root / str(case)),
        ),
    )
    result["exit"] = proc.returncode
    result["observations"] = [
        json.loads(line.removeprefix("CONTINUITY "))
        for line in proc.stdout.splitlines()
        if line.startswith("CONTINUITY ")
    ]
    if proc.returncode or "test result: ok. 1 passed; 0 failed" not in proc.stdout:
        raise RuntimeError(f"{name} missing or failed (exit {proc.returncode})")


def check_mail_restarts(point, boots):
    first, second = boots
    assert all(type(row["pid"]) is int and row["pid"] > 0 for row in boots)
    assert first["pid"] != second["pid"]
    assert first["operation"] == second["operation"]
    assert first["operation"]["call_id"] == "send-1"
    assert uuid.UUID(first["operation"]["turn_id"]).version == 4
    assert (
        first["attempt"] == second["attempt"]
        and uuid.UUID(first["attempt"]).version == 4
    )
    tool = point == "tool"
    for row in boots:
        initial = row["boot"] == 1
        assert row["ack"] == [1, 2, 3, 4]
        # The first pass appends a receipt. The next records the delivery gap and resume intent.
        expected_head = (5 if initial else 7) if tool else 4
        assert row["visible"] == list(range(1, expected_head + 1))
        assert row["prepare"] == row["new_keys"] == row["replayed"] == 0
        assert row["effects"] == row["receipts"] == int(tool)
        assert row["receipts_before"] == int(tool and not initial)
        assert row["confirmed"] == int(tool and initial)
        assert row["queries"] == (3 if tool and initial else 0)
        # Only a continued conversation is dispatched on the second tool boot.
        assert row["dispatch"] == int(tool and not initial)
        if tool:
            assert row["refusals"] == []
            assert row["diagnostic"] == (
                "effect_confirmed" if initial else "receipt_reopened"
            )
        else:
            assert row["refusals"] == ["model_unavailable", "model_unavailable"]
            assert row["diagnostic"] == "model_unavailable"


def check_observations(point, rows):
    # Each cut has its own acknowledgement boundary. Never infer it from the recovered set.
    cuts = {
        "publication": ["mid-segment", "before-manifest", "before-readback"],
        "deletion": ["denied", "intent", "commit", "clean", "rebuilt", "released"],
        "migration_before_commit": ["register-before-commit"],
        "migration_after_commit": ["register-after-commit"],
        "switch": ["before_commit"],
        "recovery": ["restore_body"],
        "offline": ["list", "inspect", "export"],
    }.get(point, [point])
    boots = [row for row in rows if "boot" in row]
    assert [(row["cut"], row["boot"]) for row in boots] == [
        (cut, i) for cut in cuts for i in (1, 2)
    ], f"incomplete restart evidence: {point}"
    extra = [row for row in rows if "boot" not in row]
    if point == "input":
        assert extra == [{"ack": [1, 2, 3, 4], "visible": [1, 2, 3, 4]}]
    elif point in ("tool", "model"):
        assert not extra
        check_mail_restarts(point, boots)
        return
    elif point == "owner":
        assert extra == [{"unauthorized_reads": 0}]
    else:
        assert not extra
    for row in boots:
        diagnostic = {
            "owner": "foreign_owner_denied",
            "offline": "authority_unavailable",
            "switch": "old_writer_fenced",
            "recovery": "retired",
        }.get(point, "verified")
        count = {
            "input": 4,
            "projection": 259,
            "publication": 4,
            "switch": 1 + row["boot"],
            "offline": 0,
            "recovery": 0,
        }.get(point, 1)
        if point == "deletion":
            diagnostic = (
                "before_retirement" if row["cut"] in ("denied", "intent") else "retired"
            )
            count = 1 if diagnostic == "before_retirement" else 2
        if point == "recovery":
            assert row["remaining"] == 0
        assert row["effects"] == 0 and row["diagnostic"] == diagnostic
        acknowledged = {"deletion": 1, "switch": 2}.get(point, count)
        assert row["ack"] == list(range(1, acknowledged + 1))
        assert row["visible"] == list(range(1, count + 1)), (
            f"unexpected {point} readback for {row['cut']} at boot {row['boot']}"
        )


def matrix(seed: int, rounds: int):
    if not __debug__ or rounds < 1:
        raise ValueError("matrix requires assertions and positive rounds")
    base = REPO / "target" / "work-continuity"
    base.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="matrix-", dir=base))
    print(json.dumps(dict(root=str(root), seed=seed, rounds=rounds)), flush=True)
    rng = random.Random(seed)
    failures = []
    cases = [
        (point, backend)
        for backend in ("sqlite", "file")
        for point in ("before_write", "after_commit", "after_effect", "after_ack")
    ]
    cases.extend((point, None) for point in SCENARIOS)
    driver()
    with (root / "observations.jsonl").open("x") as log:
        for iteration in range(rounds):
            rng.shuffle(cases)
            for point, backend in cases:
                case = rng.getrandbits(63)
                result = dict(
                    seed=case, iteration=iteration, point=point, backend=backend
                )
                try:
                    if backend:
                        result.update(run_case(point, backend, root, case))
                        result["observations"] = [
                            dict(
                                cut=point,
                                boot=i,
                                visible=visible,
                                ack=result["ack"],
                                effects=result["effects"],
                                diagnostic="writer_killed",
                            )
                            for i, visible in enumerate(result["restarts"], 1)
                        ]
                        restart_after_ack(result)
                        visible = [] if point == "before_write" else [str(case)]
                        assert result["restarts"] == [visible, visible]
                        assert result["effects"] == int(
                            point in ("after_effect", "after_ack")
                        )
                        assert result["ack"] == (
                            [str(case)] if point == "after_ack" else []
                        )
                    else:
                        run_scenario(point, root, result)
                        check_observations(point, result["observations"])
                except Exception as error:
                    failures.append(point)
                    result["failure"] = type(error).__name__ + ": " + str(error)
                print(json.dumps(result), file=log, flush=True)
                print(json.dumps(result), flush=True)
    print(f"{rounds * len(cases)} cases, {len(failures)} failed")
    return int(bool(failures))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--self-test", action="store_true")
    modes.add_argument("--matrix", action="store_true")
    parser.add_argument("--seed", type=int, default=20261222)
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()
    if args.matrix:
        raise SystemExit(matrix(args.seed, args.rounds))
    self_test()
