# Aleph Core 与 Browser Provider 源码扫描精简及性能验证交接 / Simplify and measure source checks in Core and Browser Provider

## 新会话直接执行 / Start here

请从最新本地 `main` 开始下一轮 Aleph 工作。开始操作前先用自己的话重述我的目标、要解决的问题和如何证明改动有效。读取下方资料，遵循仓库指令，按适用的 Superpowers 工作流确认设计、制定计划、实施、独立审阅、复验并本地提交。上一轮的合并许可到此为止。未经我再次确认，不合并或推送 `main`，不发布子模块，不部署。

Start from the current local `main`. Before taking action, restate the goal, problem and proof in your own words. Read the linked material. Follow the repository instructions and applicable Superpowers workflow through design approval, planning, implementation, independent review, verification and local commits. Obtain fresh approval before merging, pushing, publishing submodules or deploying.

优先解决 Core 和 Browser Provider 架构测试中可复现的重复遍历、读取、文本处理或语法解析开销。保留每条检查原本应发现的错误及定位信息。先找出最耗时且重复的具体调用路径，再选最小可验证的改动。若测量推翻假设，记录证据，继续在同一范围内调查。若收益不足，保留可复跑的测量和回归保护，撤下无收益的复杂实现。切换到产品运行时优化前先确认范围。

Measure repeated directory walks, reads, text processing and parsing in the architecture tests. Preserve what each guard detects and where it reports the failure. Verify the most expensive repeated path before selecting a small change. Follow contrary evidence within this scope. Keep useful checks and reproducible measurements if an optimization fails. Remove any complexity that did not earn its cost. Ask before expanding into runtime optimization.

长期愿景是性能提升 100 倍、代码减半且保留所有功能。逐项报告实际结果、瓶颈、边界和未达目标的原因。禁止用减少检查、删测试、放宽断言、提高预算、增加忽略、重试掩盖失败，或把测试耗时称作产品延迟来兑现数字。

Treat 100× speed and half the code with full functionality as aspirations. Report measured changes, constraints and remaining gaps. Preserve coverage, assertions, budgets and failure signals. Keep test cost distinct from application latency.

## 约束与参考 / Constraints and references

- 使用 `poteto-mode`、`graphify` 和适用的 `principle-*` 技能。优先考虑 Fix Root Causes、Laziness Protocol、Subtract Before You Add、Test Behavior Not Implementation、Build the Lever、Explain the Number、Prove It Works。测量时使用 `benchmark-checklist`。发现错误时依次考虑让设计排除错误、类型或 lint 拦截、自动测试或真实运行自验，最后才用文字规则或人工检查。新行为先证明反例能失败，修正后复验。 / Apply the named skills as relevant. Prefer prevention by design, types, lint and automated runtime checks. Demonstrate a failing control before a fix and repeat it after the fix.
- 遵守 [AGENTS.md](../../../AGENTS.md)、[子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md)、[红线 / Redlines](../../reference/REDLINES.md)、[架构 / Architecture](../../reference/ARCHITECTURE.md)、[Harness](../../reference/HARNESS_PHILOSOPHY.md)。保持 **Everything externally composable is a Capability**。Rust Core 负责状态和授权。宿主负责 I/O 和协议适配。模型决定推理和恢复。测试辅助逻辑保留在现有边界，避免引入第二套注册表、生命周期或产品启动开销。 / Keep state and authority in Core. Let hosts adapt I/O and protocols. Keep reasoning and recovery with the model. Preserve test boundaries and avoid duplicate registries, lifecycles and production startup costs.
- 按 [功能索引 / Feature locator](../../reference/FEATURE_LOCATOR.md)、[开发验证 / Development](../../reference/DEVELOPMENT.md)、[Gateway](../../reference/GATEWAY.md)、[Browser Provider](../../reference/BROWSER_PROVIDER.md)、[查看器 / Viewer](../../reference/BROWSER_LIVE_VIEWER.md) 找到当前约束。按影响面查 [工具 / Tools](../../reference/TOOL_SYSTEM.md)、[Skills](../../reference/SKILLS_CAPABILITY.md)、[桌面宿主 / Desktop](../../reference/DESKTOP_SHELL.md)、[多代理 / Multi-agent](../../reference/MULTI_AGENT_SYSTEM.md)、[安全 / Security](../../reference/SECURITY.md)、[沙箱 / Sandbox](../../reference/SANDBOX.md)。中文回复，英文代码注释，双语文档。 / Follow the routing for each touched area. Reply in Simplified Chinese. Write code comments in English and documentation in both languages.
- 仅在真并行、专门职责或环境、隔离大日志、独立审阅时分派子代理。优先使用 `magpie/remote-magpie/codex/gpt-6.2-sol`，不要使用 Claude。一个写入者一个隔离工作树。主控同时推进不冲突的工作，负责验收、整合、纠偏及最终复验。安排独立审阅者核对漏扫、负对照与性能归因。 / Delegate only for genuine parallel work, expertise, context isolation or independent review. Use separate worktrees for writers. The lead owns integration and verification. Ask an independent reviewer to challenge coverage and attribution.

