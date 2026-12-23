#!/usr/bin/env bash
set -euo pipefail

if (( $# > 1 )) || [[ ${1:-} != "" && $1 != --stage-core ]]; then
    printf "usage: %s [--stage-core]\n" "$0" >&2
    exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
node tools/i18n/generate.mjs --check
panel=interfaces/panel
host=$(rustc -vV | awk '/^host: / {print $2}')
python_cmd=python3
if [[ $host == *-windows-* ]]; then python_cmd=python; fi
if ! command -v "$python_cmd" >/dev/null; then
    printf 'NSH Web packaging requires Python 3 (%s on this host).\n' "$python_cmd" >&2
    exit 1
fi
nsh check "$panel"
# Seed NSH's generated workspace with the same wasm-bindgen resolution as Core.
cp Cargo.lock "$panel/.nsh/rust/Cargo.lock"
# Core's lock carries only the NSH crates Core links. The rest (for example
# `nsh-dev`) would float to the newest release, which the installed CLI refuses
# ("nsh-dev 0.8.1 requires nsh-core ^0.8.1"). Resolve them, then pin every
# registry `nsh-*` crate to the CLI's own version.
nsh_version=$(nsh --version | awk '{print $2}')
generated_manifest="$panel/.nsh/rust/Cargo.toml"
cargo metadata --format-version 1 --manifest-path "$generated_manifest" >/dev/null
while read -r drifted; do
    cargo update --quiet --manifest-path "$generated_manifest" -p "$drifted" --precise "$nsh_version"
done < <(awk -v want="$nsh_version" '
    /^\[\[package\]\]/ { name = ""; version = "" }
    /^name = /         { name = $3; gsub(/"/, "", name) }
    /^version = /      { version = $3; gsub(/"/, "", version) }
    /^source = "registry\+/ { if (name ~ /^nsh-/ && version != want) print name "@" version }
' "$panel/.nsh/rust/Cargo.lock")
llvm_ar="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar"
if [[ -x "$llvm_ar" ]]; then
    export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$llvm_ar}"
fi
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
rm -rf -- "$panel/out-web"
nsh package --target web -o "$panel/out-web" "$panel"
package="$panel/out-web/Aleph Panel"
"$python_cmd" scripts/patch_nsh_web_nonce.py "$package"

if [[ ${1:-} == --stage-core ]]; then
    test -s "$package/index.html"
    mkdir -p target
    staged=$(mktemp -d target/.nsh-web-panel.XXXXXX)
    trap 'rm -rf -- "$staged"' EXIT
    cp -R "$package/." "$staged/"
    rm -rf -- target/nsh-web-panel
    mv -- "$staged" target/nsh-web-panel
fi
