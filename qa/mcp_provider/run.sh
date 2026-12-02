#!/usr/bin/env bash
# Run against caller-supplied artifacts. Use the current Python environment.
set -euo pipefail
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec "${PYTHON:-python3}" -B "$here/drive.py" "$@"