## 读懂已验收基线 / Read the verified baseline

先完整阅读两轮设计、计划和验收。旧交接中的失败用于理解历史和构造反例。下一轮基线取新工作树的实际结果。

Read both designs, plans and reports. Use historical failures for controls. Measure the new checkout afresh.

| 范围 / Scope | 文档与原始数据 / Documents and data |
|---|---|
| Core `c200358d57` | [设计 / Design](../specs/2026-12-12-core-regression-closure-design.md) · [计划 / Plan](2026-12-12-core-regression-closure.md) · [验收及复跑 / Verification](../runs/2026-12-12-core-regression-closure.md) · [70 项根因 / Cases](../runs/2026-12-12-core-regression-closure/cases.md) · [结果 / Results](../runs/2026-12-12-core-regression-closure/results.json) · [顺序 / Order](../runs/2026-12-12-core-regression-closure/order.json) · [运行证据 / Controls](../runs/2026-12-12-core-regression-closure/controls.json) |
| Browser `6829dccf25` | [历史交接 / Prior handoff](2026-12-12-browser-provider-verification-handoff.md) · [设计 / Design](../specs/2026-12-12-browser-provider-verification-design.md) · [计划 / Plan](2026-12-12-browser-provider-verification.md) · [实机与平台 / Live verification](../runs/2026-12-12-browser-provider-verification.md) · [原始 70 项名单 / Manifest](../runs/2026-12-12-browser-provider-verification/core.json) |
| 测量 / Measurements | [计时脚本 / Timing](../runs/2026-12-12-core-regression-closure/scan.py) · [原始样本 / Samples](../runs/2026-12-12-core-regression-closure/scan.csv) · [代码量 / Counts](../runs/2026-12-12-core-regression-closure/lines.json) · [统计脚本 / Counter](../runs/2026-12-12-core-regression-closure/line_counts.py) |

上轮 macOS arm64、Rust 1.99.1 的 Core 默认并发与 128 MiB 串行均为 21,817 通过、0 失败、40 忽略，原 70 项全过。Provider 为 973 通过、0 失败、5 忽略，同名 10 项全过。工具 Schema 为 64 个工具共 102,390 字节，上限 104,185。测试外 Rust 估计净增 391 行。Linux 与 Windows 有前一轮 Provider 数据，本轮 Core 尚无两平台整库实测。

On macOS arm64 with Rust 1.99.1, both Core runs passed 21,817 tests with 40 ignored. Provider passed 973 with five ignored. All 70 Core and ten mapped Provider checks passed. The 64 schemas used 102,390 bytes of the 104,185-byte budget. Estimated non-test Rust grew by 391 lines. Earlier Provider runs on Linux and Windows do not establish Core results on those platforms.

上轮各 10 轮的同名 Provider 测试进程用时，p50 为 544.922 和 575.652 ms，p95 为 690.646 和 692.940 ms。脚本计入进程启动，每轮启动新进程。该样本的 p95 取最大值。数据不足以归因或证明产品性能变化。

