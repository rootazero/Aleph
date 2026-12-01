#!/usr/bin/env bash

# These functions are shared by native release CI and the NSH packager.
build_release_binaries() {
    local platform="$1"
    shift
    local cargo_profile=()
    if [ "$platform" = linux ]; then
        cargo_profile=(--config 'profile.release.package.alephcore.opt-level="s"'
                       --config 'profile.release.package.alephcore.codegen-units=64')
    fi
    cargo "${cargo_profile[@]}" build --locked --release \
        -p alephcore -p aleph-terminal-provider -p aleph-webhook-provider -p aleph-graph-provider -p aleph-browser-provider \
        --bin aleph-server --bin aleph-terminal-provider --bin aleph-webhook-provider --bin aleph-graph-provider --bin aleph-browser-provider "$@"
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
