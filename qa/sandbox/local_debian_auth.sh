#!/usr/bin/env bash
# Exercise the development build. No package, destination or command is configurable.
set -euo pipefail
[[ $(uname -sm) == 'Linux x86_64' && $EUID != 0 && $# -ge 2 && $# -le 3 ]] || exit 2
[[ $# == 2 || $3 == --authorize-once ]] || exit 2
repo=$(cd "$(dirname "$0")/../.." && pwd)
source "$repo/scripts/install.sh"
umask 077
work=$(mktemp -d "$HOME/.aleph-install-check.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/bin" "$work/stage"
server="$work/bin/aleph-server"
install -m 755 "$1" "$server"
cmp "$1" "$server"
"$server" local-shell-auth --help | grep -F -- '--authorize-once'
protocol=$(awk '/^pub const COMPUTER_USE_PROVIDER_PROTOCOL: u16 = /{gsub(/;/,"",$NF);print $NF}' "$repo/desktop/shared/src/computer_use_ipc.rs")
stage_provider "$work/bin" "$work/stage" "$2" linux-x86_64 "$(head -n 1 "$repo/VERSION")" "$protocol" "$(sha256_file "$2")" computer-use
select_provider "$work/bin" "$work/stage" computer-use
if [[ $# == 3 ]]; then
    cmp "$repo/qa/sandbox/org.aleph.local-install.policy" /usr/share/polkit-1/actions/org.aleph.local-install.policy
    "$server" local-shell-auth --authorize-once
else
    status=0
    ALEPH_HOME="$work/private" "$server" local-shell-auth >"$work/result" 2>"$work/error" || status=$?
    if [[ $status != 1 ]] || grep -Fq 'verified and retired' "$work/result"; then
        grep '^Error:' "$work/error" | cut -c1-220 >&2 || true
        echo "Unexpected non-desktop result (exit $status)" >&2
        exit 1
    fi
    if grep -Fq 'Local enrollment refused (NeedsOperator)' "$work/error"; then
        echo 'PASS real provider and rejection without a graphical operator'
    elif grep -Fq 'Local enrollment refused (AwaitingConsent)' "$work/error"; then
        echo 'PASS desktop and package checks, interaction required, no install'
    else
        grep '^Error:' "$work/error" | cut -c1-220 >&2 || true
        exit 1
    fi
fi