The historical ten paired Provider runs measured process time including startup. Median times were 544.922 and 575.652 ms. The p95 values were 690.646 and 692.940 ms, each the maximum of ten samples. These observations establish neither a cause nor an application performance change.

## 创建新工作树 / Create fresh worktrees

记录 `git status -sb`、`git rev-parse main`、`git worktree list`、`rustc -Vv`、`cargo -V` 和磁盘余量。保留旧树的证据和未提交资料。下例适用于本机主工作树，使用新名称避免覆盖已有分支。每个工作树使用自己的 `target`、日志、临时目录和图谱。先初始化子模块，再运行任何 Cargo 构建。嵌入资源缺失时需要在补齐后重新构建。

Record the branch, revision, worktrees, toolchain and free space. Preserve old evidence. Use unique names and separate build, evidence and graph directories. Initialize both embedded resources before Cargo builds. Rebuild if either resource was missing.

```bash
set -euo pipefail
repo=$(git rev-parse --show-toplevel)
base=$(git -C "$repo" rev-parse main)
git -C "$repo" merge-base --is-ancestor c200358d57 "$base"
wt="$repo/.worktrees/core-source-scan"
ref="$repo/.worktrees/core-source-scan-base"
git -C "$repo" worktree add -b codex/core-source-scan "$wt" "$base"
git -C "$repo" worktree add --detach "$ref" "$base"
for root in "$wt" "$ref"; do
	for s in skills plugins; do
		git -C "$root" -c "submodule.$s.url=$repo/$s" -c protocol.file.allow=always submodule update --init --checkout -- "$s"
		test "$(git -C "$root/$s" rev-parse HEAD)" = "$(git -C "$root" rev-parse HEAD:$s)"
		git -C "$root/$s" remote set-url origin "$(git -C "$repo/$s" remote get-url origin)"
	done
	git -C "$root" submodule status -- skills plugins
	git -C "$root" status -sb
done
cd "$wt"
mkdir -p target/evidence
for area in src/utils src/browser src/gateway crates/aleph-browser-provider/src; do
	graphify update "$area" >"target/evidence/graph-${area//\//-}.log" 2>&1
done
```

只对上述受信任的本地路径临时允许 `file` 协议。原 Skills 提交 `eaf2d59234` 尚未发布，本机 `skills` 已留本地分支。若其他检出缺少该对象，按上轮报告从父提交 `6c90f1b707` 和 [增量包 / Bundle](../runs/2026-12-12-core-regression-closure/skills.bundle) 恢复到隔离的子模块仓库，再检出当前 gitlink。Plugins 当时为 `b35ad47fe8`。若 `main` 已前进，使用实际 gitlink，保留差异说明。不要在共享配置上执行 `submodule deinit`。用图谱查调用关系，并用当前源码复核。

Limit file transport to trusted local paths in those commands. This machine retains a local Skills branch. If another checkout lacks the unpublished object, follow the prior report to import the bundle over its parent in an isolated clone. Honor the current gitlinks if `main` advanced. Avoid changing shared submodule registration. Check graph findings against source.

## 定位与实验 / Locate and measure the work

