#!/usr/bin/env bash
# Context-opening latency in the headless `nsh test` runner built with the
# Panel's Rust crate. The native dev hosts cannot load `aleph/panel` under
# `nsh test --target`, so this is the only target that runs the real Panel.
# Usage: qa/panel_altitude/context_opening.sh
# Prints median / p95 / min / max over 30 samples after 5 warmups.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
tests="$root/interfaces/panel/App.test.tsx"
backup="$(mktemp)"
cp "$tests" "$backup"
trap 'cp "$backup" "$tests"; rm -f "$backup"' EXIT
cat "$root/qa/panel_altitude/context_opening.snippet.tsx" >> "$tests"
cd "$root/interfaces"
output="$(nsh test panel/App.test.tsx --filter "BENCH context opening" 2>&1)" || { echo "$output" | tail -20; exit 1; }
echo "$output" | grep -o 'CONTEXT_OPENING_MS .*' | python3 -c '
import json, math, statistics, sys
line = sys.stdin.read().strip()
if not line:
    sys.exit("no samples printed")
samples = sorted(json.loads(line.split(" ", 1)[1]))
p95 = samples[math.ceil(0.95 * len(samples)) - 1]
print(f"context_opening_samples {len(samples)}")
print(f"context_opening_median_ms {statistics.median(samples):.2f}")
print(f"context_opening_p95_ms {p95:.2f}")
print(f"context_opening_min_ms {samples[0]:.2f}")
print(f"context_opening_max_ms {samples[-1]:.2f}")
'
