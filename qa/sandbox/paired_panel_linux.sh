#!/usr/bin/env bash
# Run the Core consumer or both Panel orders with a fresh delegated cgroup per case.
set -euo pipefail
umask 077
core=0
if [[ ${1:-} == --core ]]; then core=1; shift; fi
if [[ $# != 3 || $(uname -s) != Linux || $EUID == 0 ]]; then
    echo 'usage (non-root Linux): paired_panel_linux.sh [--core] STAGED_SERVER TEST_BINARY NEW_OUTPUT' >&2
    exit 2
fi
server=$(realpath -e -- "$1")
root=$(dirname -- "$server")
[[ -x "$server" && -f $2 && -x $2 && -f "$root/aleph-providers/sandbox/default-revision" ]]
mkdir -m 700 -- "$3"
out=$(realpath -e -- "$3")
runner=$(mktemp "$root/paired-panel.XXXXXXXX")
trap 'rm -f -- "$runner"' EXIT
cp -- "$2" "$runner"
chmod 700 "$runner"
cmp -- "$2" "$runner"
sha256sum "$runner" "$server" > "$out/pins"
case_name=paired_panel_queue_reaches_fixed_jq_after_once_approval
if ((core)); then case_name=gateway::server::connection::rpc::tests::paired_shell_approval_reaches_fixed_consumer; fi
"$runner" --list > "$out/all"
"$runner" --ignored --list > "$out/ignored"
for list in all ignored; do
    [[ $(grep -Fxc "$case_name: test" "$out/$list") == 1 ]]
done
mutations=(demote device disconnect permission policy-reload agent agent-replace session-tier archive workspace capability stop child-exit busy cancelled reactivate)
cases=(normal "${mutations[@]}" "${mutations[@]/#/eof-}")
failed=0
run_case() {
    local key=$1 label=$2 p="$out/$1-$2" status=0 accepted=0
    local -a args=()
    mkdir -m 700 -- "$p"
    mkdir -m 700 -- "$p"/{work,tmp,home,config,data,cache}
    case $label in
        consumer) args+=("ALEPH_TEST_FIXED_JSONL_SERVER=$server") ;;
        normal) ;;
        eof-*) args+=("ALEPH_TEST_SHELL_MUTATION=${label#eof-}" ALEPH_TEST_SHELL_REVOKE_EOF=1) ;;
        *) args+=("ALEPH_TEST_SHELL_MUTATION=$label") ;;
    esac
    systemd-run --user --wait --pipe --collect -p Delegate=yes -p DelegateSubgroup=supervisor \
        -p RuntimeMaxSec=60s --working-directory="$p/work" --setenv=RUST_MIN_STACK=134217728 \
        --setenv="HOME=$p/home" --setenv="TMPDIR=$p/tmp" --setenv="ALEPH_HOME=$p/home/.aleph" \
        --setenv="XDG_CONFIG_HOME=$p/config" --setenv="XDG_DATA_HOME=$p/data" --setenv="XDG_CACHE_HOME=$p/cache" \
        /usr/bin/env -u ALEPH_TEST_SHELL_MUTATION -u ALEPH_TEST_SHELL_REVOKE_EOF \
        "${args[@]}" "$runner" --ignored --exact "$case_name" --color never > "$p/result.log" 2>&1 || status=$?
    if [[ $status == 0 ]] && grep -Fxq "test $case_name ... ok" "$p/result.log" &&
        grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$p/result.log"; then
        accepted=1
    else
        failed=1
    fi
    printf '%s %s rc=%d exact_pass=%d\n' "$key" "$label" "$status" "$accepted" | tee -a "$out/index"
}
if ((core)); then
    for i in 1 2 3; do run_case "$i" consumer; done
else
    for label in "${cases[@]}"; do run_case forward "$label"; done
    for ((i=${#cases[@]}-1; i>=0; i--)); do run_case reverse "${cases[i]}"; done
fi
sha256sum --check "$out/pins"
exit "$failed"
