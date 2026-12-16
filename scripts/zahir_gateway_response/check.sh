#!/bin/sh
set -eu
here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
python3 -B -m unittest discover -s "$here" -p 'test_*.py' -v
if [ "$#" -gt 0 ]; then
    python3 -B "$here/replay.py" "$@"
fi
