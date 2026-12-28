"""Validate external machine observations independently of process tests."""

import argparse
import copy
import json
import math
import re
import subprocess
import tempfile
from pathlib import Path

if __package__:
    from .observer import parse_json, replay
else:
    from observer import parse_json, replay


POINTS = (
    "input",
    "tool",
    "projection",
    "publication",
    "deletion",
    "migration",
    "switch",
    "recovery",
)
BACKENDS = ("sqlite", "file")
MACHINES = ("vm_power_off", "physical_power_loss")


def platform_name(value: str) -> str | None:
    token = re.split(r"[\s/-]", value.strip().casefold(), maxsplit=1)[0]
    return {
        "darwin": "macos",
        "macos": "macos",
        "linux": "linux",
        "windows": "windows",
    }.get(token)


def _verify_summary(report: dict, required_platforms: list[str]) -> list[str]:
    if (
        not isinstance(report, dict)
        or not required_platforms
        or not all(
            isinstance(name, str) and name.strip() for name in required_platforms
        )
    ):
        return ["missing report or platform"]
    failures = []
    required = {
        (platform, kind, backend, point)
        for platform in required_platforms
        for kind in MACHINES
        for backend in BACKENDS
        for point in POINTS
    }
    observations = report.get("observations")
    if not isinstance(observations, list):
        return ["missing external observations"]
    for i, row in enumerate(observations):
        if not isinstance(row, dict):
            failures.append(f"invalid observation {i}")
            continue
        key = tuple(row.get(k) for k in ("platform", "kind", "backend", "point"))
        machine = row.get("machine")
        if not (
            all(isinstance(k, str) for k in key)
            and key in required
            and isinstance(machine, dict)
            and all(
                isinstance(machine.get(k), str) and machine[k].strip()
                for k in ("os", "filesystem", "device", "cache", "sync")
            )
            and platform_name(key[0]) is not None
            and platform_name(machine["os"]) == platform_name(key[0])
            and machine["sync"].strip().upper() == "FULL"
            and row.get("observer") == "external"
            and isinstance(row.get("refusals"), list)
            and all(isinstance(x, str) and x.strip() for x in row["refusals"])
            and type(row.get("seed")) is int
            and isinstance(row.get("log"), str)
            and row["log"].strip()
            and type(row.get("unauthorized_reads")) is int
            and row["unauthorized_reads"] == 0
            and all(
                isinstance(row.get(k), list)
                and row[k]
                and all(isinstance(x, str) and x.strip() for x in row[k])
                and len(set(row[k])) == len(row[k])
                for k in ("acknowledged", "visible", "effects", "receipts")
            )
            and set(row["acknowledged"]) <= set(row["visible"])
            and set(row["effects"]) == set(row["receipts"])
        ):
            failures.append(f"invalid observation {i}")
            continue
        required.remove(key)
    failures.extend("missing " + "/".join(key) for key in sorted(required))
    perf = report.get("performance")
    if not isinstance(perf, dict):
        return failures + ["missing performance"]
    for side in ("before", "after"):
        entry = perf.get(side)
        if not (
            isinstance(entry, dict)
            and entry.get("durability") == "FULL"
            and isinstance(entry.get("samples"), list)
            and len(entry["samples"]) >= 5
            and all(
                type(v) in (int, float) and 0 < v < math.inf for v in entry["samples"]
            )
        ):
            failures.append(f"invalid performance {side}")
    return failures


def verify_report(
    report: dict, required_platforms: list[str], root: Path | None = None
) -> list[str]:
    failures = _verify_summary(report, required_platforms)
    if failures:
        return failures
    if root is None:
        return ["missing report directory"]
    commit = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=Path(__file__).resolve().parent, text=True
    ).strip()
    if report.get("commit") != commit:
        return ["report commit does not match checkout"]
    for i, row in enumerate(report["observations"]):
        try:
            observed = replay(root, row["log"], commit)
        except (OSError, ValueError, RuntimeError) as error:
            failures.append(f"invalid observation {i}: {error}")
            continue
        if observed != row:
            failures.append(f"observation {i} differs from external log")
    return failures


