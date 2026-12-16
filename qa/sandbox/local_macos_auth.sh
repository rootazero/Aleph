#!/usr/bin/env bash
# Run from the task worktree. The default never requests user interaction.
set -euo pipefail
[[ $(uname -s) == Darwin && $# -ge 3 && $# -le 4 ]] || {
    echo 'usage: local_macos_auth.sh SERVER COMPUTER_USE_PROVIDER BRIDGE [--authorize-once]' >&2
    exit 2
}
[[ $# == 3 || $4 == --authorize-once ]] || exit 2
server=$1
provider=$2
helper=$3
repo=$(cd "$(dirname "$0")/../.." && pwd)
source "$repo/scripts/install.sh"
for binary in "$server" "$provider" "$helper"; do
    [[ -f "$binary" && -x "$binary" ]] || exit 2
    codesign --verify --strict "$binary"
done
umask 077
work=$(mktemp -d "$HOME/Library/Caches/aleph-local-key.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -m 700 "$work/bin" "$work/home" "$work/stage"
install -m 755 "$server" "$work/bin/aleph-server"
cmp "$server" "$work/bin/aleph-server"
server="$work/bin/aleph-server"
export HOME="$work/home" ALEPH_HOME="$work/home/.aleph"
"$server" local-shell-auth --help | grep -F -- '--authorize-once'
python3 -I - "$server" <<'PY'
import fcntl
import os
from pathlib import Path
import subprocess
import sys


def expect_error(expected):
    run = subprocess.run([sys.argv[1], 'local-shell-auth'], capture_output=True, timeout=65)
    if run.returncode != 1 or expected not in run.stderr or b'verified and retired' in run.stdout:
        raise SystemExit(f'unexpected exit {run.returncode} while checking {expected!r}')


data = Path(os.environ['ALEPH_HOME']) / 'data'
data.mkdir(parents=True)
with (data / 'aleph.lock').open('xb') as handle:
    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    expect_error(b'Stop the active Gateway')
expect_error(b'Computer Use Provider unavailable')
print('PASS instance contention and missing provider')
PY
arch=$(uname -m)
[[ $arch != arm64 ]] || arch=aarch64
protocol=$(awk '/^pub const COMPUTER_USE_PROVIDER_PROTOCOL: u16 = /{gsub(/;/,"",$NF);print $NF}' "$repo/desktop/shared/src/computer_use_ipc.rs")
stage_provider "$work/bin" "$work/stage" "$provider" "macos-$arch" "$(head -n 1 "$repo/VERSION")" "$protocol" "$(sha256_file "$provider")" computer-use "$helper"
select_provider "$work/bin" "$work/stage" computer-use
status=0
"$server" local-shell-auth >"$work/check.out" 2>"$work/check.err" || status=$?
if [[ $status != 1 ]] || ! grep -Fq 'Local enrollment refused (KeyUnavailable)' "$work/check.err" || grep -Fq 'verified and retired' "$work/check.out"; then
    grep '^Error:' "$work/check.err" | cut -c1-220 >&2 || true
    echo "Unexpected noninteractive result (exit $status)" >&2
    exit 1
fi
echo 'PASS live provider and noninteractive enrollment rejection'
if [[ $# == 4 ]]; then
    "$server" local-shell-auth --authorize-once
fi
