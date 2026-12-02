#!/usr/bin/env bash
# Packages the desktop app with the nsh toolchain, then adds aleph-server
# and the bundled Terminal, Webhook, Graph, and Sandbox providers.
#
#   scripts/nsh_package.sh --target <macos|windows|linux> --out <dir>
#                          [--server <path> --provider <path> --webhook-provider <path> --graph-provider <path> --sandbox-provider <path>]
#                          [--bridge <path>]
#
# Output: `nsh package`'s app (<dir>/Aleph.app on macOS, <dir>/Aleph/ on
# Windows and Linux) with aleph-server beside the app's executable (on macOS
# also AlephBridge, which aleph-server looks for beside itself), and the
# release archive <dir>/Aleph-<version>-<os>-<arch>.{tar.gz|zip}. On macOS
# the helpers and then the app are signed again (ad hoc), keeping the app's
# entitlements; without that the bundle no longer verifies and the updater
# refuses to install it. `--server` and `--bridge` use prebuilt binaries
# instead of building them. A prebuilt server requires all four providers.
set -euo pipefail

usage() {
    echo "usage: $0 --target <macos|windows|linux> --out <dir> [--server <path> --provider <path> --webhook-provider <path> --graph-provider <path> --sandbox-provider <path>] [--bridge <path>]" >&2
    exit 2
}

fail() {
    echo "nsh_package: $*" >&2
    exit 1
}

target=""
out=""
server=""
provider=""
webhook_provider=""
graph_provider=""
sandbox_provider=""
bridge=""
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target="${2:-}"; shift 2 || usage ;;
        --out) out="${2:-}"; shift 2 || usage ;;
        --server) server="${2:-}"; shift 2 || usage ;;
        --webhook-provider) webhook_provider="${2:-}"; shift 2 || usage ;;
        --graph-provider) graph_provider="${2:-}"; shift 2 || usage ;;
        --sandbox-provider) sandbox_provider="${2:-}"; shift 2 || usage ;;
        --provider) provider="${2:-}"; shift 2 || usage ;;
        --bridge) bridge="${2:-}"; shift 2 || usage ;;
        *) usage ;;
    esac
done
case "$target" in
    macos | windows | linux) ;;
    *) usage ;;
esac
[ -n "$out" ] || usage
if [[ -n "$server" || -n "$provider" || -n "$webhook_provider" || -n "$graph_provider" || -n "$sandbox_provider" ]]; then
    [[ -n "$server" && -n "$provider" && -n "$webhook_provider" && -n "$graph_provider" ]] || usage
    [ -n "$sandbox_provider" ] || fail 'aleph-sandbox-provider path is required with explicit artifacts'
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/install.sh"
app_dir="$root/desktop/nsh-shell"
name="Aleph"

# VERSION is the single source of the release version; nsh.json carries a
# copy because `nsh package` reads it from there.
version="$(tr -d '[:space:]' < "$root/VERSION")"
packaged_version="$(sed -n 's/^ *"version": *"\([^"]*\)".*/\1/p' "$app_dir/nsh.json")"
[ "$packaged_version" = "$version" ] ||
    fail "desktop/nsh-shell/nsh.json version '$packaged_version' differs from VERSION '$version'"

case "$(uname -m)" in
    arm64 | aarch64) arch="aarch64" ;;
    x86_64 | amd64) arch="x86_64" ;;
    *) fail "unsupported machine $(uname -m)" ;;
esac

exe_suffix=""
[ "$target" = "windows" ] && exe_suffix=".exe"

protocol="$(sed -n 's/^pub const TERMINAL_PROVIDER_PROTOCOL: u16 = \([0-9][0-9]*\);$/\1/p' "$root/shared/protocol/src/terminal_provider.rs")"

webhook_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-webhook-provider-ipc/src/lib.rs")"
graph_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-graph-provider-ipc/src/lib.rs")"
sandbox_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-sandbox-provider-ipc/src/lib.rs")"
if [ -z "$server" ]; then
    ALEPH_TERMINAL_PROVIDER_REVISION="$version" cargo build --locked --release \
        -p alephcore -p aleph-terminal-provider -p aleph-webhook-provider -p aleph-graph-provider -p aleph-sandbox-provider \
        --bin aleph-server --bin aleph-terminal-provider --bin aleph-webhook-provider --bin aleph-graph-provider --bin aleph-sandbox-provider \
        --manifest-path "$root/Cargo.toml"
    # The workspace may build into a shared target directory; ask cargo
    # where. JSON escapes Windows backslashes, which Git Bash reads as `/`.
    target_dir="$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml" |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')"
    server="$target_dir/release/aleph-server$exe_suffix"
    provider="$target_dir/release/aleph-terminal-provider$exe_suffix"
    webhook_provider="$target_dir/release/aleph-webhook-provider$exe_suffix"
    graph_provider="$target_dir/release/aleph-graph-provider$exe_suffix"
    sandbox_provider="$target_dir/release/aleph-sandbox-provider$exe_suffix"
fi
[ -f "$server" ] || fail "aleph-server not found at $server"
[ -f "$provider" ] || fail "aleph-terminal-provider not found at $provider"
[ -f "$webhook_provider" ] || fail "aleph-webhook-provider not found at $webhook_provider"
[ -f "$graph_provider" ] || fail "aleph-graph-provider not found at $graph_provider"
[ -f "$sandbox_provider" ] || fail "aleph-sandbox-provider not found at $sandbox_provider"
if [ "$target" = "macos" ]; then
    if [ -z "$bridge" ]; then
        (cd "$root/desktop/macos/bridge" && swift build -c release --product AlephBridge)
        bridge="$root/desktop/macos/bridge/.build/release/AlephBridge"
    fi
    [ -f "$bridge" ] || fail "AlephBridge not found at $bridge"
