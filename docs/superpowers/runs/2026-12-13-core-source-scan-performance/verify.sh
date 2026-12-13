#!/usr/bin/env bash
# Run in a clean macOS worktree. Keep each checkout's artifacts separate.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$PWD
e=$root/target/evidence
export CARGO_TARGET_DIR="$root/target/verification" CARGO_BUILD_JOBS=1
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256 CARGO_PROFILE_DEV_DEBUG=0
export PROPTEST_CASES=1024 PYTHONDONTWRITEBYTECODE=1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export ALEPH_TEST_SANDBOX_PROVIDER="$CARGO_TARGET_DIR/debug/aleph-sandbox-provider"
real_home=$HOME
mkdir -p "$e"
cargo build --locked -p aleph-sandbox-provider
for pkg in alephcore aleph-browser-provider; do
    cargo test --locked -p "$pkg" --lib --no-run --message-format=json >"$e/$pkg.jsonl"
    python3 - "$here" "$pkg" >"$e/$pkg.bin" <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from compare import binary
print(binary(Path.cwd(), sys.argv[2]))
PY
done
if [[ ${1:-} == --build-only ]]; then exit 0; fi
for mode in default serial provider exact; do
    HOME=$(mktemp -d "$real_home/.ac-XXXXXXXX")
    ALEPH_HOME=$(mktemp -d "$root/target/home-XXXXXXXX")
    export HOME ALEPH_HOME
    unset RUST_MIN_STACK
    pkg=core; args=(); work=$root; exe=$(<"$e/alephcore.bin")
    case $mode in
        serial) args=(--test-threads=1); export RUST_MIN_STACK=134217728 ;;
        provider) args=(--test-threads=1); export RUST_MIN_STACK=33554432
            pkg=provider; work=$root/crates/aleph-browser-provider; exe=$(<"$e/aleph-browser-provider.bin") ;;
        exact) python3 "$here/compare.py" --focused .; continue ;;
    esac
    log="$e/$pkg-$mode.log"
    (cd "$work" && "$exe" "${args[@]}") >"$log" 2>"$log.stderr"
    python3 scripts/check_core_regressions.py "$pkg" "$log" --platform macOS
done
