"""Break down baseline/candidate matrix rows by cache, scenario and batch."""
import argparse
import json

import e2e


METRICS = (
    "duration_ms", "first_token_ms", "turn_ms", "tool_ms", "task_ms", "startup_ms",
    "tool_calls", "retries", "input_tokens", "output_tokens", "cached_tokens",
    "peak_rss_bytes", "db_delta_bytes", "wal_delta_bytes", "log_delta_bytes",
    "index_delta_bytes", "model_requests",
)


def describe(rows, baseline="baseline", candidate="candidate"):
    result = {"paired": e2e._breakdown(rows, baseline, candidate), "batches": {}}
    for batch in sorted({row["batch"] for row in rows}):
        subset = [row for row in rows if row["batch"] == batch]
        result["batches"][batch] = e2e._breakdown(subset, baseline, candidate)["speedup"]
    for version in (baseline, candidate):
        successes = [row for row in rows if row["version"] == version and e2e._status_ok(row)]
        result[version] = {}
        for key in METRICS:
            values = []
            for row in successes:
                value = row.get(key)
                if value is not None:
                    values.extend(value if isinstance(value, list) else [value])
            result[version][key] = [e2e.quantile(values, q) for q in (50, 95)] if values else None
    return result


def summarize(rows, baseline, candidate):
    roles = {baseline, candidate}
    if len(roles) != 2 or not roles <= {row["version"] for row in rows}:
        raise ValueError("choose two distinct versions present in the matrix")
    rows = [row for row in rows if row["version"] in roles]
    output = {}
    for cache in sorted({row["cache"] for row in rows}):
        group = [row for row in rows if row["cache"] == cache]
        scenarios = {}
        output[cache] = {"aggregate": describe(group, baseline, candidate), "scenarios": scenarios}
        for scenario in sorted({row["scenario"] for row in group}):
            subset = [row for row in group if row["scenario"] == scenario]
            scenarios[scenario] = describe(subset, baseline, candidate)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rows", help="matrix rows.jsonl without warmup rows")
    parser.add_argument("--baseline", default="baseline", choices=e2e.VERSION_ROLES)
    parser.add_argument("--candidate", default="candidate", choices=e2e.VERSION_ROLES)
    args = parser.parse_args()
    try:
        output = summarize(e2e.load_rows(args.rows), args.baseline, args.candidate)
    except ValueError as error:
        parser.error(str(error))
    print(json.dumps(output, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
