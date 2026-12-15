#!/usr/bin/env bash
# Packages the desktop app with the nsh toolchain, then adds the bundled
# aleph-server and its managed providers.
#
#   scripts/nsh_package.sh --target <macos|windows|linux> --out <dir>
#                          [--server <path> --provider <path> --computer-use-provider <path> --webhook-provider <path> --graph-provider <path> --a2a-provider <path> --feishu-provider <path> --browser-provider <path> --skills-provider <path> --subagents-provider <path> --sandbox-provider <path> --voice-provider <path> --mcp-provider <path>] [--bridge <path>] [--native-panel]
#
# Output: `nsh package`'s app (<dir>/Aleph.app on macOS, <dir>/Aleph/ on
# Windows and Linux) with aleph-server beside the app's executable (on macOS
# also AlephBridge, which aleph-server looks for beside itself), and the
# release archive <dir>/Aleph-<version>-<os>-<arch>.{tar.gz|zip}. On macOS
# the helpers and then the app are signed again (ad hoc by default, or
# --developer-id <certificate SHA-1> --provision-profile <path> for Developer ID).
# Only the signed app receives its private keychain entitlement. `--server` and `--bridge` use prebuilt binaries
# instead of building them. A prebuilt server requires all matching providers.
set -euo pipefail

usage() {
    echo "usage: $0 --target <macos|windows|linux> --out <dir> [--server <path> --provider <path> --computer-use-provider <path> --webhook-provider <path> --graph-provider <path> --a2a-provider <path> --feishu-provider <path> --browser-provider <path> --skills-provider <path> --subagents-provider <path> --sandbox-provider <path> --voice-provider <path> --mcp-provider <path>] [--bridge <path>] [--native-panel] [--developer-id <certificate SHA-1> --provision-profile <path>]" >&2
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
computer_use_provider=""
webhook_provider=""
graph_provider=""
a2a_provider=""
feishu_provider=""
browser_provider=""
skills_provider=""
subagents_provider=""
sandbox_provider=""
voice_provider=""
mcp_provider=""
bridge=""
native_panel=false
developer_id=""
profile=""
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target="${2:-}"; shift 2 || usage ;;
        --out) out="${2:-}"; shift 2 || usage ;;
        --server) server="${2:-}"; shift 2 || usage ;;
        --webhook-provider) webhook_provider="${2:-}"; shift 2 || usage ;;
        --graph-provider) graph_provider="${2:-}"; shift 2 || usage ;;
        --a2a-provider) a2a_provider="${2:-}"; shift 2 || usage ;;
        --feishu-provider) feishu_provider="${2:-}"; shift 2 || usage ;;
        --browser-provider) browser_provider="${2:-}"; shift 2 || usage ;;
        --voice-provider) voice_provider="${2:-}"; shift 2 || usage ;;
        --skills-provider) skills_provider="${2:-}"; shift 2 || usage ;;
        --subagents-provider) subagents_provider="${2:-}"; shift 2 || usage ;;
        --sandbox-provider) sandbox_provider="${2:-}"; shift 2 || usage ;;
        --mcp-provider) mcp_provider="${2:-}"; shift 2 || usage ;;
        --provider) provider="${2:-}"; shift 2 || usage ;;
        --computer-use-provider) computer_use_provider="${2:-}"; shift 2 || usage ;;
        --bridge) bridge="${2:-}"; shift 2 || usage ;;
        --native-panel) native_panel=true; shift ;;
        --provision-profile)
            [[ -z "$profile" && -n "${2:-}" ]] || fail 'expected one Developer ID Application profile'
            profile="$2"; shift 2 ;;
        --developer-id)
            [[ -z "$developer_id" && "${2:-}" =~ ^[0-9A-Fa-f]{40}$ ]] || fail 'expected one Developer ID Application certificate SHA-1'
            developer_id="$2"; shift 2 ;;
        *) usage ;;
    esac
