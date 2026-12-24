#!/bin/bash
# Keep the complete original archive and the copied release binaries untouched.
set -euo pipefail
umask 077
base=$PWD
export RUSTC_WRAPPER= RUSTUP_HOME=$HOME/.rustup CARGO_HOME=$PWD/cargo CARGO_TARGET_DIR=$PWD/target TMPDIR=$PWD/tmp HOME=$PWD/home
trap 'echo $? > "$base/diagnostic.exit"' EXIT
sha256sum release/* >release.before
mkdir diagnostic
cp -a src diag-src
cd diag-src
git apply --check qa/nsh_s3_chat/sidebar_reverse_linux.patch
git apply qa/nsh_s3_chat/sidebar_reverse_linux.patch
diff -qr ../src . > ../differences || [[ $? = 1 ]]
cat ../differences
[[ $(wc -l <../differences) = 2 ]]
for f in input view; do
    file=vendor/nsh-platform-linux/src/$f.rs
    grep -F "Files ../src/$file and ./$file differ" ../differences
    sha256sum ../src/"$file" "$file"
done
sha256sum -c ../bundle.hash
time cargo build --locked --offline --release -j2 -p aleph-nsh-shell --features tsx-panel
cp ../target/release/aleph-nsh-shell ../diagnostic/
cd ..
sha256sum -c release.before
sha256sum diagnostic/aleph-nsh-shell
