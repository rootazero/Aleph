"""Score paired end-to-end harness attempts from de-identified JSONL rows.

Each row is one attempt of one version on one scenario. Rows are grouped by
mode, scenario and cache group, then paired by ``pair_id`` so that only
like-for-like attempts are compared. The scorer reports success rate, paired
quantiles and an equal-weight speedup; a speedup is withheld whenever the
comparison is not sound (missing pair, a scenario without a successful pair, or
a lower candidate success rate). Each comparison inherits its scenario gates.
Speedups and duration differences are estimated only within one mode and cache
combination, with separate intervals for each combination.
"""
import argparse
import hashlib
import itertools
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
KNOWN_COST_SOURCES = ("billed", "list_price")
SUCCESS = "succeeded"
SEED = 20251225
RESAMPLES = 2000
VERSION_ROLES = ("historical", "baseline", "current", "candidate")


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
        duration = row["duration_ms"]
        if isinstance(duration, bool) or not isinstance(duration, (int, float)):
            raise ValueError(f"row {index} has non-numeric duration_ms")
        if not math.isfinite(duration):
            raise ValueError(f"row {index} has non-finite duration_ms")
        if duration < 0:
            raise ValueError(f"row {index} has negative duration_ms")
        if row.get("cost_source", "unknown") not in COST_SOURCES:
            raise ValueError(f"row {index} has unknown cost_source {row.get('cost_source')!r}")
    _reject_duplicate_pairs(rows)


def _pair_identity(row):
    """Identity of one paired attempt slot: one version, one pair, one group."""
    return (row["version"], row["mode"], row["scenario"], row["cache"], row["pair_id"])


def _reject_duplicate_pairs(rows):
    """Reject two rows claiming the same version and pair slot."""
    seen = {}
    for index, row in enumerate(rows):
        identity = _pair_identity(row)
        if identity in seen:
            raise ValueError(f"row {index} duplicates pair {row['pair_id']!r} of version "
                             f"{row['version']!r} already used by row {seen[identity]}")
        seen[identity] = index


def _ordered_versions(rows):
    """Version labels ordered by role, oldest role first."""
    versions = sorted({row["version"] for row in rows})
    return sorted(versions, key=lambda version: (VERSION_ROLES.index(version)
                                                  if version in VERSION_ROLES
                                                  else len(VERSION_ROLES), version))


def _default_pair(versions):
    """Preferred (baseline, candidate) labels for a two-version set."""
    if set(versions).difference(VERSION_ROLES):
        raise ValueError("use role labels or specify --baseline for opaque versions")
    return versions[0], versions[1]


def _pick_versions(rows, baseline=None, candidate=None):
    """Return the (baseline, candidate) labels used for the paired comparison."""
    versions = _ordered_versions(rows)
    if candidate is not None:
        if baseline == candidate:
            raise ValueError("baseline and candidate must be different")
        if candidate not in versions:
            raise ValueError(f"unknown candidate version {candidate}, have {versions}")
        others = [version for version in versions if version != candidate]
        if not others:
            raise ValueError(f"need two versions to compare, have {versions}")
        if baseline is None:
            # The role just before the candidate is its direct predecessor.
            baseline = others[-1]
        elif baseline not in versions:
            raise ValueError(f"unknown baseline version {baseline}, have {versions}")
        return baseline, candidate
    if baseline is not None:
        if baseline not in versions:
            raise ValueError(f"unknown baseline version {baseline}, have {versions}")
        others = [version for version in versions if version != baseline]
        if not others:
            raise ValueError(f"need two versions to compare, have {versions}")
        return baseline, others[0]
    if len(versions) != 2:
        raise ValueError(f"expected exactly two versions, got {versions}; name a "
                         "candidate version or score every pair")
    return _default_pair(versions)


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


RAW_SUM_FIELDS = ("input_tokens", "output_tokens", "cached_tokens",
                  "db_bytes", "wal_bytes", "index_bytes", "log_bytes")
RAW_MAX_FIELDS = ("peak_rss_bytes",)


def _cost_metrics(rows):
    """Fee totals; rows with an unknown fee source make the total unusable."""
    by_source = {}
    for row in rows:
        source = row.get("cost_source", "unknown")
        amount = row.get("cost_usd") or 0.0
        by_source[source] = by_source.get(source, 0.0) + float(amount)
    known = sum(amount for source, amount in by_source.items()
                if source in KNOWN_COST_SOURCES)
    unknown_rows = sum(1 for row in rows if row.get("cost_source", "unknown") == "unknown")
    return dict(cost_usd=None if unknown_rows else known,
                known_cost_usd=known,
                unknown_cost_attempts=unknown_rows,
                cost_sources=sorted(by_source),
                cost_usd_by_source=by_source)