done
case "$target" in
    macos | windows | linux) ;;
    *) usage ;;
esac
[ -n "$out" ] || usage
if [[ -n "$developer_id" || -n "$profile" ]]; then
    [[ -n "$developer_id" && -f "$profile" ]] || fail 'Developer ID Application signing requires a certificate and provisioning profile'
    [[ "$target" == macos && "$(uname -s)" == Darwin ]] || fail 'Developer ID Application requires a macOS build'
    /usr/bin/security find-identity -v -p codesigning |
        awk -v id="$developer_id" 'toupper($2) == toupper(id) && /"Developer ID Application: / { n++ } END { exit n != 1 }' ||
        fail 'expected one valid Developer ID Application identity'
fi

sign_macos() {
    local file="$1"
    shift
    if [[ -z "$developer_id" ]]; then
        codesign --force --sign - "$@" "$file"
        return
    fi
    codesign --force --sign "$developer_id" --timestamp --options runtime "$@" "$file"
    codesign --verify --strict -R="anchor apple generic and certificate leaf = H\"$developer_id\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists" "$file"
}
if [[ -n "$server" || -n "$provider" || -n "$computer_use_provider" || -n "$webhook_provider" || -n "$graph_provider" || -n "$a2a_provider" || -n "$feishu_provider" || -n "$browser_provider" || -n "$skills_provider" || -n "$subagents_provider" || -n "$sandbox_provider" || -n "$voice_provider" || -n "$mcp_provider" ]]; then
    [[ -n "$server" && -n "$provider" && -n "$computer_use_provider" && -n "$webhook_provider" && -n "$graph_provider" && -n "$a2a_provider" && -n "$feishu_provider" && -n "$browser_provider" && -n "$skills_provider" && -n "$subagents_provider" && -n "$voice_provider" && -n "$mcp_provider" ]] || usage
    [ -n "$sandbox_provider" ] || fail 'aleph-sandbox-provider path is required with explicit artifacts'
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
computer_use_protocol="$(sed -n 's/^pub const COMPUTER_USE_PROVIDER_PROTOCOL: u16 = \([0-9][0-9]*\);$/\1/p' "$root/desktop/shared/src/computer_use_ipc.rs")"

webhook_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-webhook-provider-ipc/src/lib.rs")"
graph_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-graph-provider-ipc/src/lib.rs")"
a2a_protocol="$(sed -n 's/^pub const A2A_PROVIDER_PROTOCOL: u16 = \([0-9][0-9]*\);$/\1/p' "$root/shared/protocol/src/a2a_provider.rs")"
feishu_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-feishu-provider-ipc/src/lib.rs")"
browser_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-browser-provider-ipc/src/lib.rs")"
skills_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-skills-provider-ipc/src/lib.rs")"
subagents_protocol="$(sed -n 's/^pub const SUBAGENTS_PROVIDER_PROTOCOL: u16 = \([0-9][0-9]*\);$/\1/p' "$root/shared/protocol/src/subagents_provider.rs")"
sandbox_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-sandbox-provider-ipc/src/lib.rs")"
mcp_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-mcp-provider-ipc/src/lib.rs")"
if [ -z "$server" ]; then
    bash "$root/scripts/nsh_web_package.sh" --stage-core
    ALEPH_TERMINAL_PROVIDER_REVISION="$version" ALEPH_BROWSER_PROVIDER_REVISION="$version" \
        build_release_binaries "$target" --features alephcore/bundled-web-panel --manifest-path "$root/Cargo.toml"
    # The workspace may build into a shared target directory; ask cargo
    # where. JSON escapes Windows backslashes, which Git Bash reads as `/`.
    target_dir="$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml" |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')"
    server="$(release_server_path "$target" "$target_dir/release/aleph-server$exe_suffix")"
    provider="$target_dir/release/aleph-terminal-provider$exe_suffix"
    computer_use_provider="$target_dir/release/aleph-computer-use-provider$exe_suffix"
    webhook_provider="$target_dir/release/aleph-webhook-provider$exe_suffix"
    graph_provider="$target_dir/release/aleph-graph-provider$exe_suffix"
    a2a_provider="$target_dir/release/aleph-a2a-provider$exe_suffix"
    feishu_provider="$target_dir/release/aleph-feishu-provider$exe_suffix"
    browser_provider="$target_dir/release/aleph-browser-provider$exe_suffix"
    skills_provider="$target_dir/release/aleph-skills-provider$exe_suffix"
    subagents_provider="$target_dir/release/aleph-subagents-provider$exe_suffix"
    sandbox_provider="$target_dir/release/aleph-sandbox-provider$exe_suffix"
    voice_provider="$target_dir/release/aleph-voice-provider$exe_suffix"
    mcp_provider="$target_dir/release/aleph-mcp-provider$exe_suffix"
