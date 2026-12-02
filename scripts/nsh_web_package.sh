#!/usr/bin/env bash
set -euo pipefail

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
