# Aleph Build Pipeline
# Usage: just <recipe>    Run: just --list

set shell := ["bash", "-euo", "pipefail", "-c"]

# ─── Variables ───
release_dir     := "target/release"
debug_dir       := "target/debug"
panel_dir       := "interfaces/webchat"
panel_dist      := "interfaces/webchat/dist"
panel_tsx_dir   := "interfaces/panel"
server_bin      := "aleph-server"
memory_gate     := "qa/browser_live/check_memory.py"

# ─── Default ───

# Show available recipes
default:
    @just --list

# ─── Daily Development ───

# Run server (debug, rebuilds WASM first)
dev: build-debug
    cargo run -p alephcore --bin {{server_bin}}

# ─── Full Builds ───

# Full build: WASM → Swift Bridge → Server (release)
all: build

# Build Swift bridge (macOS only; no-op on Windows/Linux so `build` stays cross-platform)
swift-bridge:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$OSTYPE" != darwin* ]]; then
        echo "✓ Swift bridge: skipped (non-macOS)"
        exit 0
    fi
    # --product: the package also holds the test-only AlephFixture (an AppKit app),
    # and the shipped build has no business compiling it.
    #
    # The `cd` MUST stay inside the subshell. Every line below is repo-relative
    # (`{{release_dir}}`) or built from `$PWD`, so letting it leak wrote both
    # links to `desktop/macos/bridge/target/release/` and pointed them at
    # `…/bridge/desktop/macos/bridge/.build/…` — a doubled path, in a `target/`
    # directory outside the workspace target.
    bridge=".build/release/AlephBridge"
    ( cd desktop/macos/bridge && swift build -c release --product AlephBridge )
    mkdir -p {{release_dir}} {{debug_dir}}
    ln -sf "$PWD/desktop/macos/bridge/$bridge" {{release_dir}}/aleph-bridge
    ln -sf "$PWD/desktop/macos/bridge/$bridge" {{debug_dir}}/aleph-bridge
    # Check the symlink before the server build consumes it.
    test -x "{{release_dir}}/aleph-bridge" \
        || { echo "✗ Swift bridge: {{release_dir}}/aleph-bridge is missing or dangling"; exit 1; }
    echo "✓ Swift bridge: desktop/macos/bridge/$bridge"

# Build the server and companions (release)
build: wasm swift-bridge
    ALEPH_TERMINAL_PROVIDER_REVISION="$(tr -d '[:space:]' < VERSION)" cargo build --locked --release -p alephcore -p aleph-terminal-provider -p aleph-computer-use-provider -p aleph-webhook-provider -p aleph-graph-provider -p aleph-a2a-provider -p aleph-feishu-provider -p aleph-browser-provider -p aleph-skills-provider -p aleph-subagents-provider -p aleph-sandbox-provider -p aleph-voice-provider -p aleph-mcp-provider --bin {{server_bin}} --bin aleph-terminal-provider --bin aleph-computer-use-provider --bin aleph-webhook-provider --bin aleph-graph-provider --bin aleph-a2a-provider --bin aleph-feishu-provider --bin aleph-browser-provider --bin aleph-skills-provider --bin aleph-subagents-provider --bin aleph-sandbox-provider --bin aleph-voice-provider --bin aleph-mcp-provider
    bash scripts/stage_dev_provider.sh release graph
    bash scripts/stage_dev_provider.sh release a2a
    bash scripts/stage_feishu_provider.sh release
    bash scripts/stage_development_provider.sh release browser
    bash scripts/stage_development_provider.sh release skills
    bash scripts/stage_dev_provider.sh release sandbox
    bash scripts/stage_dev_provider.sh release voice
    bash scripts/stage_development_provider.sh release mcp
    @echo "✓ Server: {{release_dir}}/{{server_bin}}"

# Build the server and companions (debug)
build-debug: wasm
    cargo build --locked -p alephcore -p aleph-graph-provider -p aleph-a2a-provider -p aleph-feishu-provider -p aleph-browser-provider -p aleph-skills-provider -p aleph-subagents-provider -p aleph-sandbox-provider -p aleph-voice-provider -p aleph-mcp-provider --bin {{server_bin}} --bin aleph-graph-provider --bin aleph-a2a-provider --bin aleph-feishu-provider --bin aleph-browser-provider --bin aleph-skills-provider --bin aleph-subagents-provider --bin aleph-sandbox-provider --bin aleph-voice-provider --bin aleph-mcp-provider
    bash scripts/stage_dev_provider.sh debug graph
    bash scripts/stage_dev_provider.sh debug a2a
    bash scripts/stage_feishu_provider.sh debug
    bash scripts/stage_development_provider.sh debug browser
    bash scripts/stage_development_provider.sh debug skills
    bash scripts/stage_dev_provider.sh debug sandbox
    bash scripts/stage_dev_provider.sh debug voice
    bash scripts/stage_development_provider.sh debug mcp
    @echo "✓ Server (debug): {{debug_dir}}/{{server_bin}}"

# ─── Desktop App (NSH host, packaged by the nsh toolchain) ───

