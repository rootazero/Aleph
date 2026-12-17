#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export EXPECTED_TARGET="$tmp/target with spaces"
mkdir -p "$tmp/bin" "$EXPECTED_TARGET/debug"
cat >"$tmp/bin/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ $* == 'metadata --format-version 1 --no-deps' ]]
printf '{"target_directory":"%s"}\n' "$EXPECTED_TARGET"
EOF
cat >"$tmp/bin/nsh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ $PWD == */desktop/nsh-shell && $* == run ]]
[[ $PATH == "$EXPECTED_TARGET/debug:"* ]]
echo 'starting nsh stub'
exit "$STUB_STATUS"
EOF
chmod +x "$tmp/bin/cargo" "$tmp/bin/nsh"
export PATH="$tmp/bin:$PATH"

log="$tmp/run.log"
for STUB_STATUS in 0 37; do
    export STUB_STATUS
    status=0
    just nsh-dev-fast >"$log" 2>&1 || status=$?
    if [[ $status != "$STUB_STATUS" ]]; then
        cat "$log" >&2
        exit 1
    fi
    awk '/just nsh-dev([^[:alnum:]_-]|$)/ { hint = 1 }
         /^starting nsh stub$/ { started = hint }
         END { exit !started }' "$log"
done
just --show nsh-dev | grep -F 'nsh-dev: build-debug'