def _raw_metrics(rows):
    totals = {field: sum(row.get(field, 0) for row in rows) for field in RAW_SUM_FIELDS}
    totals.update({field: max((row.get(field, 0) for row in rows), default=0)
                    for field in RAW_MAX_FIELDS})
    totals.update(_cost_metrics(rows))
    totals["retries"] = sum(row.get("retries", 0) for row in rows)
    return totals


def _version_summary(rows, version):
    """Cost and duration totals for one version, failures included."""
    subset = [row for row in rows if row["version"] == version]
    successes = [row for row in subset if _status_ok(row)]
    failures = [row for row in subset if not _status_ok(row)]
    cost = _cost_metrics(subset)
    total_duration = sum(row["duration_ms"] for row in subset)
    return dict(
        attempts=len(subset),
        successes=len(successes),
        failures=len(failures),
        success_rate=(len(successes) / len(subset)) if subset else None,
        total_duration_ms=total_duration,
        success_duration_ms=sum(row["duration_ms"] for row in successes),
        failure_duration_ms=sum(row["duration_ms"] for row in failures),
        duration_p50_ms=quantile([row["duration_ms"] for row in successes], 50),
        duration_p95_ms=quantile([row["duration_ms"] for row in successes], 95),
        duration_per_success_ms=(total_duration / len(successes)) if successes else None,
        cost_usd=cost["cost_usd"],
        known_cost_usd=cost["known_cost_usd"],
        unknown_cost_attempts=cost["unknown_cost_attempts"],
        cost_sources=cost["cost_sources"],
        cost_per_success_usd=(cost["cost_usd"] / len(successes)
                              if cost["cost_usd"] is not None and successes else None),
    )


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
        unsound=[],
        total_duration_ms=sum(row["duration_ms"] for row in rows),
        failure_duration_ms=sum(row["duration_ms"] for row in rows if not _status_ok(row)),
        per_version=_version_summaries(rows),
        raw=_raw_metrics(rows),
    ), successful


def _version_summaries(rows):
    return {version: _version_summary(rows, version)
            for version in _ordered_versions(rows)}


def _subset_groups(rows):
    """Split rows into the mode/scenario/cache groups used for pairing."""
    groups = {}
    for row in rows:
        groups.setdefault(_group_key(row), []).append(row)
    return groups


def _subset_summary(rows, baseline, candidate):
    per_group = {}
    for key, group_rows in sorted(_subset_groups(rows).items()):
        summary, _ = _group_summary(group_rows, baseline, candidate)
        per_group[key] = summary
    return per_group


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


def _assess(rows, baseline, candidate, per_group):
    """Soundness gates shared by the overall report, the breakdowns and groups.

    Returns the speedup allowed by the gates, the reasons it is withheld and
    the pair identifiers that never got both versions.
    """
    unsound = []
    missing_pairs = sorted({pair for summary in per_group.values()
                            for pair in summary["missing_pairs"]})
    if missing_pairs:
        unsound.append("missing_pairs")
    for key in sorted(per_group):
        if not per_group[key]["successful_pairs"]:
            unsound.append(f"no_successful_pair:{key}")
    base_rate = successes_of(rows, baseline)
    cand_rate = successes_of(rows, candidate)
    if base_rate is not None and cand_rate is not None and cand_rate < base_rate:
        unsound.append("success_rate_dropped")
    for summary in per_group.values():
        for reason in summary["unsound"]:
            if reason not in unsound:
                unsound.append(reason)
    if len({row["mode"] for row in rows}) > 1:
        unsound.append("mixed_modes")
    if len({row["cache"] for row in rows}) > 1:
        unsound.append("mixed_caches")
    speedup = None
    if not unsound:
        speedup = _equal_weight_speedup(per_group)
    return speedup, unsound, missing_pairs


def _gate(groups, per_group, rows, baseline, candidate):
    """Apply the shared gates to each group and to the level as a whole."""
    for key in sorted(per_group):
        _, group_unsound, _ = _assess(groups[key], baseline, candidate,
                                      {key: per_group[key]})
        per_group[key]["unsound"] = group_unsound
        if group_unsound:
            per_group[key]["speedup"] = None
    return _assess(rows, baseline, candidate, per_group)