# Package the desktop app with `nsh package`, then add the release
# aleph-server and its versioned providers (plus AlephBridge for Computer Use on macOS): <out>/Aleph.app or <out>/Aleph/,
# and <out>/Aleph-<version>-<os>-<arch>.{tar.gz|zip}.
nsh-package target=os() out="target/nsh-out":
    bash scripts/nsh_package.sh --target {{target}} --out {{out}} --native-panel

# Run the desktop app in nsh's development host with hot reload. The host's
# executable is not beside aleph-server, so the local target finds the debug
# server built first through PATH.
nsh-dev: build-debug
    #!/usr/bin/env bash
    set -euo pipefail
    # cargo's real target dir: .cargo/config.toml may pin a shared one.
    target_dir="$(cargo metadata --format-version 1 --no-deps \
        | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')"
    cd desktop/nsh-shell && PATH="$target_dir/debug:$PATH" nsh run

# Build the server and package the desktop app
shell-build server="" provider="" out="target/nsh-out" webhook_provider="" graph_provider="" computer_use_provider="" a2a_provider="" feishu_provider="" browser_provider="" skills_provider="" subagents_provider="" sandbox_provider="" voice_provider="" mcp_provider="":
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -n "{{server}}" || -n "{{provider}}" || -n "{{computer_use_provider}}" || -n "{{webhook_provider}}" || -n "{{graph_provider}}" || -n "{{a2a_provider}}" || -n "{{feishu_provider}}" || -n "{{browser_provider}}" || -n "{{skills_provider}}" || -n "{{subagents_provider}}" || -n "{{sandbox_provider}}" || -n "{{voice_provider}}" || -n "{{mcp_provider}}" ]]; then
        bash scripts/nsh_package.sh --target {{os()}} --out "{{out}}" --server "{{server}}" --provider "{{provider}}" \
            --computer-use-provider "{{computer_use_provider}}" --webhook-provider "{{webhook_provider}}" --graph-provider "{{graph_provider}}" --a2a-provider "{{a2a_provider}}" --feishu-provider "{{feishu_provider}}" --browser-provider "{{browser_provider}}" --skills-provider "{{skills_provider}}" --subagents-provider "{{subagents_provider}}" --sandbox-provider "{{sandbox_provider}}" --voice-provider "{{voice_provider}}" --mcp-provider "{{mcp_provider}}" --native-panel
    else
        just wasm swift-bridge
        bash scripts/nsh_package.sh --target {{os()}} --out "{{out}}" --native-panel
    fi

# Run the desktop app against a freshly built debug server
shell-dev: nsh-dev

# ─── Single Stage ───