1. 从[共享扫描器](../../../src/utils/source_scan.rs)跟踪调用。`rust_sources_under` 对部分读失败静默跳过，`rust_sources_under_root` 返回错误。逐一列出调用方依赖的根目录、相对路径、失败语义、注释与字面量处理、行号、条件编译和测试模块归属。核查 [Core 引入点](../../../src/browser/mod.rs)、[Provider 引入点](../../../crates/aleph-browser-provider/src/runtime.rs)、[Provider 测试](../../../crates/aleph-browser-provider/src/browser/mod.rs)、[共享检查](../../../crates/aleph-browser-provider/src/browser/source_guards.rs)、[RPC](../../../src/gateway/method_census.rs)、[事件](../../../src/gateway/source_census.rs)、[会话清理](../../../src/gateway/continuation_lifecycle.rs)与 [Harness 预算](../../../src/harness/tests/budget.rs)。 / Trace consumers of both walkers. Record roots, relative paths, error handling, comments, literals, line mapping, conditional compilation and test ownership. The older walk can skip read errors. The strict walk returns them.
2. `provider_code()` 已有进程内 `OnceLock`。实测它的覆盖范围。分开统计遍历、文件读取次数和字节数、规范化、词法处理、`syn` 解析、拷贝和匹配成本。记录唯一文件数、触发的检查数、命中位置、错误与峰值内存。诊断插桩单独运行，计时构建不带插桩。 / Inspect the existing process-local cache. Profile walks, bytes, normalization, tokenization, parsing, copies and matching. Count unique inputs, checks, hits, errors and peak memory. Keep diagnostics out of timed builds.
3. 用相同输入比较现状和有证据支持的简化方案。例如收敛重复遍历，或在明确的只读测试范围内复用同一种表示。先核实路径、错误和数据寿命契约。不同根目录、临时夹具、文件修改及并行读取不能串数据。禁止把失败或空扫描当成有效缓存。保留必要差异，删除被替换的冗余路径。 / Compare the current implementation with evidence-backed alternatives such as removing repeated walks or reusing one representation within a read-only test scope. Preserve root, error and lifetime contracts. Check temporary fixtures, changed files and concurrency. Never cache a failed or empty scan as success. Remove superseded paths.
4. 先写判据再计时。固定机器、语料、工具链、编译参数、栈、线程和运行目录。记录 CPU 数、负载、磁盘和后台竞争。分别报告新进程、同进程重用、测试组和整库。至少预热一轮，再跑 10 对交替样本，报告原始数据、p50、p95 算法、范围、配对差、失败数及实际完成的工作。收益落在噪声内时增加轮次或报告无法区分。测量端到端占比和上界。 / Define success first. Hold inputs and build settings constant. Record load and contention. Separate fresh processes, within-process reuse, groups and full runs. Warm up, then alternate at least ten pairs. Publish raw observations, median, p95 method, range, paired deltas, failures and useful work. Quantify the end-to-end share. Report uncertainty when results overlap.
5. 对同一份语料做逐文件差分，比较规范化文本、行号、命中集合和错误。覆盖 CRLF、注释、原始字符串、文件中部 `cfg(test)` 后的生产项、`cfg(all(test, ...))`、`cfg(any(test, ...))`、外部测试模块、缺文件、根目录混淆及读取失败。用隔离夹具证明漏掉生产调用、接收者遮蔽、误删清理或手写截断仍会触发对应检查。负对照须命中目标原因，恢复后再跑。 / Diff normalized output, line positions, findings and errors on identical inputs. Cover the syntax and path cases above. Mutate disposable fixtures to prove that specific violations still fail for the intended reason. Restore and repeat.

## 复跑与交付 / Verify and deliver

在基线和候选各自根目录使用相同设置。在修改和构建前分别记录 SHA。以下是 macOS 入口，按本机实际情况调整。保持原始日志和退出码。每个整库运行使用新目录，避免 `HOME` 太长导致 Unix socket 失败，以及 `/tmp` 已授权导致 Seatbelt 反例无效。

Run both checkouts with equivalent settings. Record each revision before edits and builds. Keep logs and exit codes. Use short, distinct homes beneath the real home on macOS. Long socket paths and an already permitted temporary directory can invalidate controls.

```bash
set -euo pipefail
export CARGO_TARGET_DIR="$PWD/target/verification" CARGO_BUILD_JOBS=1
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256 CARGO_PROFILE_DEV_DEBUG=0
export PROPTEST_CASES=1024 PYTHONDONTWRITEBYTECODE=1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
e=target/evidence
mkdir -p "$e"
cargo build --locked -p aleph-sandbox-provider
export ALEPH_TEST_SANDBOX_PROVIDER="$CARGO_TARGET_DIR/debug/aleph-sandbox-provider"
run_suite() (
	local name=$1
	shift
	export HOME="$(mktemp -d "$HOME/.ac-XXXXXXXX")"
	export ALEPH_HOME="$(mktemp -d "$PWD/target/home-XXXXXXXX")"
	"$@" 2>&1 | tee "$e/$name.log"
)
run_suite core-default env -u RUST_MIN_STACK cargo test --locked -p alephcore --lib
run_suite core-serial env RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=1
run_suite provider env RUST_MIN_STACK=33554432 cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1
for name in core-default core-serial; do
	python3 scripts/check_core_regressions.py core "$e/$name.log" --platform macOS
done
python3 scripts/check_core_regressions.py provider "$e/provider.log" --platform macOS
python3 -B -m unittest discover -s scripts -p test_check_core_regressions.py
CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o "$e/harness-budget"
"$e/harness-budget"
cargo fmt --all -- --check
git diff --check "$base"
```

