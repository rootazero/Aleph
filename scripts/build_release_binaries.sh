#!/usr/bin/env bash

# These functions are shared by native release CI and the NSH packager.
build_release_binaries() {
    local platform="$1"
    shift
    if [ "$platform" = linux ]; then
        set -- --config 'profile.release.package.alephcore.opt-level="s"' \
            --config 'profile.release.package.alephcore.codegen-units=64' "$@"
    fi
    if [ "$platform" != windows ]; then
        set -- --bin aleph-release-info-package "$@"
    fi
    cargo build --locked --release \
        -p alephcore -p aleph-desktop --bin aleph-install-helper -p aleph-terminal-provider -p aleph-computer-use-provider \
        -p aleph-webhook-provider -p aleph-graph-provider -p aleph-a2a-provider \
        -p aleph-feishu-provider -p aleph-browser-provider -p aleph-skills-provider -p aleph-subagents-provider -p aleph-sandbox-provider -p aleph-voice-provider -p aleph-mcp-provider \
        --bin aleph-server --bin aleph-terminal-provider --bin aleph-computer-use-provider \
        --bin aleph-webhook-provider --bin aleph-graph-provider --bin aleph-a2a-provider \
        --bin aleph-feishu-provider --bin aleph-browser-provider --bin aleph-skills-provider --bin aleph-subagents-provider --bin aleph-sandbox-provider --bin aleph-voice-provider --bin aleph-mcp-provider "$@"
}

release_server_path() {
    local platform="$1" server="$2"
    if [ "$platform" = linux ]; then
        # Keep the original Cargo artifact available for incremental builds.
        # Package overrides can leave the original executable with symbols.
        local compact="${server%/*}/aleph-server-stripped"
        strip --strip-all -o "$compact" "$server" || return
        server="$compact"
    fi
    printf '%s\n' "$server"
}
