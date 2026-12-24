#!/usr/bin/env bash
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p "$CARGO_TARGET_DIR"
dir=$(mktemp -d "$CARGO_TARGET_DIR/harness-check.XXXXXX")
trap 'rm -rf "$dir"' EXIT
crate=aleph-harness-runtime
cargo package --locked --allow-dirty -p "$crate" --target-dir "$dir" --no-verify
mkdir -p "$dir/consumer/src" "$dir/runtime"
tar -xf "$dir/package/$crate-"*.crate -C "$dir/runtime" --strip-components=1
cp "$dir/runtime/examples/minimal.rs" "$dir/consumer/src/main.rs"
cd "$dir/consumer"
printf '%s\n' '[workspace]' '[package]' 'name="consumer"' 'version="0.0.0"' 'edition="2021"' '[dependencies]' 'aleph-harness-runtime={path="../runtime"}' 'tokio={version="1",features=["rt","macros"]}' > Cargo.toml
cargo tree --edges normal --prefix none --format '{p}' > dependencies.txt
if grep -Ei '^aleph' dependencies.txt | grep -v '^aleph-harness-runtime '; then
    exit 1
fi
cargo run --locked --quiet