- 以 [CI](../../../.github/workflows/aleph-core-ci.yml)、[名单检查器](../../../scripts/check_core_regressions.py)和[自测](../../../scripts/test_check_core_regressions.py)为准。两个 crate 都要复跑共享扫描器。用上轮计划的精确选择方法单独复跑原 70 项。核对完整测试名单、忽略原因和逐项结果，零新增失败、零新增忽略、零覆盖损失。新增测试单列。上轮 [compare.py](../runs/2026-12-12-core-regression-closure/compare.py) 和 [order.py](../runs/2026-12-12-core-regression-closure/order.py) 固定了当时的失败集合。保留旧证据，为现在的绿色基线写可复用对比，不要把旧的失败数设成预期。 / Recheck both consumers and the original focused names. Compare all names, outcomes and ignore reasons. Preserve coverage and list additions. Keep historical scripts intact. Their expected failures belong to the old baseline.
- 从各自 `cargo test --locked -p aleph-browser-provider --lib --no-run --message-format=json` 的 `compiler-artifact` 选出唯一库测试产物。按上轮报告将绝对路径写入候选 `target/evidence/scan-base-bin.txt` 和 `scan-new-bin.txt`。在候选根运行 `python3 docs/superpowers/runs/2026-12-12-core-regression-closure/scan.py "$ref"`。另测 Core 代表组。核对产物来源、实际读到的树和所有命中。控制源码规模变化的影响。按新基线和已提交候选运行 `line_counts.py`，分列生产、测试、脚本、文档和验收附件。 / Use distinct Cargo library test executables from their own trees. Reproduce the paired script and time representative Core groups. Verify the actual source roots and results. Account for corpus size and report line counts by category.
- 按两轮验收脚本复跑适用的真实链路，至少保留 [批量填写](../runs/2026-12-12-core-regression-closure/fill.py) 与 [查看器授权](../../../qa/browser_live/provider_authorization.py) 的真实对照。核对撤销、接管、断线、导航旧票据、目标销毁、兄弟页可用性和只控制连接零画面。涉及相应路径时复跑 [IPC 删除](../../../qa/standalone_memory_delete_ipc.py)、[凭据目标](../../../qa/standalone_generation_probe.py)、[原生读取](../runs/2026-12-12-core-regression-closure/native.py) 和 [隔离 MCP](../../../qa/browser_provider/isolated_mcp.py)。只用隔离浏览器、临时数据、回环地址和测试凭据。禁止连接个人浏览器。对 Linux、Windows 做适用验证，严格区分本机、实机、静态检查与未验证内容。 / Repeat live form and viewer controls, including revocation, takeover, disconnect, navigation, destruction, sibling access and control-only sockets. Repeat other affected paths. Use disposable profiles and credentials. Distinguish platform runs from static checks and gaps.
- 校对 `FEATURE_LOCATOR.md` 和相关 reference 文档，验证链接。将双语验收、命令、负对照、原始样本、对比脚本、审阅结论和限制放入 `docs/superpowers/runs/`。工作树内本地分步提交。报告分支、基线与最终 SHA、工作区状态和 `main` 是否仍在原提交。对照表说明哪些指标改善、退化或无法判断。 / Check reference links. Commit bilingual evidence and scripts in the isolated branch. Report revisions, status, review findings, limits, improvements, regressions and inconclusive measurements. Leave integration to the user’s next decision.
