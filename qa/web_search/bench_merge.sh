#!/usr/bin/env bash
# Compare the selected Git revision and the working tree's production merge.
set -euo pipefail

base=${1:?Usage: bench_merge.sh BASE_REVISION}
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
base=$(git rev-parse --verify "$base^{commit}")
mkdir -p .superpowers/search-capability
job=$(mktemp -d .superpowers/search-capability/merge-replay-XXXXXX)
mkdir "$job/src"
cat > "$job/Cargo.toml" <<'TOML'
[package]
name = "search-merge-probe"
version = "0.0.0"
edition = "2024"

[dependencies]
aleph-slot-api = { path = "../../../crates/aleph-slot-api" }
url = "=2.5.8"

[workspace]
TOML
cp qa/web_search/merge_probe.rs "$job/src/main.rs"
export CARGO_TARGET_DIR="$(cd "$job" && pwd)/target"

printf 'base=%s\nartifacts=%s\n' "$base" "$job"
rustc -Vv > "$job/toolchain.txt"
git show "$base:src/search/merge.rs" > "$job/before.rs"
cp src/search/merge.rs "$job/after.rs"

for label in before after; do
  cp "$job/$label.rs" "$job/src/merge.rs"
  cargo build --offline --release --manifest-path "$job/Cargo.toml"
  candidate="$job/target/release/search-merge-probe"
  if [[ -f "$candidate.exe" ]]; then candidate="$candidate.exe"; fi
  cp "$candidate" "$job/merge-$label${candidate##*search-merge-probe}"
done

for label in before after after before before after; do
  printf 'binary=%s\n' "$label"
  if [[ -f "$job/merge-$label.exe" ]]; then
    "$job/merge-$label.exe"
  else
    "$job/merge-$label"
  fi
done | tee "$job/paired.log"

mkdir -p "$job/src/bin"
cp qa/web_search/merge_differential.rs "$job/src/bin/merge_differential.rs"
cargo run --locked --offline --release --manifest-path "$job/Cargo.toml" \
  --bin merge_differential | tee "$job/differential.log"
