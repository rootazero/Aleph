#!/usr/bin/env bash
# Install a just-built companion next to the development server.
set -euo pipefail

case "${1:-}" in debug|release) profile="$1" ;; *) exit 2 ;; esac
case "${2:-}" in graph|sandbox|a2a|voice) kind="$2" ;; *) exit 2 ;; esac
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
executable="aleph-$kind-provider$suffix"
binary="$dest/$executable"
work="$(mktemp -d "$dest/.$kind-provider.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
checksum="$(sha256_file "$binary")"

case "$kind" in
    graph|sandbox)
        protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-$kind-provider-ipc/src/lib.rs")"
        revision="dev-$checksum"
        stage_provider "$dest" "$work" "$binary" "$os-$arch" "$revision" "$protocol" "$checksum" "$kind" development
        select_provider "$dest" "$work" "$kind"
        ;;
    a2a|voice)
        revision="$(tr -d '[:space:]' < "$root/VERSION")"
        case "$kind" in
            a2a) protocol="$(sed -n 's/^pub const A2A_PROVIDER_PROTOCOL: u16 = \([0-9][0-9]*\);$/\1/p' "$root/shared/protocol/src/a2a_provider.rs")" ;;
            voice) protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-voice-provider-ipc/src/lib.rs")" ;;
        esac
        staged="$work/install"
        mkdir -m 755 "$staged"
        stage_provider "$staged" "$work" "$binary" "$os-$arch" "$revision" "$protocol" "$checksum" "$kind"
        # Rebuilds of the same local release can change bytes. Publish each verified
        # file atomically. The runtime rejects a transient digest mismatch.
        installed="$dest/aleph-providers/$kind/$revision"
        for dir in "$dest" "$dest/aleph-providers" "$dest/aleph-providers/$kind" "$installed"; do
            [[ -e $dir || -L $dir ]] || mkdir -m 755 "$dir"
            check_install_entry "$dir" directory
        done
        for file in "$executable" manifest.json; do
            [[ ! -e "$installed/$file" && ! -L "$installed/$file" ]] || check_install_entry "$installed/$file" file
            mv -f "$staged/aleph-providers/$kind/$revision/$file" "$installed/$file"
        done
        if [[ $kind == voice ]]; then
            select_provider "$dest" "$work" voice
        fi
        ;;
esac