fi

mkdir -p "$out"
out="$(cd "$out" && pwd)"
(cd "$app_dir" && nsh package --target "$target" -o "$out")

app="$out/$name"
if [ "$target" = macos ]; then
    app+=.app
    # Bundle metadata and revision selectors are resources. MacOS/ is
    # reserved for nested code and rejects the extensionless selectors.
    provider_dir="$app/Contents/Resources"
else
    provider_dir="$app"
fi
work="$(mktemp -d "$out/.aleph-package.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
if [ "$target" = macos ]; then
    # Digest the nested executable after signing. Seal the outer bundle only
    # after the manifest, selector and all nested executables are final.
    install -m 755 "$provider" "$work/aleph-terminal-provider"
    provider="$work/aleph-terminal-provider"
    codesign --force --sign - --identifier ai.aleph.terminal-provider "$provider"
    install -m 755 "$webhook_provider" "$work/aleph-webhook-provider"
    webhook_provider="$work/aleph-webhook-provider"
    codesign --force --sign - --identifier ai.aleph.webhook-provider "$webhook_provider"
    install -m 755 "$graph_provider" "$work/aleph-graph-provider"
    graph_provider="$work/aleph-graph-provider"
    codesign --force --sign - --identifier ai.aleph.graph-provider "$graph_provider"
    install -m 755 "$sandbox_provider" "$work/aleph-sandbox-provider"
    sandbox_provider="$work/aleph-sandbox-provider"
    codesign --force --sign - --identifier ai.aleph.sandbox-provider "$sandbox_provider"
fi
provider_hash="$(sha256_file "$provider")"
webhook_hash="$(sha256_file "$webhook_provider")"
graph_hash="$(sha256_file "$graph_provider")"
sandbox_hash="$(sha256_file "$sandbox_provider")"
stage_provider "$provider_dir" "$work" "$provider" "$target-$arch" "$version" "$protocol" "$provider_hash" terminal
stage_provider "$provider_dir" "$work" "$webhook_provider" "$target-$arch" "$version" "$webhook_protocol" "$webhook_hash" webhook
stage_provider "$provider_dir" "$work" "$graph_provider" "$target-$arch" "$version" "$graph_protocol" "$graph_hash" graph
stage_provider "$provider_dir" "$work" "$sandbox_provider" "$target-$arch" "$version" "$sandbox_protocol" "$sandbox_hash" sandbox
select_provider "$provider_dir" "$work" terminal
select_provider "$provider_dir" "$work" webhook
select_provider "$provider_dir" "$work" graph
select_provider "$provider_dir" "$work" sandbox

case "$target" in
    macos)
        install -m 755 "$server" "$app/Contents/MacOS/aleph-server"
        install -m 755 "$bridge" "$app/Contents/MacOS/AlephBridge"
        codesign --force --sign - --identifier ai.aleph.server "$app/Contents/MacOS/aleph-server"
        codesign --force --sign - --identifier ai.aleph.bridge "$app/Contents/MacOS/AlephBridge"
        codesign --force --sign - \
            --preserve-metadata=entitlements,requirements,flags,runtime "$app"
        codesign --verify --deep --strict "$app"
        release="$out/$name-$version-macos-$arch.tar.gz"
        rm -f "$release"
        # COPYFILE_DISABLE keeps out the AppleDouble files (`._*`) the
        # signature does not cover.
        COPYFILE_DISABLE=1 tar -czf "$release" -C "$out" "$name.app"
        ;;
    linux)
        install -m 755 "$server" "$out/$name/aleph-server"
        # nsh's own archive predates the server; only the release one ships.
        rm -f "$out/$name.tar.gz"
        release="$out/$name-$version-linux-$arch.tar.gz"
        rm -f "$release"
        tar -czf "$release" -C "$out" "$name"
        ;;
    windows)
        # The server sits at the package root: the updater swaps root
        # entries and cannot rename a directory holding a running program.
        cp "$server" "$out/$name/aleph-server.exe"
        rm -f "$out/$name.zip"
        release="$out/$name-$version-windows-$arch.zip"
        rm -f "$release"
        # Windows' own tar (bsdtar) writes zip by the suffix, with `/`
        # separators and the directory as the root entry, as nsh does.
        (cd "$out" && "${SYSTEMROOT:-C:/Windows}/System32/tar.exe" -a -cf "$(basename "$release")" "$name")
        # `nsh package` compiles the installer before the server is added;
        # compile it again from the same script, or drop the stale one.
        if [ -f "$out/$name-setup.exe" ]; then
            iscc="$(command -v ISCC.exe || command -v iscc || true)"
            for base in "$(printenv 'ProgramFiles(x86)' || true)" "${ProgramFiles:-}" "${LOCALAPPDATA:-}"; do
                [ -n "$iscc" ] && break
                for candidate in "$base/Inno Setup 6/ISCC.exe" "$base/Programs/Inno Setup 6/ISCC.exe"; do
                    [ -n "$base" ] && [ -f "$candidate" ] && iscc="$candidate" && break
                done
            done
            rm -f "$out/$name-setup.exe"
            if [ -n "$iscc" ]; then
                installer_dir="$(cygpath -w "$out")"
                (cd "$out" && MSYS2_ARG_CONV_EXCL=/O "$iscc" "/O$installer_dir" "$name.iss")
                [ -s "$out/$name-setup.exe" ] || fail "Inno Setup did not write $name-setup.exe"
            else
                echo "nsh_package: removed the installer built without aleph-server or its providers (Inno Setup not found)" >&2
            fi
        fi
        ;;
esac

echo "packaged $release"
