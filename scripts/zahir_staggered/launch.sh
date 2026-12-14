#!/bin/sh
set -eu
printf 'R7_EXEC_PID=%s\n' "$$" >&2
exec "$@"