fi
[ -f "$server" ] || fail "aleph-server not found at $server"
[ -f "$provider" ] || fail "aleph-terminal-provider not found at $provider"
[ -f "$computer_use_provider" ] || fail "aleph-computer-use-provider not found at $computer_use_provider"
[ -f "$webhook_provider" ] || fail "aleph-webhook-provider not found at $webhook_provider"
[ -f "$graph_provider" ] || fail "aleph-graph-provider not found at $graph_provider"
[ -f "$a2a_provider" ] || fail "aleph-a2a-provider not found at $a2a_provider"
[ -f "$feishu_provider" ] || fail "aleph-feishu-provider not found at $feishu_provider"
[ -f "$browser_provider" ] || fail "aleph-browser-provider not found at $browser_provider"
[ -f "$skills_provider" ] || fail "aleph-skills-provider not found at $skills_provider"
[ -f "$subagents_provider" ] || fail "aleph-subagents-provider not found at $subagents_provider"
[ -f "$sandbox_provider" ] || fail "aleph-sandbox-provider not found at $sandbox_provider"
[ -f "$voice_provider" ] || fail "aleph-voice-provider not found at $voice_provider"
[ -f "$mcp_provider" ] || fail "aleph-mcp-provider not found at $mcp_provider"
if [ "$target" = "macos" ]; then
    if [ -z "$bridge" ]; then
        (cd "$root/desktop/macos/bridge" && swift build -c release --product AlephBridge)
        bridge="$root/desktop/macos/bridge/.build/release/AlephBridge"
    fi
    [ -f "$bridge" ] || fail "AlephBridge not found at $bridge"
fi

mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d "$out/.aleph-package.XXXXXX")"
manifest_dir=""
cleanup() {
    rm -rf -- "$work"
    if [ -n "$manifest_dir" ]; then rm -rf -- "$manifest_dir"; fi
}
trap cleanup EXIT
if $native_panel; then
    panel="$root/interfaces/panel"
    nsh build "$panel" -o "$panel/out-bundle"
    mkdir -p "$app_dir/.nsh"
    manifest_dir="$(mktemp -d "$app_dir/.nsh/package-panel.XXXXXX")"
    cp -R "$app_dir/icons" "$manifest_dir/icons"
    python_cmd=python3
    if [ "$target" = "windows" ]; then python_cmd=python; fi
    "$python_cmd" - "$app_dir" "$manifest_dir" <<'PY'
import json
import sys
from pathlib import Path

app, out = map(Path, sys.argv[1:])
manifest = json.loads((app / 'nsh.json').read_text(encoding='utf-8'))
manifest['rust'] = ['../..', '../../packaged-panel']
(out / 'nsh.json').write_text(json.dumps(manifest) + '\n', encoding='utf-8')
PY
    (cd "$app_dir" && nsh package --target "$target" -o "$out" "$manifest_dir")
else
    (cd "$app_dir" && nsh package --target "$target" -o "$out")
fi

