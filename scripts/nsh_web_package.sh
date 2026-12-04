#!/usr/bin/env bash
set -euo pipefail

if (( $# > 1 )) || [[ ${1:-} != "" && $1 != --stage-core ]]; then
    printf "usage: %s [--stage-core]\n" "$0" >&2
    exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
panel=interfaces/panel
nsh check "$panel"
# Seed NSH's generated workspace with the same wasm-bindgen resolution as Core.
cp Cargo.lock "$panel/.nsh/rust/Cargo.lock"
host=$(rustc -vV | awk '/^host: / {print $2}')
llvm_ar="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar"
if [[ -x "$llvm_ar" ]]; then
    export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$llvm_ar}"
fi
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
rm -rf -- "$panel/out-web"
nsh package --target web -o "$panel/out-web" "$panel"

package="$panel/out-web/Aleph Panel"
node scripts/nsh_web_import_map_nonce.mjs "$package"

if [[ ${1:-} == --stage-core ]]; then
    test -s "$package/index.html"
    mkdir -p target
    staged=$(mktemp -d target/.nsh-web-panel.XXXXXX)
    trap 'rm -rf -- "$staged"' EXIT
    cp -R "$package/." "$staged/"
    rm -rf -- target/nsh-web-panel
    mv -- "$staged" target/nsh-web-panel
fi
