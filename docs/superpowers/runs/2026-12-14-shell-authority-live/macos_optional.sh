#!/usr/bin/env bash
# Run the Apple Silicon opt-in tests from the repository root. Never edit a real selector.
set -euo pipefail
if [[ $# -ne 4 || $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
    echo 'usage on macOS arm64: bash macos_optional.sh CORE_TEST SERVER SANDBOX_PROVIDER FEISHU_PROVIDER' >&2
    exit 2
fi
for path in "$@"; do
    [[ -f $path && -x $path && $path = /* ]] || { echo 'expected absolute executable paths' >&2; exit 2; }
done
source scripts/install.sh
root=$(mktemp -d "$HOME/.aleph-shell-optional.XXXXXXXX")
trap 'rm -rf -- "${root:?}"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mac="$root/Test.app/Contents/MacOS"
resources="$root/Test.app/Contents/Resources"
mkdir -p "$mac" "$resources" "$root/work" "$root/home"
stage_provider "$resources" "$root/work" "$4" macos-aarch64 26.9.1 4 "$(sha256_file "$4")" feishu
select_provider "$resources" "$root/work" feishu
cp "$2" "$mac/aleph-server"
[[ $(sha256_file "$2") = $(sha256_file "$mac/aleph-server") ]]
shasum -a 256 "$@"
export ALEPH_TEST_SANDBOX_PROVIDER="$3" RUST_MIN_STACK=134217728
run_group() {
    local test_binary=$1 filter=$2 count=$3
    shift 3
    "$test_binary" --ignored --list "$filter" "$@" | tee "$root/list"
    grep -Eq "^$count tests?, 0 benchmarks$" "$root/list"
    "$test_binary" --ignored --test-threads=1 "$filter" "$@" | tee "$root/result"
    grep -Fq "test result: ok. $count passed; 0 failed; 0 ignored;" "$root/result"
}
# Python uses the developer toolchain from the original user environment.
run_group "$1" seatbelt_live_tests 1
export HOME="$root/home" ALEPH_FEISHU_7A_SERVER="$mac/aleph-server"
# Exercise the newly installed companion before any other Feishu case can launch it.
run_group "$1" feishu_cold_prepared_child_reaps_and_abandoned_retirement_recovers 1
# The downgrade test needs an unstaged test executable and a staged server.
run_group "$1" feishu_ 5 --skip feishu_cold_prepared_child_reaps_and_abandoned_retirement_recovers
# The native workspace case resolves its provider relative to the test executable.
stage_provider "$resources" "$root/work" "$3" macos-aarch64 26.9.1 5 "$(sha256_file "$3")" sandbox
select_provider "$resources" "$root/work" sandbox
cp "$1" "$mac/core-test"
[[ $(sha256_file "$1") = $(sha256_file "$mac/core-test") ]]
run_group "$mac/core-test" sandbox:: 4
