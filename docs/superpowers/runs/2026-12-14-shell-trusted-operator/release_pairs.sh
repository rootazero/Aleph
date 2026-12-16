#!/usr/bin/env bash
# Run from the repository root with two release servers and one provider.
set -euo pipefail
if [[ $# -ne 4 || $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
  echo 'usage on macOS arm64: bash release_pairs.sh BASE_SERVER CANDIDATE_SERVER SANDBOX_PROVIDER NEW_OUT' >&2
  exit 2
fi
for binary in "$1" "$2" "$3"; do
  [[ -f $binary && -x $binary ]] || exit 2
done
source scripts/install.sh
out=$4
mkdir "$out"
root=$(mktemp -d "$HOME/.aleph-shell-pairs.XXXXXXXX")
trap 'rm -rf -- "${root:?}"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
protocol=$(awk '/^pub const PROTOCOL_VERSION: u16 =/ {gsub(/;/,"",$6);print $6}' crates/aleph-sandbox-provider-ipc/src/lib.rs)
provider_sha=$(sha256_file "$3")
revision=$(tr -d '[:space:]' < VERSION)
[[ -n $protocol && -n $revision ]]
printf '%s\n' "base $(sha256_file "$1")" "candidate $(sha256_file "$2")" \
  "provider $provider_sha" "version $revision" "protocol $protocol" >"$out/builds.txt"
for side in base candidate; do
  dir="$root/$side/Test.app/Contents"
  work="$root/$side/work"
  mkdir -p "$dir/Resources" "$dir/MacOS" "$work"
  server=$1
  if [[ $side = candidate ]]; then server=$2; fi
  cp "$server" "$dir/MacOS/aleph-server"
  [[ $(sha256_file "$server") = $(sha256_file "$dir/MacOS/aleph-server") ]]
  stage_provider "$dir/Resources" "$work" "$3" macos-aarch64 "$revision" "$protocol" "$provider_sha" sandbox
  select_provider "$dir/Resources" "$work" sandbox
done
for mode in whole streaming input; do
  args=(compare --base "$root/base/Test.app/Contents/MacOS/aleph-server"
    --candidate "$root/candidate/Test.app/Contents/MacOS/aleph-server"
    --warmups 5 --count 30 --out "$out/$mode")
  case $mode in
    streaming) args+=(--streaming) ;;
    input) args+=(--measure-input) ;;
  esac
  /usr/bin/time -l python3 -B qa/sandbox/shell_interaction.py "${args[@]}" >"$out/$mode.log" 2>&1
done
