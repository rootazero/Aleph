"""Summarize release logs from shell_channel_measure_spawn_receipts."""
import argparse
import json
from pathlib import Path
import statistics
from typing import NamedTuple


PAIRS = 35


class Receipt(NamedTuple):
    allowed: bool
    staged: int
    grant: int
    total: int


def percentile(values: list[int], p: int) -> int:
    if not values or not 1 <= p <= 100:
        raise ValueError("nearest rank requires samples and a percentile from 1 to 100")
    rank = (len(values) * p + 99) // 100
    return sorted(values)[rank - 1]


def read_round(path: Path) -> list[Receipt]:
    samples = []
    sequences = set()
    decisions = set()
    with path.open() as log:
        for number, line in enumerate(log, 1):
            if not line.startswith("receipt,"):
                continue
            try:
                _, pair, sequence, allowed, staged, grant, total = line.split(",")
                pair, sequence = int(pair), int(sequence)
                staged, grant, total = int(staged), int(grant), int(total)
            except ValueError as error:
                raise ValueError(f"{path}:{number}: malformed receipt") from error
            if not 0 <= pair < PAIRS or (sequence - 1) // 2 != pair:
                raise ValueError(f"{path}:{number}: invalid pair or sequence")
            if allowed not in ("true", "false"):
                raise ValueError(f"{path}:{number}: invalid decision")
            if sequence in sequences or (pair, allowed) in decisions:
                raise ValueError(f"{path}:{number}: duplicate sequence or decision")
            if min(staged, grant, total) < 0 or staged + grant > total:
                raise ValueError(f"{path}:{number}: inconsistent receipt timings")
            sequences.add(sequence)
            decisions.add((pair, allowed))
            samples.append(Receipt(allowed == "true", staged, grant, total))
    if len(samples) != PAIRS * 2:
        raise ValueError(f"{path}: expected {PAIRS} complete receipt pairs, got {len(samples)} records")
    return samples


def timing(values: list[int]) -> dict:
    return {"p50": statistics.median(values) / 1_000_000, "p95": percentile(values, 95) / 1_000_000}


def groups(samples: list[Receipt]) -> dict:
    result = {}
    for allowed, name in [(True, "allowed"), (False, "denied")]:
        group = [sample for sample in samples if sample.allowed == allowed]
        result[name] = {
            "count": len(group),
            "staged_ms": timing([sample.staged for sample in group]),
            "grant_ms": timing([sample.grant for sample in group]),
            "total_ms": timing([sample.total for sample in group]),
        }
    return result


def summarize(logs: list[Path]) -> dict:
    if not logs:
        raise ValueError("expected at least one receipt log")
    rounds = []
    combined = []
    for path in logs:
        samples = read_round(path)
        rounds.append({"log": str(path), **groups(samples)})
        combined.extend(samples)
    return {"rounds": rounds, "combined": groups(combined)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path, nargs="+")
    args = parser.parse_args()
    try:
        print(json.dumps(summarize(args.logs), indent=2))
    except (ValueError, OSError) as error:
        parser.error(str(error))
