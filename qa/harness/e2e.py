"""Score paired end-to-end harness attempts from de-identified JSONL rows.

Each row is one attempt of one version on one scenario. Rows are grouped by
mode, scenario and cache group, then paired by ``pair_id`` so that only
like-for-like attempts are compared. The scorer reports success rate, paired
quantiles and an equal-weight speedup; a speedup is withheld whenever the
comparison is not sound (missing pair, a scenario without a successful pair, or
a lower candidate success rate).
"""
import argparse
import hashlib
import json
import math
import platform
import random
import statistics
import subprocess
from pathlib import Path

REQUIRED_FIELDS = ("version", "scenario", "mode", "cache", "pair_id", "status", "duration_ms")
ROW_FIELDS = REQUIRED_FIELDS + (
    "attempts", "retries", "input_tokens", "output_tokens", "cached_tokens",
    "cost_source", "cost_usd", "peak_rss_bytes", "db_bytes", "wal_bytes",
    "index_bytes", "log_bytes")
COST_SOURCES = ("billed", "list_price", "unknown")
SUCCESS = "succeeded"
SEED = 20251225
RESAMPLES = 2000


def new_row(version, scenario, mode, cache, pair_id, status, duration_ms, **metrics):
    """Build one attempt row with every field the result format requires."""
    row = dict(version=version, scenario=scenario, mode=mode, cache=cache,
               pair_id=pair_id, status=status, duration_ms=float(duration_ms))
    defaults = dict(attempts=1, retries=0, input_tokens=0, output_tokens=0,
                    cached_tokens=0, cost_source="unknown", cost_usd=0.0,
                    peak_rss_bytes=0, db_bytes=0, wal_bytes=0, index_bytes=0,
                    log_bytes=0)
    defaults.update(metrics)
    row.update(defaults)
    return row


def quantile(values, percent):
    """Nearest-rank quantile, matching the convention used by benchmark.py."""
    if not values:
        return None
    ordered = sorted(values)
    index = math.ceil(percent / 100 * len(ordered)) - 1
    return ordered[max(0, min(index, len(ordered) - 1))]


def _median(values):
    return statistics.median(values) if values else None


def _status_ok(row):
    return row["status"] == SUCCESS


def _group_key(row):
    return f"{row['mode']}/{row['scenario']}/{row['cache']}"


def _validate(rows):
    for index, row in enumerate(rows):
        if not isinstance(row, dict):
            raise ValueError(f"row {index} is not an object")
        missing = [field for field in REQUIRED_FIELDS if field not in row]
        if missing:
            raise ValueError(f"row {index} misses fields: {', '.join(missing)}")
        if not isinstance(row["duration_ms"], (int, float)):
            raise ValueError(f"row {index} has non-numeric duration_ms")
        if row.get("cost_source", "unknown") not in COST_SOURCES:
            raise ValueError(f"row {index} has unknown cost_source {row.get('cost_source')!r}")


def _pick_versions(rows, baseline=None):
    """Return the (baseline, candidate) labels used for the paired comparison."""
    versions = sorted({row["version"] for row in rows})
    if len(versions) != 2:
        raise ValueError(f"expected exactly two versions, got {versions}")
    if baseline is not None:
        if baseline not in versions:
            raise ValueError(f"unknown baseline version {baseline}, have {versions}")
        return baseline, next(version for version in versions if version != baseline)
    if "baseline" in versions and "candidate" in versions:
        return "baseline", "candidate"
    if "candidate" in versions:
        return next(version for version in versions if version != "candidate"), "candidate"
    if "historical" in versions:
        return "historical", next(version for version in versions if version != "historical")
    return versions[0], versions[1]


def _pair_group(rows, baseline, candidate):
    """Split one group's rows into paired attempts keyed by pair_id."""
    pairs = {}
    for row in rows:
        pairs.setdefault(row["pair_id"], {})[row["version"]] = row
    complete = {key: value for key, value in pairs.items()
                if baseline in value and candidate in value}
    successful = {key: value for key, value in complete.items()
                  if _status_ok(value[baseline]) and _status_ok(value[candidate])}
    return pairs, complete, successful


RAW_SUM_FIELDS = ("input_tokens", "output_tokens", "cached_tokens", "cost_usd",
                  "db_bytes", "wal_bytes", "index_bytes", "log_bytes")
RAW_MAX_FIELDS = ("peak_rss_bytes",)


def _raw_metrics(rows):
    totals = {field: sum(row.get(field, 0) for row in rows) for field in RAW_SUM_FIELDS}
    totals.update({field: max((row.get(field, 0) for row in rows), default=0)
                    for field in RAW_MAX_FIELDS})
    totals["cost_sources"] = sorted({row.get("cost_source", "unknown") for row in rows})
    totals["retries"] = sum(row.get("retries", 0) for row in rows)
    return totals