def process_kill_is_not_power_loss():
    observation = dict(
        seed=42,
        acknowledged=["input-1"],
        visible=["input-1"],
        effects=["effect-1"],
        receipts=["effect-1"],
        unauthorized_reads=0,
        refusals=[],
        observer="external",
        log="observer.log",
    )
    machine = dict(
        os="macOS 15",
        filesystem="APFS",
        device="isolated",
        cache="enabled",
        sync="FULL",
    )
    complete = dict(
        observations=[
            dict(
                observation,
                platform="macOS",
                kind=kind,
                machine=machine,
                backend=backend,
                point=point,
            )
            for kind in MACHINES
            for backend in BACKENDS
            for point in POINTS
        ],
        performance={
            side: dict(durability="FULL", samples=[1, 2, 3, 4, 5])
            for side in ("before", "after")
        },
    )
    kill_only = copy.deepcopy(complete)
    for row in kill_only["observations"]:
        row["kind"] = "process_kill"
    assert _verify_summary(kill_only, ["macOS"])
    assert not _verify_summary(complete, ["macOS"])
    assert _verify_summary(complete, ["macOS", "Linux"])
    assert _verify_summary({}, [])
    for key, value in [
        ("visible", []),
        ("receipts", ["effect-1"] * 2),
        ("acknowledged", []),
        ("machine", {}),
        ("machine", dict(machine, os="Linux")),
        ("machine", dict(machine, sync="NORMAL")),
        ("unauthorized_reads", False),
        ("observer", "self"),
    ]:
        invalid = copy.deepcopy(complete)
        invalid["observations"][0][key] = value
        assert _verify_summary(invalid, ["macOS"]), key
    for key, value in [
        ("samples", []),
        ("samples", [0] * 5),
        ("samples", [1] * 4),
        ("samples", [float("nan")] * 5),
        ("durability", "NORMAL"),
    ]:
        invalid = copy.deepcopy(complete)
        invalid["performance"]["after"][key] = value
        assert _verify_summary(invalid, ["macOS"]), key
    print("process_kill_is_not_power_loss passed (17 assertions)")
    print("1 passed, 0 failed, 17 assertions")


def run_live():
    from live import gateway
    from probe import REPO

    if not __debug__:
        raise RuntimeError("live checks require assertions")
    output = REPO / "target/work-continuity"
    output.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="live-", dir=output))
    print(root, flush=True)
    gateway(root)
    evidence = json.loads((root / "remote-switch.json").read_text())
    assert (
        evidence["from"] != evidence["to"]
        and evidence["old_subject"] != evidence["new_subject"]
    )
    assert evidence["late_history"] == 1 and evidence["resume_calls"] == 0
    assert evidence["new_sessions"] == 0 and evidence["old_controls"] == 0
    for name, command, required in (
        (
            "panel",
            ["nsh", "test", "interfaces/panel/modules/chat/Recovery.test.tsx"],
            [
                "ignore_late_recovery_after_switch",
                "resume controls require a fresh authorized selection at 390",
                "resume controls require a fresh authorized selection at 1300",
                "0 failed",
            ],
        ),
        (
            "web",
            [
                "node",
                "--test",
                "--test-reporter=tap",
                "interfaces/panel/web/host.test.mjs",
            ],
            [
                "a_closed_socket_fails_pending_calls_and_asks_for_pairing",
                "pairing_exchanges_the_credential_then_reconnects",
                "# fail 0",
                "# skipped 0",
            ],
        ),
    ):
        log = root / f"{name}.log"
        with log.open("x") as stream:
            subprocess.run(
                command,
                cwd=REPO,
                stdout=stream,
                stderr=subprocess.STDOUT,
                check=True,
                timeout=900,
            )
        text = log.read_text()
        if not all(marker in text for marker in required) or re.search(
            r"[1-9]\d* skipped", text
        ):
            raise RuntimeError(f"missing or skipped {name} checks: {log}")
        print(f"{name} passed: {log}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--self-test", action="store_true")
    modes.add_argument("--live", action="store_true")
    modes.add_argument("--release", action="store_true")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--platform", action="append")
    args = parser.parse_args()
    if args.self_test:
        if not __debug__:
            raise RuntimeError("self-test requires assertions")
        process_kill_is_not_power_loss()
    elif args.live:
        run_live()
    else:
        try:
            if not args.report or args.report.is_symlink() or not args.report.is_file():
                raise ValueError("missing external observations")
            failures = verify_report(
                parse_json(args.report.read_text(encoding="utf-8")),
                args.platform or ["macOS", "Linux", "Windows"],
                args.report.parent,
            )
        except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
            failures = [str(error)]
        print(json.dumps({"failures": failures}))
        raise SystemExit(int(bool(failures)))
