#!/bin/sh
set -eu
q=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
log=$(mktemp)
trap 'rm -f "$log"' EXIT
rc=0
"$PY" -B -m unittest discover -s "$q" -v > "$log" 2>&1 || rc=$?
cat "$log"
test "$rc" -eq 0
for case in crossed_rss mutated_frame independent_arrivals readonly_events reply_before_send_return inventory_mismatch gap_and_repeat retained_rows wrong_receipt oracle cross_round cycle cdf_step support noise_boundary arrival_joint blocked_stage control exclusions legacy_21 relocated forgeries
do
  grep -Eq "^test_$case .* \.\.\. ok$" "$log"
done