app="$out/$name"
if [ "$target" = macos ]; then
    app+=.app
    server_dir="$app/Contents/MacOS"
    # Bundle metadata and revision selectors are resources. MacOS/ is
    # reserved for nested code and rejects the extensionless selectors.
    provider_dir="$app/Contents/Resources"
else
    provider_dir="$app"
fi
if [ "$target" = macos ]; then
    # Digest the nested executable after signing. Seal the outer bundle only
    # after the manifest, selector and all nested executables are final.
    install -m 755 "$provider" "$work/aleph-terminal-provider"
    provider="$work/aleph-terminal-provider"
    sign_macos "$provider" --identifier ai.aleph.terminal-provider
    install -m 755 "$computer_use_provider" "$work/aleph-computer-use-provider"
    computer_use_provider="$work/aleph-computer-use-provider"
    sign_macos "$computer_use_provider" --identifier ai.aleph.computer-use-provider
    install -m 755 "$webhook_provider" "$work/aleph-webhook-provider"
    webhook_provider="$work/aleph-webhook-provider"
    sign_macos "$webhook_provider" --identifier ai.aleph.webhook-provider
    install -m 755 "$graph_provider" "$work/aleph-graph-provider"
    graph_provider="$work/aleph-graph-provider"
    sign_macos "$graph_provider" --identifier ai.aleph.graph-provider
    install -m 755 "$a2a_provider" "$work/aleph-a2a-provider"
    install -m 755 "$feishu_provider" "$work/aleph-feishu-provider"
    a2a_provider="$work/aleph-a2a-provider"
    feishu_provider="$work/aleph-feishu-provider"
    sign_macos "$a2a_provider" --identifier ai.aleph.a2a-provider
    sign_macos "$feishu_provider" --identifier ai.aleph.feishu-provider
    install -m 755 "$browser_provider" "$work/aleph-browser-provider"
    browser_provider="$work/aleph-browser-provider"
    sign_macos "$browser_provider" --identifier ai.aleph.browser-provider
    install -m 755 "$skills_provider" "$work/aleph-skills-provider"
    install -m 755 "$subagents_provider" "$work/aleph-subagents-provider"
    skills_provider="$work/aleph-skills-provider"
    subagents_provider="$work/aleph-subagents-provider"
    sign_macos "$skills_provider" --identifier ai.aleph.skills-provider
    sign_macos "$subagents_provider" --identifier ai.aleph.subagents-provider
    install -m 755 "$sandbox_provider" "$work/aleph-sandbox-provider"
    sandbox_provider="$work/aleph-sandbox-provider"
    sign_macos "$sandbox_provider" --identifier ai.aleph.sandbox-provider
    install -m 755 "$voice_provider" "$work/aleph-voice-provider"
    voice_provider="$work/aleph-voice-provider"
    sign_macos "$voice_provider" --identifier ai.aleph.voice-provider
    install -m 755 "$mcp_provider" "$work/aleph-mcp-provider"
    mcp_provider="$work/aleph-mcp-provider"
    sign_macos "$mcp_provider" --identifier ai.aleph.mcp-provider
fi
provider_hash="$(sha256_file "$provider")"
computer_use_hash="$(sha256_file "$computer_use_provider")"
webhook_hash="$(sha256_file "$webhook_provider")"
graph_hash="$(sha256_file "$graph_provider")"
a2a_hash="$(sha256_file "$a2a_provider")"
feishu_hash="$(sha256_file "$feishu_provider")"
browser_hash="$(sha256_file "$browser_provider")"
skills_hash="$(sha256_file "$skills_provider")"
subagents_hash="$(sha256_file "$subagents_provider")"
sandbox_hash="$(sha256_file "$sandbox_provider")"
voice_hash="$(sha256_file "$voice_provider")"
mcp_hash="$(sha256_file "$mcp_provider")"
stage_provider "$provider_dir" "$work" "$provider" "$target-$arch" "$version" "$protocol" "$provider_hash" terminal
if [ "$target" = macos ]; then
    install -m 755 "$bridge" "$work/AlephBridge"
    sign_macos "$work/AlephBridge" --identifier ai.aleph.bridge
    stage_provider "$provider_dir" "$work" "$computer_use_provider" "$target-$arch" "$version" "$computer_use_protocol" "$computer_use_hash" computer-use "$work/AlephBridge"
