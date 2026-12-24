#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
if grep -En 'ladder_must_be_climbed_before_fail|render_persistence_hint|render_(run_summary|gather_notice|no_progress_notice|redundant_call_notice)|clear_failures\(' src/harness/agent/*.rs; then
  echo 'Harness must not prescribe recovery or release pending effects on unrelated success.' >&2
  exit 1
fi
if grep -En 'Tools are effectively|Your response should include|Either change|your approach now' src/thinker/nudges.rs; then
  echo 'Budget notices must describe the actual limit without prescribing a strategy.' >&2
  exit 1
fi
python3 -B qa/harness/admission.py
cargo clippy --locked -p aleph-harness-runtime --all-targets -- -D warnings
cargo test --locked -p aleph-harness-runtime
cargo test --locked -p aleph-subagents-provider --test harness_ports
bash qa/harness/package.sh
