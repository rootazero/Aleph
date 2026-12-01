#!/usr/bin/env bash
# Install a just-built graph or skills companion next to the development server.
set -euo pipefail

case "${1:-}" in debug|release) profile="$1" ;; *) exit 2 ;; esac
case "${2:-graph}" in graph|skills) provider="${2:-graph}" ;; *) exit 2 ;; esac
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/install.sh"
case "$(uname -s)" in
    Darwin) os=macos; suffix='' ;;
    Linux) os=linux; suffix='' ;;
    MINGW*|MSYS*|CYGWIN*) os=windows; suffix=.exe ;;
    *) install_fail 'unsupported provider platform' ;;
esac
case "$(uname -m)" in
    arm64|aarch64) arch=aarch64 ;;
    x86_64|amd64) arch=x86_64 ;;
    *) install_fail 'unsupported provider architecture' ;;
esac

target="$(cargo metadata --manifest-path "$root/Cargo.toml" --format-version 1 --no-deps |
    node -e 'let s="";process.stdin.on("data",c=>s+=c).on("end",()=>process.stdout.write(JSON.parse(s).target_directory))')"
dest="$target/$profile"
binary="$dest/aleph-$provider-provider$suffix"
protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-$provider-provider-ipc/src/lib.rs")"
checksum="$(sha256_file "$binary")"
work="$(mktemp -d "$dest/.$provider-provider.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
stage_provider "$dest" "$work" "$binary" "$os-$arch" "dev-$checksum" "$protocol" "$checksum" "$provider" development
select_provider "$dest" "$work" "$provider"
