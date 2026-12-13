#!/usr/bin/env bash
# Run the ignored Core-to-jq test with installed provider discovery and cgroup delegation.
set -euo pipefail
if [[ $# != 2 ]]; then
    echo 'usage: paired_jsonl_linux.sh STAGED_SERVER CORE_TEST_BINARY' >&2
    exit 2
fi
server=$(realpath -e -- "$1")
root=$(dirname -- "$server")
if [[ ! -x "$server" || ! -f "$2" || ! -x "$2" || ! -f "$root/aleph-providers/sandbox/default-revision" ]]; then
    echo 'expected an executable Core test and a server staged with its sandbox provider' >&2
    exit 2
fi
# The launcher resolves the installed provider relative to current_exe().
umask 077
runner=$(mktemp "$root/paired-jsonl.XXXXXXXX")
trap 'rm -f -- "$runner"' EXIT
cp -- "$2" "$runner"
chmod 700 "$runner"
case_name=gateway::server::connection::rpc::tests::paired_shell_approval_reaches_fixed_consumer
output=$(systemd-run --user --wait --pipe --collect -p Delegate=yes -p DelegateSubgroup=supervisor \
    -p RuntimeMaxSec=60s --working-directory="$root" --setenv=RUST_MIN_STACK=134217728 \
    --setenv="ALEPH_TEST_FIXED_JSONL_SERVER=$server" "$runner" --ignored --exact "$case_name" --color never) || {
    status=$?
    printf '%s\n' "$output" >&2
    exit "$status"
}
printf '%s\n' "$output"
grep -Fxq "test $case_name ... ok" <<<"$output"
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' <<<"$output"