def _breakdown(rows, baseline, candidate):
    """Per-key breakdown; the same soundness gates apply as at the top level."""
    groups = _subset_groups(rows)
    per_group = _subset_summary(rows, baseline, candidate)
    speedup, unsound, missing_pairs = _gate(groups, per_group, rows, baseline, candidate)
    difference = None
    difference_ci = None
    ci = None
    if speedup is not None:
        paired_groups = []
        for key in sorted(groups):
            _, _, successful = _pair_group(groups[key], baseline, candidate)
            paired_groups.append(([value[baseline]["duration_ms"]
                                   for value in successful.values()],
                                  [value[candidate]["duration_ms"]
                                   for value in successful.values()]))
        difference = _equal_weight_difference(per_group)
        interval = bootstrap_speedup(paired_groups)
        if interval is not None:
            low, high = interval
            ci = (min(low, speedup), max(high, speedup))
        diff_interval = bootstrap_difference(paired_groups)
        if diff_interval is not None:
            difference_ci = diff_interval

    return dict(speedup=speedup, speedup_ci95=ci,
                duration_difference_ms=difference, duration_difference_ci95=difference_ci,
                unsound=unsound, missing_pairs=missing_pairs,
                groups=per_group,
                success_rate=(sum(1 for row in rows if _status_ok(row)) / len(rows)
                              if rows else None),
                per_version=_version_summaries(rows))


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


def _empty_summary(baseline=None, candidate=None):
    return dict(baseline=baseline, candidate=candidate, attempts=0, successes=0,
                failures=0, success_rate=None, speedup=None, speedup_ci95=None,
                duration_difference_ms=None, duration_difference_ci95=None,
                unsound=["no_rows"], scenarios={}, by_mode={}, by_cache={},
                missing_pairs=[], per_version={}, success_rate_by_version={},
                total_duration_ms=0, failure_duration_ms=0)


def summarize(rows, baseline=None, candidate=None):
    """Summarize paired attempts grouped by mode, scenario and cache group."""
    rows = list(rows)
    _validate(rows)
    if not rows:
        return _empty_summary(baseline, candidate)
    baseline, candidate = _pick_versions(rows, baseline, candidate)
    rows = [row for row in rows if row["version"] in (baseline, candidate)]
    # Each subset contains all scenarios for its mode/cache combinations.
    # Reuse identical subsets so each paired bootstrap runs only once.
    reports = {}

    def breakdown(subset):
        key = frozenset((row["mode"], row["cache"]) for row in subset)
        if key not in reports:
            reports[key] = _breakdown(subset, baseline, candidate)
        return reports[key]

    def cache_breakdowns(subset):
        return {cache: breakdown([row for row in subset if row["cache"] == cache])
                for cache in sorted({row["cache"] for row in subset})}

    by_mode = {}
    for mode in sorted({row["mode"] for row in rows}):
        subset = [row for row in rows if row["mode"] == mode]
        by_mode[mode] = dict(breakdown(subset))
        if len({row["cache"] for row in subset}) > 1:
            by_mode[mode]["by_cache"] = cache_breakdowns(subset)

    overall = dict(breakdown(rows))
    attempts = len(rows)
    successes = sum(1 for row in rows if _status_ok(row))
    overall["scenarios"] = overall.pop("groups")
    return dict(overall, baseline=baseline, candidate=candidate, attempts=attempts,
                successes=successes, failures=attempts - successes,
                total_duration_ms=sum(row["duration_ms"] for row in rows),
                failure_duration_ms=sum(row["duration_ms"] for row in rows
                                        if not _status_ok(row)),
                success_rate_by_version={version: summary["success_rate"]
                                         for version, summary in overall["per_version"].items()},
                by_mode=by_mode, by_cache=cache_breakdowns(rows))


def summarize_all(rows):
    """Score every version pair present, so three versions compare pairwise."""
    rows = list(rows)
    _validate(rows)
    versions = _ordered_versions(rows)
    if set(versions).difference(VERSION_ROLES):
        raise ValueError("pairwise scoring requires role labels (historical, current, candidate) or explicit --baseline and --candidate for one pair")
    comparisons = {}
    for base, cand in itertools.combinations(versions, 2):
        comparisons[f"{base}->{cand}"] = summarize(rows, baseline=base, candidate=cand)
    return dict(versions=versions, comparisons=comparisons)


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
    parser.add_argument("--candidate", help="candidate version label (default: inferred)")
    parser.add_argument("--pairwise", action="store_true",
                        help="score every version pair present in the rows")
    args = parser.parse_args()
    try:
        rows = load_rows(args.rows)
        versions = _ordered_versions(rows)
        if args.pairwise or (len(versions) > 2 and args.candidate is None):
            if args.candidate is not None or args.baseline is not None:
                parser.error("select one pair with --baseline and --candidate without --pairwise")
            report = summarize_all(rows)
        else:
            report = summarize(rows, baseline=args.baseline, candidate=args.candidate)
    except ValueError as error:
        parser.error(str(error))
    report["environment"] = record_environment(args.root)
    text = json.dumps(report, ensure_ascii=False, indent=2)
    print(text)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text + "\n")


if __name__ == "__main__":
    main()