else
    stage_provider "$provider_dir" "$work" "$computer_use_provider" "$target-$arch" "$version" "$computer_use_protocol" "$computer_use_hash" computer-use
fi
stage_provider "$provider_dir" "$work" "$webhook_provider" "$target-$arch" "$version" "$webhook_protocol" "$webhook_hash" webhook
stage_provider "$provider_dir" "$work" "$graph_provider" "$target-$arch" "$version" "$graph_protocol" "$graph_hash" graph
stage_provider "$provider_dir" "$work" "$a2a_provider" "$target-$arch" "$version" "$a2a_protocol" "$a2a_hash" a2a
stage_provider "$provider_dir" "$work" "$feishu_provider" "$target-$arch" "$version" "$feishu_protocol" "$feishu_hash" feishu
stage_provider "$provider_dir" "$work" "$browser_provider" "$target-$arch" "$version" "$browser_protocol" "$browser_hash" browser
stage_provider "$provider_dir" "$work" "$skills_provider" "$target-$arch" "$version" "$skills_protocol" "$skills_hash" skills
stage_provider "$provider_dir" "$work" "$subagents_provider" "$target-$arch" "$version" "$subagents_protocol" "$subagents_hash" subagents
stage_provider "$provider_dir" "$work" "$sandbox_provider" "$target-$arch" "$version" "$sandbox_protocol" "$sandbox_hash" sandbox
voice_protocol="$(sed -n 's/^pub const PROTOCOL_VERSION: u16 = \([0-9][0-9]*\);$/\1/p' "$root/crates/aleph-voice-provider-ipc/src/lib.rs")"
stage_provider "$provider_dir" "$work" "$voice_provider" "$target-$arch" "$version" "$voice_protocol" "$voice_hash" voice
stage_provider "$provider_dir" "$work" "$mcp_provider" "$target-$arch" "$version" "$mcp_protocol" "$mcp_hash" mcp
select_provider "$provider_dir" "$work" terminal
select_provider "$provider_dir" "$work" computer-use
select_provider "$provider_dir" "$work" webhook
select_provider "$provider_dir" "$work" graph
select_provider "$provider_dir" "$work" feishu
select_provider "$provider_dir" "$work" browser
select_provider "$provider_dir" "$work" skills
select_provider "$provider_dir" "$work" subagents
select_provider "$provider_dir" "$work" sandbox
select_provider "$provider_dir" "$work" voice
select_provider "$provider_dir" "$work" mcp

case "$target" in
    macos)
        install -m 755 "$server" "$server_dir/aleph-server"
        install -m 755 "$bridge" "$server_dir/AlephBridge"
        sign_macos "$server_dir/aleph-server" --identifier ai.aleph.server
        sign_macos "$server_dir/AlephBridge" --identifier ai.aleph.bridge
        for kind in terminal computer-use webhook graph a2a feishu browser skills subagents sandbox voice mcp; do
            codesign --verify --strict "$provider_dir/aleph-providers/$kind/$version/aleph-$kind-provider"
        done
        codesign --verify --strict "$provider_dir/aleph-providers/computer-use/$version/AlephBridge"
        if [[ -n "$developer_id" ]]; then
            install -m 644 "$profile" "$app/Contents/embedded.provisionprofile"
            python3 -B "$root/scripts/nsh_macos_profile.py" "$app" "$developer_id" "$work/app.plist"
            sign_macos "$app" --entitlements "$work/app.plist"
        else
            sign_macos "$app" --preserve-metadata=entitlements,requirements,flags,runtime
        fi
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
