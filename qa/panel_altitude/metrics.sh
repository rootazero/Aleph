#!/usr/bin/env bash
# Static before/after metrics for the NSH Panel altitude round.
# Prints `key value` lines. Run from any directory inside the repository.
# Pass --web to also package the Web build and report its JS size.
set -euo pipefail

cd -- "$(git rev-parse --show-toplevel)"
panel=interfaces/panel

# Production TS/TSX: no tests, build outputs or generated workspaces.
sources() {
    rg --files "$panel" -g '*.ts' -g '*.tsx' \
        -g '!*.test.*' -g '!**/out-*/**' -g '!**/.nsh/**' -g '!**/target/**' -g '!**/node_modules/**'
}

# Count regex matches (not lines) across the production sources.
matches() {
    sources | xargs rg -o --no-filename -e "$1" | wc -l | tr -d ' '
}

echo "tsx_lines $(sources | xargs cat | wc -l | tr -d ' ')"
echo "text_class_literals $(matches '\btext-(2xs|xs|sm|base|lg|xl|2xl)\b')"
# A class string that hand-draws a box: one quoted/backticked literal holding both `rounded` and `border`.
echo "bordered_boxes $(sources | xargs rg -o --no-filename -e '["`][^"`]*\brounded[^"`]*\bborder\b[^"`]*["`]' -e '["`][^"`]*\bborder\b[^"`]*\brounded[^"`]*["`]' | wc -l | tr -d ' ')"
echo "spring_literals $(matches '\b(stiffness|damping)\b')"
echo "legacy_constant_refs $(matches '\b(PANEL_CONTROL|PANEL_CARD|PANEL_FIELD|PANEL_POPOVER|PANEL_CHOICE|PANEL_DIALOG_BODY|PANEL_DIALOG_FRAME|PANEL_HEADING|ACTION_CLASSES|glassChrome)\b')"
echo "nsh_tests $(rg -o --no-filename -g '*.test.ts' -g '*.test.tsx' -e '^\s*(test|it)\(' "$panel" -g '!**/.nsh/**' -g '!**/out-*/**' | wc -l | tr -d ' ')"
echo "node_tests $(rg -o --no-filename -g '*.test.mjs' -e '^\s*(test|it)\(' "$panel" -g '!**/.nsh/**' -g '!**/out-*/**' -g '!**/node_modules/**' | wc -l | tr -d ' ')"

if [[ ${1:-} == --web ]]; then
    scripts/nsh_web_package.sh >/dev/null
    bytes=$(find "$panel/out-web/Aleph Panel" -name '*.js' -type f -exec stat -f %z {} + 2>/dev/null \
        || find "$panel/out-web/Aleph Panel" -name '*.js' -type f -exec stat -c %s {} +)
    echo "web_js_bytes $(echo "$bytes" | awk '{ sum += $1 } END { print sum }')"
fi