def _group_summary(rows, baseline, candidate):
    pairs, complete, successful = _pair_group(rows, baseline, candidate)
    attempts = len(rows)
    successes = sum(1 for row in rows if _status_ok(row))
    base_durations = [value[baseline]["duration_ms"] for value in successful.values()]
    cand_durations = [value[candidate]["duration_ms"] for value in successful.values()]
    diffs = [cand - base for base, cand in zip(base_durations, cand_durations)]
    median_base = _median(base_durations)
    median_cand = _median(cand_durations)
    ratio = None
    if median_base is not None and median_cand:
        ratio = median_base / median_cand
    return dict(
        attempts=attempts,
        successes=successes,
        failures=attempts - successes,
        success_rate=(successes / attempts) if attempts else None,
        pairs=len(pairs),
        paired=len(complete),
        successful_pairs=len(successful),
        missing_pairs=sorted(key for key, value in pairs.items()
                             if baseline not in value or candidate not in value),
        median_baseline_ms=median_base,
        median_candidate_ms=median_cand,
        paired_diff_ms=dict(p50=quantile(diffs, 50), p95=quantile(diffs, 95)),
        speedup=ratio,
        raw=_raw_metrics(rows),
    ), successful


def _subset_summary(rows, baseline, candidate):
    groups = {}
    for row in rows:
        groups.setdefault(_group_key(row), []).append(row)
    per_group = {}
    for key, group_rows in sorted(groups.items()):
        summary, _ = _group_summary(group_rows, baseline, candidate)
        per_group[key] = summary
    return per_group


def _breakdown(rows, baseline, candidate):
    """Per-key breakdown; the speedup follows the same soundness rule."""
    groups = _subset_summary(rows, baseline, candidate)
    base_rate = successes_of(rows, baseline)
    cand_rate = successes_of(rows, candidate)
    speedup = None
    if base_rate is not None and cand_rate is not None and cand_rate >= base_rate:
        speedup = _sound_speedup(groups)
    return dict(speedup=speedup, groups=groups,
                success_rate=(sum(1 for row in rows if _status_ok(row)) / len(rows)
                              if rows else None))


def _equal_weight_speedup(per_group):
    """Baseline mean of per-scenario medians divided by the candidate mean."""
    usable = [summary for summary in per_group.values()
              if summary["successful_pairs"] and summary["median_baseline_ms"] is not None
              and summary["median_candidate_ms"]]
    if not usable:
        return None
    base = statistics.mean(summary["median_baseline_ms"] for summary in usable)
    cand = statistics.mean(summary["median_candidate_ms"] for summary in usable)
    return base / cand if cand else None


def _equal_weight_difference(per_group):
    """Baseline mean of per-scenario medians minus the candidate mean."""
    usable = [summary for summary in per_group.values()
              if summary["successful_pairs"] and summary["median_baseline_ms"] is not None
              and summary["median_candidate_ms"]]
    if not usable:
        return None
    base = statistics.mean(summary["median_baseline_ms"] for summary in usable)
    cand = statistics.mean(summary["median_candidate_ms"] for summary in usable)
    return base - cand


def _sound_speedup(per_group):
    """Speedup only when every scenario in the group has a successful pair."""
    if any(not summary["successful_pairs"] for summary in per_group.values()):
        return None
    return _equal_weight_speedup(per_group)


def _resample_draws(groups, seed, resamples):
    """Resample paired attempts per scenario and return the draw statistics."""
    rng = random.Random(seed)
    ratios, differences = [], []
    for _ in range(resamples):
        bases, cands = [], []
        for base_values, cand_values in groups:
            count = len(base_values)
            picks = [rng.randrange(count) for _ in range(count)]
            bases.append(statistics.median([base_values[index] for index in picks]))
            cands.append(statistics.median([cand_values[index] for index in picks]))
        mean_base = statistics.mean(bases)
        mean_cand = statistics.mean(cands)
        ratios.append(mean_base / mean_cand if mean_cand else None)
        differences.append(mean_base - mean_cand)
    return ([ratio for ratio in ratios if ratio is not None],
            [difference for difference in differences if difference is not None])


def bootstrap_speedup(groups, seed=SEED, resamples=RESAMPLES):
    """Percentile bootstrap interval for the equal-weight speedup.

    ``groups`` is a list of ``(baseline_durations, candidate_durations)`` pairs,
    one per scenario. Pairs are resampled with replacement per scenario.
    """
    if not groups:
        return None
    ratios, _ = _resample_draws(groups, seed, resamples)
    if not ratios:
        return None
    return (quantile(ratios, 2.5), quantile(ratios, 97.5))


def bootstrap_difference(groups, seed=SEED, resamples=RESAMPLES):
    """Percentile bootstrap interval for the equal-weight duration difference."""
    if not groups:
        return None
    _, differences = _resample_draws(groups, seed, resamples)
    if not differences:
        return None
    return (quantile(differences, 2.5), quantile(differences, 97.5))


