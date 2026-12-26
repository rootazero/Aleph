#!/usr/bin/env bash
# Rebuild both distributables from the same finalized application directory.
set -euo pipefail
out=$1
release=$2
name=Aleph
fail() { echo "$1" >&2; exit 1; }
rm -f "$out/$name.zip"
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
