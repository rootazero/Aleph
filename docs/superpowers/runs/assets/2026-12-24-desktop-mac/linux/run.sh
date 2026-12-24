#!/bin/bash
# Run from the unique private build root after staging the two QA directories.
set -eu
umask 077
export HOME=$PWD/home LD_LIBRARY_PATH=$PWD/deps/local/usr/lib/x86_64-linux-gnu
export XDG_RUNTIME_DIR=$PWD/runtime LIGHT_XVFB=1
mkdir -p runtime results
run_case() {
    local mode=$1 theme=$2 scale=$3 variant=$4 name=$5 qa=${6:-current} rc=0
    export PYTHONPATH=$PWD/deps/local/usr/lib/python3/dist-packages:$PWD/$qa/qa/nsh_s3_chat
    export GDK_SCALE=$scale TMPDIR=$PWD/tmp/$name
    mkdir "$TMPDIR"
    date -Iseconds
    local screen=$((1600*scale))x$((1000*scale))x24
    xvfb-run -a -s "-screen 0 $screen -nolisten tcp" dbus-run-session -- \
        python3 -B probe.py "$mode" "$theme" "results/$name" "$variant" --repeats "${REPEATS:-4}" \
        >"results/$name.log" 2>&1 || rc=$?
    echo "$name $rc" | tee -a results/exits
    if ((rc)); then tail -4 "results/$name.log"; fi
}
case $1 in
    old) run_case reverse dark 1 release old src ;;
    release|diagnostic)
        for scale in 1 2; do
            for theme in light dark; do
                run_case reverse "$theme" "$scale" "$1" "$1-$theme-$scale"
            done
        done
        if [[ $1 = release ]]; then
            for theme in light dark; do
                run_case capture "$theme" 1 release "capture-$theme"
            done
        fi
        for scale in 1 2; do
            for theme in light dark; do
                run_case reduced "$theme" "$scale" "$1" "$1-reduced-$theme-$scale"
                if [[ $1 = release ]]; then
                    run_case layout "$theme" "$scale" release "layout-$theme-$scale"
                fi
            done
        done ;;
    single) shift; run_case "$@" ;;
    *) exit 2 ;;
esac
date -Iseconds
