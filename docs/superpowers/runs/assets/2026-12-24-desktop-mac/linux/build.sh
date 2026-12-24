#!/bin/bash
set -euo pipefail
umask 077
base=$PWD
export RUSTC_WRAPPER= RUSTUP_HOME=$HOME/.rustup CARGO_HOME=$PWD/cargo CARGO_TARGET_DIR=$PWD/target TMPDIR=$PWD/tmp HOME=$PWD/home
cd src
trap 'echo $? > "$base/build.exit"' EXIT
sha256sum -c ../bundle.hash
mkdir -p ../release
for component in server shell; do
  date -Iseconds
  args=(-j1 --bin aleph-server)
  if [[ $component = shell ]]; then args=(-j2 -p aleph-nsh-shell --features tsx-panel); fi
  time cargo build --locked --offline --release "${args[@]}"
done
cp ../target/release/aleph-{server,nsh-shell} ../release/
sha256sum ../release/*
date -Iseconds
