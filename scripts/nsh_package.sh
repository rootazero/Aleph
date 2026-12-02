#!/usr/bin/env bash
# Packages the desktop app with the nsh toolchain, then adds the bundled
# aleph-server and its terminal, webhook, graph, and Skills companions.
#
#   scripts/nsh_package.sh --target <macos|windows|linux> --out <dir>
#                          [--server <path> --provider <path> --webhook-provider <path> --graph-provider <path> --browser-provider <path> --skills-provider <path>] [--bridge <path>]
#
# Output: `nsh package`'s app (<dir>/Aleph.app on macOS, <dir>/Aleph/ on
# Windows and Linux) with aleph-server beside the app's executable (on macOS
# also AlephBridge, which aleph-server looks for beside itself), and the
# release archive <dir>/Aleph-<version>-<os>-<arch>.{tar.gz|zip}. On macOS
# the helpers and then the app are signed again (ad hoc), keeping the app's
# entitlements; without that the bundle no longer verifies and the updater
# refuses to install it. `--server` and `--bridge` use prebuilt binaries
# instead of building them. A prebuilt server requires all matching providers.
set -euo pipefail

usage() {
    echo "usage: $0 --target <macos|windows|linux> --out <dir> [--server <path> --provider <path> --webhook-provider <path> --graph-provider <path> --browser-provider <path> --skills-provider <path>] [--bridge <path>]" >&2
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
browser_provider=""
skills_provider=""
bridge=""
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target="${2:-}"; shift 2 || usage ;;
        --out) out="${2:-}"; shift 2 || usage ;;
        --server) server="${2:-}"; shift 2 || usage ;;
        --webhook-provider) webhook_provider="${2:-}"; shift 2 || usage ;;
        --graph-provider) graph_provider="${2:-}"; shift 2 || usage ;;
        --browser-provider) browser_provider="${2:-}"; shift 2 || usage ;;
        --skills-provider) skills_provider="${2:-}"; shift 2 || usage ;;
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
if [[ -n "$server" || -n "$provider" || -n "$webhook_provider" || -n "$graph_provider" || -n "$browser_provider" || -n "$skills_provider" ]]; then
    [[ -n "$server" && -n "$provider" && -n "$webhook_provider" && -n "$graph_provider" && -n "$browser_provider" && -n "$skills_provider" ]] || usage
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/install.sh"
source "$root/scripts/build_release_binaries.sh"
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
browser_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-browser-provider-ipc/src/lib.rs")"
skills_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-skills-provider-ipc/src/lib.rs")"
if [ -z "$server" ]; then
    ALEPH_TERMINAL_PROVIDER_REVISION="$version" ALEPH_BROWSER_PROVIDER_REVISION="$version" \
        build_release_binaries "$target" --manifest-path "$root/Cargo.toml"
    # The workspace may build into a shared target directory; ask cargo
    # where. JSON escapes Windows backslashes, which Git Bash reads as `/`.
    target_dir="$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml" |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')"
    server="$(release_server_path "$target" "$target_dir/release/aleph-server$exe_suffix")"
    provider="$target_dir/release/aleph-terminal-provider$exe_suffix"
    webhook_provider="$target_dir/release/aleph-webhook-provider$exe_suffix"
    graph_provider="$target_dir/release/aleph-graph-provider$exe_suffix"
    browser_provider="$target_dir/release/aleph-browser-provider$exe_suffix"
    skills_provider="$target_dir/release/aleph-skills-provider$exe_suffix"
fi
[ -f "$server" ] || fail "aleph-server not found at $server"
[ -f "$provider" ] || fail "aleph-terminal-provider not found at $provider"
[ -f "$webhook_provider" ] || fail "aleph-webhook-provider not found at $webhook_provider"
[ -f "$graph_provider" ] || fail "aleph-graph-provider not found at $graph_provider"
[ -f "$browser_provider" ] || fail "aleph-browser-provider not found at $browser_provider"
[ -f "$skills_provider" ] || fail "aleph-skills-provider not found at $skills_provider"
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
    graph_provider="$work/aleph-graph-provider"
    codesign --force --sign - --identifier ai.aleph.graph-provider "$graph_provider"
    install -m 755 "$browser_provider" "$work/aleph-browser-provider"
    browser_provider="$work/aleph-browser-provider"
    codesign --force --sign - --identifier ai.aleph.browser-provider "$browser_provider"
    install -m 755 "$skills_provider" "$work/aleph-skills-provider"
    skills_provider="$work/aleph-skills-provider"
    codesign --force --sign - --identifier ai.aleph.skills-provider "$skills_provider"
fi
provider_hash="$(sha256_file "$provider")"
webhook_hash="$(sha256_file "$webhook_provider")"
graph_hash="$(sha256_file "$graph_provider")"
browser_hash="$(sha256_file "$browser_provider")"
skills_hash="$(sha256_file "$skills_provider")"
stage_provider "$provider_dir" "$work" "$provider" "$target-$arch" "$version" "$protocol" "$provider_hash" terminal
stage_provider "$provider_dir" "$work" "$webhook_provider" "$target-$arch" "$version" "$webhook_protocol" "$webhook_hash" webhook
stage_provider "$provider_dir" "$work" "$graph_provider" "$target-$arch" "$version" "$graph_protocol" "$graph_hash" graph
stage_provider "$provider_dir" "$work" "$browser_provider" "$target-$arch" "$version" "$browser_protocol" "$browser_hash" browser
stage_provider "$provider_dir" "$work" "$skills_provider" "$target-$arch" "$version" "$skills_protocol" "$skills_hash" skills
select_provider "$provider_dir" "$work" terminal
select_provider "$provider_dir" "$work" webhook
select_provider "$provider_dir" "$work" graph
select_provider "$provider_dir" "$work" browser
select_provider "$provider_dir" "$work" skills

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