# Build WASM Panel UI only
wasm:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p {{panel_dist}}
    # 1. Tailwind CSS. `npm install` is per checkout, so a git worktree has no
    #    node_modules of its own and `npm run build:css` there used to fail (or,
    #    with a network, npx-fetch an UNPINNED tailwind). Put the main
    #    checkout's `.bin` on PATH instead: package.json stays the one place
    #    the command is written, `npm run` still prepends the LOCAL `.bin` so a
    #    checkout that has one wins, and a worktree resolves the same pinned
    #    CLI from the main tree. `git worktree list` prints the main worktree
    #    first; on Windows the path must be POSIX-form before it goes into a
    #    colon-separated PATH (`D:/x` would split on its own drive colon).
    main_bin="$(git worktree list --porcelain | sed -n '1s/^worktree //p')/{{panel_dir}}/node_modules/.bin"
    if command -v cygpath >/dev/null 2>&1; then main_bin="$(cygpath -u "$main_bin")"; fi
    (cd {{panel_dir}} && PATH="$main_bin:$PATH" npm run build:css)
    # 2. Compile Rust → WASM (lib only: the cdylib is the shipped artifact and
    #    the vestigial src/main.rs bin breaks under fat LTO)
    python {{memory_gate}}
    extra_features=()
    if [[ "${ALEPH_PANEL_RUNTIME_QA:-0}" == "1" ]]; then
        extra_features=(--features runtime-qa)
    fi
    cargo build -p aleph-panel --lib --target wasm32-unknown-unknown --profile wasm-release "${extra_features[@]}"
    # Resolve cargo's real target dir instead of hardcoding `target/`. A literal
    # relative path breaks in git worktrees: .cargo/config.toml pins an absolute
    # shared target-dir, so `cargo build` writes there while a cwd-relative
    # `target/` points at a nonexistent dir inside the worktree. `cargo metadata`
    # honors target-dir overrides and CARGO_TARGET_DIR, so it's correct everywhere.
    python {{memory_gate}}
    target_dir=$(cargo metadata --format-version 1 --no-deps \
        | node -e 'let s="";process.stdin.on("data",c=>s+=c).on("end",()=>process.stdout.write(JSON.parse(s).target_directory))')
    # 3. Generate JS bindings
    wasm-bindgen --target web --no-typescript \
        --out-dir {{panel_dist}} --out-name aleph_panel \
        "$target_dir/wasm32-unknown-unknown/wasm-release/aleph_panel.wasm"
    # 3.5 Shrink wasm AND fence its feature set.
    #
    # This step is REQUIRED, not an optional optimisation, and it validates
    # the module in TWO separate wasm-opt invocations, not one.
    #
    # Binaryen auto-detects a module's required feature set from the
    # `target_features` custom section LLVM embeds, and trusts it
    # unconditionally at PARSE time -- before any pass, including
    # --strip-target-features itself, gets a chance to run. So a single
    # `wasm-opt --strip-target-features -mvp --enable-... in -o out` does
    # NOT fence anything: verified against wasm-opt 130, it silently
    # accepted a module built with `-C target-feature=+simd128` with no
    # --enable-simd anywhere on the command line. The strip has to be its
    # own invocation, so the SECOND invocation parses a file that never had
    # the auto-detecting section to begin with.
    #
    #   Pass 1 (strip): remove the target_features section that would
    #   otherwise silently allow whatever the compiler happened to emit.
    #   Pass 2 (fence + shrink): -mvp starts validation from an EMPTY
    #   feature set, so only the explicit --enable-* flags built from
    #   interfaces/webchat/webview-baseline.json's "wasm_features" key are
    #   allowed. A feature the module actually uses that isn't on that list
    #   makes wasm-opt's own validator reject the module and name the
    #   feature in its error output -- a real validation failure, not a
    #   report we'd have to interpret ourselves.
    #
    # Between the two passes: a precondition check that pass 1 actually
    # worked. If a future Binaryen makes --strip-target-features a no-op
    # (there is precedent for exactly this on this machine -- wasm-opt 130's
    # own --detect-features is already documented as doing nothing), pass 2
    # would parse a module that still carries its target_features section,
    # auto-detect from it, validate cleanly against whatever the compiler
    # emitted, and this whole fence would pass silently -- the exact defect
    # this step exists to catch, reintroduced invisibly. `wasm-opt
    # --print-features` cannot be used to detect this: tried it, and on any
    # real, non-trivial module -- stripped or not -- it either reports
    # Binaryen's own baseline union whatever it can detect (if a section is
    # present) or floods with unrelated validator errors (if the module's
    # real content needs more than the tiny always-on baseline and there's
    # no section left to fill the gap, which is the NORMAL, EXPECTED state
    # of a correctly-stripped module -- this is not a bug, but it makes
    # "empty output" unusable as a success signal). What DOES work, and is
    # what's checked below: the target_features custom section is a
    # length-prefixed name field in the wasm binary's own custom-section
    # format, so its literal ASCII bytes ("target_features") are findable
    # by grep whenever the section is still there -- confirmed byte-for-byte
    # against a real build (the 15-byte LEB128 length prefix immediately
    # precedes the name, exactly as the format requires). This is NOT a
    # biconditional: a -g build's debug info could in principle carry that
    # same literal string incidentally (e.g. inside some symbol name),
    # tripping this check even though the real section is gone. That
    # failure direction is safe -- the build stops and asks a human to
    # look, instead of silently passing on a section that's actually still
    # present -- so it's an acceptable false-positive risk, not a
    # false-negative one. If grep finds it in the pass-1 output, pass 1
    # didn't do its job (or this false positive fired) and the build stops
    # right there, loudly, before pass 2 gets a chance to validate against
    # a section that should not exist any more.
    #
    # wasm_features is the single declaration of the floor -- do not
    # duplicate it here or anywhere else. If you're adding an entry,
    # adjudicate it against Safari 16.4 first (see the notes already in that
    # file) and add it there. If a toolchain bump makes this fence go red,
    # `wasm-opt --print-features` on the pre-strip artifact (still intact at
    # {{panel_dist}}/aleph_panel_bg.wasm if pass 2 failed -- it only gets
    # overwritten on success) shows the module's real required set to
    # compare against the floor.
    #
    # What this DOES guarantee: the shipped module validates under MVP plus
    # exactly the features in wasm_features -- nothing else, regardless of
    # what the compiler's target_features section claims -- AND the strip
    # this guarantee depends on is itself checked, not assumed. What it
    # does NOT guarantee: that every feature on that list is actually still
    # inside the Safari/WebKitGTK floor declared elsewhere in the same file
    # -- that's a human adjudication made once per entry, not something
    # this step re-checks.
    #
    # -g (both passes) keeps the name section for crash diagnostics --
    # dropped by pass 1 if omitted there, and pass 2 can't recover what
    # pass 1 already discarded. The intermediate stripped file is written
    # OUTSIDE dist/ (via mktemp): even if pass 1 itself crashes before any
    # cleanup runs, the leftover sits outside dist/ and can't be committed
    # by a later task that packages that directory -- dist/'s safety never
    # depends on the temp file being cleaned up. The `trap ... EXIT` below
    # closes the narrower, OS-temp-directory hygiene gap on top of that.
    if ! command -v wasm-opt >/dev/null 2>&1; then
        echo "✗ wasm-opt (binaryen) is required." >&2
        echo "  It is not a size optimisation any more: it fences the WASM feature set" >&2
        echo "  against the declared WebView baseline. Install it with one of:" >&2
        echo "    cargo install wasm-opt" >&2
        echo "    brew install binaryen        # macOS" >&2
        echo "    apt install binaryen         # Debian/Ubuntu" >&2
        echo "    winget install WebAssembly.binaryen   # Windows" >&2
        exit 1
    fi
    # wasm_features entries are [flag, note] tuples (see webview-baseline.json).
    # A bare string entry would still destructure -- JS iterates a string
    # character-by-character, so `const [flag] = "--enable-simd"` silently
    # gives flag = "-" instead of failing. Validate the shape explicitly
    # rather than rely on wasm-opt rejecting a garbled flag downstream.
    wasm_enable_flags=$(node -e '
        const baseline = JSON.parse(require("fs").readFileSync("interfaces/webchat/webview-baseline.json", "utf8"));
        if (!Array.isArray(baseline.wasm_features)) {
            console.error("✗ interfaces/webchat/webview-baseline.json is missing a \"wasm_features\" array -- the wasm-opt fence has nothing to enforce against.");
            process.exit(1);
        }
        const malformed = baseline.wasm_features.filter(
            (entry) => !(Array.isArray(entry) && typeof entry[0] === "string" && /^--[a-z0-9-]+$/.test(entry[0]))
        );
        if (malformed.length > 0) {
            console.error("✗ interfaces/webchat/webview-baseline.json wasm_features has malformed entries (expected [flag, note] tuples, not bare strings):");
            for (const entry of malformed) console.error("    " + JSON.stringify(entry));
            process.exit(1);
        }
        process.stdout.write(baseline.wasm_features.map(([flag]) => flag).join(" "));
    ')
    wasm_opt_tmp=$(mktemp)
    trap 'rm -f "$wasm_opt_tmp"' EXIT
    wasm-opt --strip-target-features -g \
        {{panel_dist}}/aleph_panel_bg.wasm -o "$wasm_opt_tmp"
    if grep -q "target_features" "$wasm_opt_tmp"; then
        echo "✗ wasm-opt --strip-target-features did not remove the target_features" >&2
        echo "  section -- this fence's precondition (pass 2 parses a module with no" >&2
        echo "  auto-detecting section left) does not hold, so pass 2 would silently" >&2
        echo "  validate against whatever the compiler emitted instead of against" >&2
        echo "  wasm_features. This usually means a Binaryen upgrade changed" >&2
        echo "  --strip-target-features's behaviour -- do not delete this check to" >&2
        echo "  work around it; find out why it's no longer stripping." >&2
        exit 1
    fi
    if ! wasm-opt -mvp -Oz -g $wasm_enable_flags \
        "$wasm_opt_tmp" -o {{panel_dist}}/aleph_panel_bg.wasm; then
        echo "✗ wasm module requires a WASM feature outside the declared WebView floor" >&2
        echo "  (see the validator error above for which one)." >&2
        echo "  Floor: interfaces/webchat/webview-baseline.json (wasm_features)" >&2
        echo "  Re-derive the module's real required feature set with:" >&2
        echo "    wasm-opt --print-features {{panel_dist}}/aleph_panel_bg.wasm" >&2
        exit 1
    fi
    echo "✓ wasm-opt applied (feature set fenced)"
    # 4. Runtime index.html. Written in three parts so baseline-probe.js is
    #    inlined VERBATIM: it must run synchronously before the module script
    #    (module scripts are deferred), and it must be byte-identical to its
    #    source so scripts/check_webview_baseline.mjs edge C can pair them.
    cat > {{panel_dist}}/index.html << 'HTMLHEAD'
    <!DOCTYPE html>
    <html lang="en">
      <head>
        <meta charset="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <title>Aleph Panel</title>
        <!-- Inline so the browser never issues its default GET /favicon.ico:
             nothing serves that path, so every page load logged a 404 that cost a
             QA round to chase. A data: URI is inside the Panel CSP
             (img-src 'self' data: https:) and needs no new dist asset. -->
        <link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='7' fill='%230d0d12'/%3E%3Ctext x='16' y='23' text-anchor='middle' font-family='Georgia,serif' font-size='21' fill='%23e8e6e1'%3E%E2%84%B5%3C/text%3E%3C/svg%3E" />
        <link rel="stylesheet" href="/tailwind.css" />
      </head>
      <body class="bg-surface text-text-primary">
        <noscript>This application requires JavaScript to run.</noscript>
        <script>
    HTMLHEAD
    cat {{panel_dir}}/baseline-probe.js >> {{panel_dist}}/index.html
    cat >> {{panel_dist}}/index.html << 'HTMLTAIL'
        </script>
        <script type="module">
          import init from '/aleph_panel.js';
          await init({ module_or_path: '/aleph_panel_bg.wasm' });
        </script>
      </body>
    </html>
    HTMLTAIL
    # 4.5 Baseline consistency (edges A-D).
    node scripts/check_webview_baseline.mjs
    # 4.6 Brotli siblings. Committed alongside dist/ because the release
    #     workflow embeds dist verbatim; check_panel_dist.mjs pairs them.
    node scripts/precompress_dist.mjs
    # 5. Guard: the freshly-written js + wasm MUST be a matched pair. Catches a
    #    js-only rebuild (the v26.6.22 blank-panel bug) before it can be committed.
    node scripts/check_panel_dist.mjs {{panel_dist}}
    echo "✓ WASM: {{panel_dist}}/"

# Build the opt-in modular Panel candidate into an ignored staging directory.
# The legacy `dist/` stays the default release artifact and remains guarded by `wasm`.
wasm-modular:
    #!/usr/bin/env bash
    set -euo pipefail
    staging="{{panel_dir}}/.panel-modular-dist"
    rm -rf "$staging"
    (cd {{panel_dir}} && bun run panel:tabs:build -- --output=.panel-modular-dist)
    (cd {{panel_dir}} && PANEL_TABS_OUTPUT=.panel-modular-dist bun run panel:tabs:report)
    (cd {{panel_dir}} && PANEL_TABS_OUTPUT=.panel-modular-dist bun run panel:tabs:test)

# The shared TSX Panel (`interfaces/panel`): its Rust model's cargo tests and the
# TSX tests (`nsh test`), the type check, and the web host's Node tests.
panel-tsx-test:
    nsh test {{panel_tsx_dir}}
    nsh check {{panel_tsx_dir}}
    node --test {{panel_tsx_dir}}/web/host.test.mjs

# Package the TSX Panel that the Gateway serves at `/v1/panel/`.
panel-tsx-web:
    scripts/nsh_web_package.sh

# Build the TSX Panel's JS bundle (`out-bundle/`), which the NSH shell's
# `tsx-panel` feature compiles in.
panel-tsx-bundle:
    nsh check {{panel_tsx_dir}}
    nsh build {{panel_tsx_dir}} -o {{panel_tsx_dir}}/out-bundle

# Run the NSH shell with the embedded TSX Panel (macOS or Linux), talking to an
# already-running Gateway over its Desktop IPC socket (an absolute path).
shell-tsx-dev socket: panel-tsx-bundle
    ALEPH_SHELL_PANEL=tsx ALEPH_SHELL_PANEL_IPC={{socket}} cargo run -p aleph-nsh-shell --features tsx-panel

# Verify the committed panel dist is a matched js+wasm pair (no closure-trampoline
# drift). Run by `just wasm`, in CI on every dist change, and gating each release.
check-dist:
    node scripts/check_panel_dist.mjs {{panel_dist}}

# Verify the Panel's declared WebView baseline is consistent across every
# consumer. Run by `just wasm`, and by the `panel-dist` job in
# .github/workflows/aleph-core-ci.yml — which is true as of 2026-08-22 and was
# not before: this comment claimed CI coverage the workflow never had, so the
# guard's only trigger was a local build. Every input it reads is committed,
# so it runs on a bare checkout with no WASM toolchain.
check-baseline:
    node scripts/check_webview_baseline.mjs

# ─── Testing ───

# Quick check: core compiles
#
# `--all-targets` is not tidiness. Without it cargo does not compile
# `#[cfg(test)]` code, so this recipe — the documented dev-loop entry point —
# stays green while the lib test target is broken. That is not hypothetical:
# four tests for a deliberately-removed struct sat on main doing exactly that,
# and nothing said so until the CI test job spent 25 minutes finding out.
# It also covers tests/ and benches/. Checking the lib test target takes
# ~11.5 GB in one rustc, so on a 16 GB box the default parallelism gets it
# OOM-killed; add `-j1` if your machine is that tight (CI pins it for exactly
# this reason).
check:
    cargo check -p alephcore --all-targets

# Quick check: desktop crate compiles
check-desktop:
    cargo check -p aleph-desktop

# Quick check: desktop shell compiles
check-shell:
    cargo check -p aleph-nsh-shell

# Run core tests
test:
    cargo test -p alephcore --lib

# Focused gate for `gateway::session_manager::*` tests.
#
# Why a separate recipe when `just test` already covers them: a focused gate
# pins the intent (a regression that drops `seed_bill_for_test` would
# otherwise only show up as "test name not found in the lib output"), and
# it is the cheap leg the spend-metering PRs (the one that CUT
# `update_session_usage` and the audit fixes that wired it back as a
# `#[cfg(test)]` helper) lean on for fast feedback. Runs the same path
# filter the CI workflow uses; chained from `test` so a focused failure
# cannot pass silently.
test-session-manager:
    cargo test -p alephcore --lib gateway::session_manager

# Run desktop crate tests
test-desktop:
    cargo test -p aleph-desktop --lib

# Run desktop-macos crate tests
test-desktop-macos:
    cargo test -p aleph-desktop-macos --lib

# Run desktop integration tests
# Serialized: the desktop tool is a process singleton (one physical desktop,
# one HELD_LOCKS table). Running these 117 tests in parallel races a
# desktop-specific global on teardown — a non-deterministic SIGTRAP/SIGABRT
# (~60%) that never reproduces single-threaded or inside the full lib run.
# Logic all passes; --test-threads=1 is the correct isolation for singleton
# tests and keeps `just test-all` green.
test-desktop-integration:
    cargo test -p alephcore --lib builtin_tools::desktop -- --test-threads=1

# Run all desktop-related tests
test-desktop-all: test-desktop test-desktop-macos test-desktop-integration

# Run the shared crates' own tests (what and why: the header of
# scripts/test-shared.sh, which CI calls too)
test-shared:
    bash scripts/test-shared.sh

# Run proptest with high coverage (1024 cases per test)
test-proptest:
    PROPTEST_CASES=1024 cargo test -p alephcore --lib

# Run loom concurrency tests
test-loom:
    LOOM_MAX_PREEMPTIONS=3 cargo test -p alephcore --features loom --lib loom

# Run full logic review suite (proptest + loom)
test-logic: test-proptest test-loom

# Run the Task9 modularization import guard. The integration test refuses to
# shell out to Cargo from inside the test process (by design — see the comment
# at the top of tests/modularization_import_guards.rs) and instead reads
# `cargo metadata --format-version 1 --locked` from a path supplied via the
# ALEPH_TASK9_METADATA_JSON env var. CI's "Prepare guarded full Cargo
# metadata" step does this in Python before running the integration tests;
# locally we mirror the same invocation, drop the snapshot into /tmp, and
# hand the test the path. Not chained into `test-all`: the metadata cost
# (~1s + 7.8 MB) only earns its keep when this guard is the actual suspect.
test-modularization:
    #!/usr/bin/env bash
    set -euo pipefail
    metadata_path="/tmp/aleph-task9-metadata.json"
    cargo metadata --format-version 1 --locked > "$metadata_path"
    ALEPH_TASK9_METADATA_JSON="$metadata_path" \
        cargo test -p alephcore --test modularization_import_guards --no-fail-fast

# Run all tests (core + desktop + proptest + shared crates)
test-all: test test-desktop-all test-proptest test-shared test-session-manager check-phase5 check-wiring

# Re-verify the tests marked `#[ignore]` because they pass in isolation but
# flake under the full `cargo test --lib` parallel fan-out on a contended
# runner (one PTY geometry race, two file-lock starvation cases). Runs them
# serially (`--test-threads=1`) and with `--include-ignored` so they
# actually execute. Use this whenever you touch any of these tests or the
# global PTY manager / usage-store state.
verify-flaky:
    bash scripts/verify-flaky-tests-serial.sh

# Phase 5 exit criterion 9 gate.
check-phase5:
    ./scripts/check-phase5-exit.sh

# Wiring parity guards: catch "severed wire" drift where both ends exist but the
# connection is missing. Each is a grep-level diff against a triaged baseline —
# green now, fails only on a NEW severance. See the 2026-07-15 wire audit.
check-wiring: check-rpc-wiring check-tool-wiring check-config-wiring check-discovery-wiring check-event-wiring check-domain-wiring check-exec-wiring check-executor-wiring check-export-wiring check-seam-wiring check-capability-wiring check-extension-wiring check-fetch-wiring check-gateway-wiring check-doc-wiring

# RPC: no Panel rpc_call / rate-lane classifier may name a method with no handler
# (→ METHOD_NOT_FOUND / phantom rate-lane guard).
check-rpc-wiring:
    python3 scripts/rpc_wiring_audit.py

# Tools: every AlephTool NAME defined must have a dispatch arm (else the LLM can
# never call it).
check-tool-wiring:
    python3 scripts/tool_wiring_audit.py

# Config: every [policies.*] section type must have a core-side consumer (else the
# knob is an inert R10 corpse).
check-config-wiring:
    python3 scripts/config_wiring_audit.py

# Discovery: the manifest names DISCOVERY advertises, the names the manifest
# ADAPTERS detect and the names the LOADER advertises must describe the same
# world; a plugin scan must not swallow a read failure silently.
check-discovery-wiring:
    python3 scripts/discovery_wire_audit.py

# Events: every AlephEvent variant must have a producer and a subscriber;
# repaired transition/boot wires must stay connected.
check-event-wiring:
    python3 scripts/event_wire_audit.py


# Seams: every public API of the audited protocol/agent modules (src/a2a,
# src/acp, src/agents) must have a production consumer — a `pub fn` nobody
# calls is a severed wire the compiler cannot see. Shrink-only baseline.
check-seam-wiring:
    python3 scripts/wiring_seams.py

# Capability/canvas/clarification seams: every public item of these modules
# must have a production consumer — a `pub` declaration nobody reads is a
# severed wire the compiler cannot see. Shrink-only baseline; the guard is a
# detector, not a judge (see scripts/capability_wiring_audit.py).
check-capability-wiring:
    python3 scripts/capability_wiring_audit.py

# Domain vocabulary: one parser per vocabulary (PromptScope / Os /
# InstallKind), one source of truth for the source-priority order, and the
# cuts the 2026-11-21 src/domain audit made stay cut.
check-domain-wiring:
    python3 scripts/domain_wire_audit.py

# Exec: the approval record carries no write-only field, the operator's
# custom-pattern reason reaches the denial and the audit trail, the grants
# registry never publishes a failed write, and the secret catalogs stay one
# catalog. Cuts the 2026-11-21 src/exec audit made stay cut.
check-exec-wiring:
    python3 scripts/exec_wire_audit.py

# Executor: every registry-only tool has a description in the ONE table, the
# team tools register under a literal name the census can see, the tool
# categories stay complete, and the dead registry knobs stay cut.
check-executor-wiring:
    python3 scripts/executor_wire_audit.py

# Export: one CSP literal with one owner, the served policy allows
# downloads, a zero timestamp renders as absent, a budget-dropped figure is
# reported to the model, and the Panel's export call carries an idempotency
# key.
check-export-wiring:
    python3 scripts/export_wire_audit.py

# Extension: the severed manifest/registry wires stay cut, the plugin agent
# `mode:` key still fails loudly, and the config-schema budget keeps exactly
# one owner.
check-extension-wiring:
    python3 scripts/extension_wire_audit.py

# Fetch: the section-level routing knobs stay cut (nothing read them) and the
# boot warn keeps its producer.
check-fetch-wiring:
    python3 scripts/fetch_wire_audit.py

# Gateway: the severed config/link/adapter wires stay cut, the pair-loop
# override stays connected per channel, and the deliberately dark wires stay
# dark.
check-gateway-wiring:
    python3 scripts/gateway_wire_audit.py

# Docs: entry-layer and docs/reference statements must still point at code that
# exists — a stale path or a half-migrated "the desktop app is X" claim is a
# severed wire between the docs and the implementation. Baseline-ratcheted:
# a path already listed in scripts/doc_wiring_audit_baseline.json is known
# backlog, a NEW missing path fails.
check-doc-wiring:
    python3 scripts/doc_wiring_audit.py

# ─── Lint ───

# Clippy on core
clippy:
    cargo clippy -p alephcore -- -D warnings

# Clippy on desktop crate
clippy-desktop:
    cargo clippy -p aleph-desktop -- -D warnings

# Clippy on desktop-macos crate
clippy-desktop-macos:
    cargo clippy -p aleph-desktop-macos -- -D warnings

# Clippy on the desktop shell
clippy-shell:
    cargo clippy -p aleph-nsh-shell -- -D warnings

# Clippy everything
clippy-all: clippy clippy-desktop clippy-desktop-macos clippy-shell

# ─── Utilities ───

# Clean all build artifacts
clean:
    cargo clean
    rm -rf {{panel_dist}}
    @echo "✓ Cleaned"

# Verify session store migration status (legacy SQLite vs file backend)
migrate-verify:
    #!/usr/bin/env bash
    set -euo pipefail
    DATA_DIR="${ALEPH_DATA_DIR:-$HOME/.aleph}"
    DB="$DATA_DIR/sessions.db"
    SESSIONS_DIR="$DATA_DIR/sessions"
    MARKER="$SESSIONS_DIR/.migrated_from_sqlite"

    echo "=== Session Store Migration Report ==="
    echo "Data dir: $DATA_DIR"

    if [[ -f "$DB" ]]; then
        LEGACY_COUNT=$(sqlite3 "$DB" "SELECT COUNT(*) FROM messages;" 2>/dev/null || echo "0")
        echo "Legacy SQLite messages: $LEGACY_COUNT"
    else
        echo "Legacy SQLite DB not found."
    fi

    if [[ -d "$SESSIONS_DIR" ]]; then
        JSONL_COUNT=$(find "$SESSIONS_DIR" -name "*.jsonl" -not -path "*/.archive/*" | wc -l | tr -d ' ')
        echo "JSONL transcript files: $JSONL_COUNT"
    else
        echo "JSONL session directory not found."
        JSONL_COUNT=0
    fi

    if [[ -f "$MARKER" ]]; then
        echo "Migration marker: present ($(cat "$MARKER"))"
    else
        echo "Migration marker: not present"
    fi

    echo "======================================"

# Verify build dependencies are installed
deps:
    #!/usr/bin/env bash
    ok=true
    for cmd in cargo wasm-bindgen npm swift; do
        if command -v "$cmd" &>/dev/null; then
            printf "  ✓ %-16s %s\n" "$cmd" "$(which $cmd)"
        else
            printf "  ✗ %-16s missing\n" "$cmd"
            ok=false
        fi
    done
    $ok || { echo ""; echo "Install missing deps before building."; exit 1; }

# ─── Release ───

# Verify the full release matrix builds on CI without publishing.
# Verify packages and standalone server binaries on all three platforms.
# Runs against origin/main and uploads build artifacts.
verify-build:
    git submodule update --init --recursive
    gh workflow run aleph-app-release.yml --ref main --field publish=false
    @echo "✓ Build-only verification triggered."
    @echo "  Monitor: gh run list --workflow aleph-app-release.yml --limit 1"

# Bump the release version, push the release commit, and publish through CI.
# Usage: just release 26.5.21
release $ALEPH_RELEASE_VERSION:
    #!/usr/bin/env bash
    set -euo pipefail
    version="$ALEPH_RELEASE_VERSION"
    if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo 'Expected a CalVer version (YY.M.D).' >&2
        exit 1
    fi
    if [ "$(git branch --show-current)" != main ]; then
        echo 'Run the release recipe from main.' >&2
        exit 1
    fi
    if ! grep -Fq "## [$version]" CHANGELOG.md; then
        echo "Add a changelog entry for [$version] before releasing." >&2
        exit 1
    fi
    if git ls-remote --exit-code --tags origin "refs/tags/v$version"; then
        echo "Tag v$version already exists. Choose a fresh version." >&2
        exit 1
    else
        test "$?" -eq 2
    fi

    python3 - <<'PY'
    import os
    from pathlib import Path
    import re

    version = os.environ['ALEPH_RELEASE_VERSION']
    for filename, pattern in (
        ('Cargo.toml', r'(?m)^(version = ")[0-9.]+("$)'),
        ('desktop/nsh-shell/nsh.json', r'(?m)^( +"version": ")[0-9.]+(",?$)'),
    ):
        path = Path(filename)
        updated, count = re.subn(pattern, lambda match: match[1] + version + match[2], path.read_text())
        if count != 1:
            raise SystemExit(f'Expected one version declaration in {filename}, found {count}')
        path.write_text(updated)
    Path('VERSION').write_text(version + '\n')
    PY
    cargo metadata --format-version 1 > /dev/null

    # Embed the latest official skills and plugins in the release commit.
    git submodule update --remote --recursive
    git add -f VERSION Cargo.toml Cargo.lock desktop/nsh-shell/nsh.json CHANGELOG.md
    git add skills plugins
    git commit -m "release: v$version"
    git push origin main
    gh workflow run aleph-app-release.yml --ref main --field publish=true

    echo "✓ Release v$version triggered!"
    echo "  Monitor: gh run list --workflow aleph-app-release.yml --limit 1"

# ─── Integration Probes ───

# Provider config integration probes (Layer 1 + 2)
test-probes:
    cargo test --test provider_config_probe --test provider_rpc_probe -p alephcore -- --test-threads=1

# Playwright E2E tests (Layer 3) — requires `just wasm` for UI tests
test-e2e:
    npx playwright test --project=chromium

# ─── Desktop Bridge (codex-inspired JSON-RPC helper) ───

# Dump Rust-side desktop-bridge schemas to JSON (source of truth for Swift golden tests)
bridge-schema:
    @mkdir -p desktop/macos/bridge/Tests/AlephBridgeTests/Fixtures
    cargo run -p aleph-protocol --bin export_desktop_bridge_schema \
        > desktop/macos/bridge/Tests/AlephBridgeTests/Fixtures/schema.json
    @echo "✓ schema.json written to desktop/macos/bridge/Tests/AlephBridgeTests/Fixtures/"

# Run Swift-side bridge unit tests (golden fixtures, codec, router)
bridge-test:
    cd desktop/macos/bridge && swift test

# End-to-end: build Swift helper, then run ignored Rust e2e tests against it
test-bridge-e2e: swift-bridge
    cargo test -p aleph-desktop-macos --test bridge_e2e -- --ignored --nocapture

# End-to-end: camera snap/clip via the Swift helper. Requires camera permission.
test-camera-e2e: swift-bridge
    cargo test -p aleph-desktop-macos --test camera_e2e -- --ignored --nocapture

# End-to-end: audio device listing + recording via the Swift helper. Requires microphone permission.
test-audio-e2e: swift-bridge
    cargo test -p aleph-desktop-macos --test audio_e2e -- --ignored --nocapture

# End-to-end: speech recognition via the Swift helper. Requires Speech + Microphone TCC.
test-speech-e2e: swift-bridge
    cargo test -p aleph-desktop-macos --test speech_e2e -- --ignored --nocapture

# End-to-end: OCR via the Swift helper. Requires no TCC (image is supplied directly).
test-ocr-e2e: swift-bridge
    cargo test -p aleph-desktop-macos --test ocr_e2e -- --ignored --nocapture

# Build the test-only AppKit fixture app driven by the computer-use e2e suite.
# Never shipped: `swift-bridge` builds --product AlephBridge only, and nothing in
# AlephBridge references this.
swift-fixture:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$OSTYPE" != darwin* ]]; then
        echo "✓ Swift fixture: skipped (non-macOS)"
        exit 0
    fi
    cd desktop/macos/bridge && swift build -c release --product AlephFixture
    echo "✓ Swift fixture: desktop/macos/bridge/.build/release/AlephFixture"

# End-to-end: the closed computer-use loop — drive the real bridge (real AX calls,
# real CGEvents) at the real AlephFixture app, then assert against the FIXTURE's
# own report of what happened to it.
#
# Requires Accessibility (TCC) for the helper. The Tier B tests additionally need a
# real logged-in GUI session: they post CGEvents at an on-screen window, and they
# sample the physical cursor — so do not touch the mouse while they run.
# --test-threads=1: the tests drive one shared desktop; two fixtures racing for
# focus and the cursor is not a thing a green can survive.
test-computer-use-e2e: swift-bridge swift-fixture
    cargo test -p aleph-desktop-macos --test computer_use_e2e -- --ignored --nocapture --test-threads=1

# Tier A only: the AX rail against an off-display fixture window. No GUI session
# interaction, no cursor sampling — still needs Accessibility.
test-computer-use-e2e-headless: swift-bridge swift-fixture
    cargo test -p aleph-desktop-macos --test computer_use_e2e tier_a -- --ignored --nocapture --test-threads=1

# ─── iOS Distribution ───

# Build + upload an iOS Panel distribution build to TestFlight (internal testing).
# Requires a paid Apple Developer membership + the ASC env vars
# (ALEPH_TEAM_ID / ASC_KEY_ID / ASC_ISSUER_ID / ASC_KEY_PATH).
# See mobile/ios/README.md → Distribution (TestFlight).
ios-testflight:
    cd mobile/ios && ./release-testflight.sh