def summarize(rows, baseline=None):
    """Summarize paired attempts grouped by mode, scenario and cache group."""
    rows = list(rows)
    _validate(rows)
    baseline, candidate = _pick_versions(rows, baseline)
    per_group = _subset_summary(rows, baseline, candidate)
    if not per_group:
        return dict(baseline=baseline, candidate=candidate, attempts=0, successes=0,
                    failures=0, success_rate=None, speedup=None, speedup_ci95=None,
                    duration_difference_ms=None, duration_difference_ci95=None,
                    scenarios={}, by_mode={}, by_cache={}, missing_pairs=[])

    attempts = len(rows)
    successes = sum(1 for row in rows if _status_ok(row))
    base_rate = successes_of(rows, baseline)
    cand_rate = successes_of(rows, candidate)
    missing_pairs = sorted({pair for summary in per_group.values()
                            for pair in summary["missing_pairs"]})

    speedup = None
    ci = None
    difference = None
    difference_ci = None
    unsound = []
    if missing_pairs:
        unsound.append("missing_pairs")
    for key, summary in per_group.items():
        if not summary["successful_pairs"]:
            unsound.append(f"no_successful_pair:{key}")
    if base_rate is not None and cand_rate is not None and cand_rate < base_rate:
        unsound.append("success_rate_dropped")
    if not unsound:
        speedup = _equal_weight_speedup(per_group)
        groups = []
        for key in sorted(per_group):
            group_rows = [row for row in rows if _group_key(row) == key]
            _, _, successful = _pair_group(group_rows, baseline, candidate)
            groups.append(([value[baseline]["duration_ms"] for value in successful.values()],
                           [value[candidate]["duration_ms"] for value in successful.values()]))
        if speedup is not None:
            difference = _equal_weight_difference(per_group)
        interval = bootstrap_speedup(groups)
        if interval is not None and speedup is not None:
            low, high = interval
            ci = (min(low, speedup), max(high, speedup))
        diff_interval = bootstrap_difference(groups)
        if diff_interval is not None:
            difference_ci = diff_interval

    by_mode = {}
    for mode in sorted({row["mode"] for row in rows}):
        subset = [row for row in rows if row["mode"] == mode]
        by_mode[mode] = _breakdown(subset, baseline, candidate)
    by_cache = {}
    for cache in sorted({row["cache"] for row in rows}):
        subset = [row for row in rows if row["cache"] == cache]
        by_cache[cache] = _breakdown(subset, baseline, candidate)

    return dict(baseline=baseline, candidate=candidate, attempts=attempts,
                successes=successes, failures=attempts - successes,
                success_rate=successes / attempts if attempts else None,
                speedup=speedup, speedup_ci95=ci,
                duration_difference_ms=difference, duration_difference_ci95=difference_ci,
                unsound=unsound,
                scenarios=per_group, by_mode=by_mode, by_cache=by_cache,
                missing_pairs=missing_pairs)


def successes_of(rows, version):
    subset = [row for row in rows if row["version"] == version]
    if not subset:
        return None
    return sum(1 for row in subset if _status_ok(row)) / len(subset)


def load_rows(path):
    """Read de-identified JSONL attempts."""
    rows = []
    for number, line in enumerate(Path(path).read_text().splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError as error:
            raise ValueError(f"{path}:{number}: invalid JSON: {error}") from error
    _validate(rows)
    return rows


def record_environment(root):
    """Record version, hardware and lock file digest for the run."""
    root = Path(root)

    def git(*args):
        try:
            return subprocess.check_output(["git", *args], cwd=root, text=True,
                                           stderr=subprocess.DEVNULL).strip()
        except (OSError, subprocess.CalledProcessError):
            return None

    lock = root / "Cargo.lock"
    digest = None
    if lock.is_file():
        digest = hashlib.sha256(lock.read_bytes()).hexdigest()
    rustc = None
    try:
        rustc = subprocess.check_output(["rustc", "-V"], text=True).strip()
    except (OSError, subprocess.CalledProcessError):
        rustc = None
    gitlinks = {}
    for path in ("skills", "plugins"):
        head = git("-C", path, "rev-parse", "HEAD")
        gitlinks[path] = head
    return dict(revision=git("rev-parse", "HEAD"),
                branch=git("rev-parse", "--abbrev-ref", "HEAD"),
                dirty=bool(git("status", "--porcelain")),
                machine=platform.platform(),
                processor=platform.machine(),
                python=platform.python_version(),
                rustc=rustc,
                cargo_lock_sha256=digest,
                gitlinks=gitlinks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=Path, required=True, help="JSONL attempt file")
    parser.add_argument("--out", type=Path, help="optional summary output path")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--baseline", help="baseline version label (default: inferred)")
    args = parser.parse_args()
    summary = summarize(load_rows(args.rows), baseline=args.baseline)
    summary["environment"] = record_environment(args.root)
    text = json.dumps(summary, ensure_ascii=False, indent=2)
    print(text)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text + "\n")


if __name__ == "__main__":
    main()
