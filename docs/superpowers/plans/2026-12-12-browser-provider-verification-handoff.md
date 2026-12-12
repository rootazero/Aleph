# 下一会话 Prompt · Browser Provider 验证与修复 / Next-session prompt for Browser Provider verification

> 从最新本地 `main` 读取本文并执行。`c860881f60` 是上一轮合入的交付提交，`42dea3c4b3` 是最后一次 Rust 变更。无需上一轮会话、旧工作树或未跟踪日志。 / Start from the current local `main`. The previous delivery landed at `c860881f60`, with the last Rust change at `42dea3c4b3`. This handoff is self-contained.

## 可直接执行的任务 / Task

请接手 Aleph 的 Browser Provider。开始前先用自己的话重述我的目标和要解决的问题。优先解决 macOS Provider 整库的 8 项既有失败，再验证真实 Gateway → Provider → 浏览器 → WebSocket 的画面授权。保留已通过的签发、撤销和断开语义。按本轮实测决定修复，不将旧结论视为现状。把修复、可重复的自动化验证、中英双语记录和独立审阅一起交付。

Restate the goal before starting. Resolve the eight historical macOS provider failures and verify frame authorization across the real Gateway, provider, browser and viewer socket. Preserve issuance, revocation and release behavior. Reproduce on the current checkout, implement fixes, automate checks, publish bilingual evidence and obtain an independent review.

1. 使用 `poteto-mode` 与适用的 `principle` 技能，先查根因和现有架构。记录 `git status -sb`、`git rev-parse main` 与工具链版本。在 `.worktrees/` 新建独立分支，所有改动、图谱和日志留在隔离工作树。进入后先刷新 `graphify` 图谱，覆盖 `crates/aleph-browser-provider/src`、`src/browser` 与 `src/gateway/browser_provider`。按路由查约束。独立并行工作、日志隔离或独立审阅有实际收益时使用子代理，主控负责整合和复验。不要修改、合并或推送 `main`。重大语义变更先确认。
2. 在同一环境记录基线和候选的测试名、退出码、失败位置、忽略原因及日志。逐个复现失败，定位机制，优先从设计、类型、自动测试或 CI 消除复发条件。测试与产品冲突时用真实行为和历史裁决。保留原有覆盖，不通过放松进程隔离、移除有效断言、跳过平台或扩大允许名单换取通过。按功能分别提交，清理过期实现和说明。
3. 以 100 倍提速和减半代码为优化愿景。仅在可重复的测量支持下改变热点路径。报告测量方法、分位数、波动和生产代码净变化。不要把失败返回计为加速。校对 `FEATURE_LOCATOR.md` 与相关 reference，给出实际通过、既有失败、新失败、未运行及原因。最后交付分支、提交、运行记录和复现命令。

Use the requested skills and refresh Graphify inside a new branch under `.worktrees/`. Record the actual base and toolchain. Delegate only independent work or review where useful. Keep `main` untouched. Confirm significant semantic changes. Preserve containment and behavioral coverage. Compare names, exit codes, assertions and ignored tests. Prioritize prevention through design, types and executable checks. Treat 100× speed and 50% code reduction as empirical goals. Quantify costs and limitations, update references and commit locally without merging or pushing.

## 第一优先级 · 八项整库失败 / Priority 1 · Eight library failures

[两版共同的断言、完整用例名和忽略项 / Failure excerpts and exact test names](../runs/2026-12-12-browser-provider-baseline.txt)。上轮两版在 macOS arm64、Rust 1.99.1 上均为 **950 通过、8 失败、5 忽略**。仅替换线程号后失败段相同。源码扫描读取运行时检出。重启后如已有修复，核实提交并保留有效回归，按新基线调整目标。

Both earlier macOS arm64 builds on Rust 1.99.1 had 950 passes, eight failures and five ignored tests. Failure text matched after normalizing thread IDs. Source scanning reads the checkout. Verify subsequent changes before acting.

| 数量 / Count | 证据与入口 / Evidence | 核查与验收 / Check |
|---:|---|---|
| 1 | [Chromium 参数 / arguments](../../../crates/aleph-browser-provider/src/browser/engine/chromium.rs) · `argv_puts_the_contract_switches_after_the_operator_args` | 实际多出 `--disable-breakpad`、`--disable-crash-reporter`。结合 `48dcd79943` 查意图并验证用户参数与受管参数的顺序、冲突和覆盖规则。 / Verify switch precedence and the intended crash-reporting policy before changing the expectation. |
| 4 | [Playwright CLI](../../../crates/aleph-browser-provider/src/browser/playwright_cli.rs) · [截图暂存 / staging](../../../crates/aleph-browser-provider/src/browser/playwright_cli_backend.rs) | macOS 在解析 CLI 前返回 `LaunchFailed`，阶段为 `provider-containment`。验证实际拒绝且未启动进程。通过可控的进程接口或受支持平台保留超时、丢失会话、Refuse 重连与目录创建四项行为。 / Prove refusal before launch on macOS and retain all four positive behaviors on a supported path. |
| 2 | [Manager](../../../crates/aleph-browser-provider/src/browser/manager.rs) · `reap_idle` 和 `the_sweep_records` | 分别跟踪 CLI 调用、关闭与杀进程顺序，以及标签页 URL 写入。两项原断言未直接报告隔离错误，先验证是否同因。 / Trace close-before-kill and tab URL registration separately. A shared cause is unproven. |
| 1 | [共享扫描器 / scanner](../../../src/utils/source_scan.rs) · [Provider 引入点 / import](../../../crates/aleph-browser-provider/src/runtime.rs) · [Harness 预算 / budget](../../../src/harness/tests/budget.rs) | `budget.rs` 登记预期 1 处，实测 0。复核 `6d52966649` 的全文件计数变更，确认过期后收缩登记。用负对照验证仍能捕捉手写截断，复跑 Core、Provider 与 Harness。 / Check the full-file budget change before shrinking stale registrations. Prove detection still works in both consumers. |

交接复查（`c860881f60`）用相同 Rust 源码的 Core 测试产物单跑 `utils::source_scan::tests::no_module_hand_rolls_the_cfg_test_prefix_cut`，退出 101，`src/utils/source_scan.rs:2831` 同样报告 `budget.rs: 0 matching line(s), expected exactly 1`。按仓库 CI 命令单独编译并执行 Harness 预算，3/3 通过。这个故障跨两个 crate，修复共享扫描器时请验证两侧。 / On the merged tree the Core counterpart also exited 101 on the same stale-count assertion. The standalone Harness budget suite passed 3/3. Verify both consumers of the shared scanner.

目标是 Provider 整库 **零失败**，核对基线每个名称或等价替代，不增加忽略项。五个原忽略项包括一个独立 Chrome 元素点选测试和四个 Chrome MCP 集成测试。点选用上轮脚本复验。检查 MCP 夹具是否显式连接到隔离的 Chrome，满足 macOS 约束后再运行，禁止接入用户日常浏览器。分开报告默认运行与显式实机运行。

Target zero provider library failures, account for every baseline test and introduce no additional skips. Run the ignored selection test separately. Verify that the four Chrome MCP fixtures explicitly target an isolated browser before running them. Separate default and opt-in results.

## 第二优先级 · 完整授权路径 / Priority 2 · Full viewer path

上轮原生 WebSocket 用了测试后端，Provider 测试到广播接收与编码为止。真实 Chrome 点选只覆盖裁剪和页面变化。历史 Windows 记录证明当时能收 JPEG，仍需在当前版本验证仅控制权限的负例。

The native WebSocket previously used a test backend. The provider test stopped at reception and encoding. Chrome covered selection. The earlier Windows JPEG run does not establish the current control-only denial.

- 运行隔离的 Gateway、实际 Provider 进程和本地 Chrome 测试页。显式配置合法 viewer origin，走真实资源发布、所有者审批 `Safe`、签发、consume、exchange、WebSocket 认证与 Attach。记录 Provider 代次、文档代次、资源与帧序号，脱敏凭据。 / Exercise the complete authorized flow and record redacted generation and frame evidence.
- 用持续变化的同一目标验证 `Frames` 能收到可解码帧，`HumanInput`、`Navigate` 和二者组合都收不到画面。用可观测的状态响应和同时成功的正例证明连接与帧源有效。拒绝把断链、无帧源或单纯超时当作授权通过。 / Prove a live socket and active frame source for every denial using state responses and a positive control.
- 验证撤销后旧凭证失效，最后查看者退出后 Agent 仍能操作，处理 `Target.targetDestroyed` 后拒绝该目标修改，其他目标继续可用。检查重连不接收过时代次的帧。无界面时优先复用现有 QA 驱动。 / Check revocation, reconnection, stale epochs, release, destruction and unaffected siblings.

## 验证命令与范围 / Commands and scope

从本地主检出开始。分支名冲突时选择新的名称。首次整库失败后继续保留并分析日志。 / Start at the local repository root. Use a fresh name if needed. Preserve failed runs for diagnosis.

```bash
base=$(git rev-parse main)
git worktree add -b codex/browser-provider-verification .worktrees/browser-provider-verification "$base"
cd .worktrees/browser-provider-verification
export CARGO_TARGET_DIR="$PWD/target/verification" ALEPH_HOME="$PWD/target/verification-home"
export RUST_MIN_STACK=33554432 CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256
mkdir -p "$ALEPH_HOME" target/evidence
rustc -Vv
cargo fmt --version
graphify update crates/aleph-browser-provider/src
graphify update src/browser
graphify update src/gateway/browser_provider
cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1 >target/evidence/provider-base.log 2>&1
printf 'provider-base exit=%s\n' "$?"
grep -E '^test result:|^test .* \.\.\. (FAILED|ignored)' target/evidence/provider-base.log
```

从真实基线提取失败名逐个运行 `cargo test --locked -p aleph-browser-provider --lib -- --exact "$name" --test-threads=1`，确认每次恰好命中 1 项。修复后用独立的 `provider-final.log` 保存同一整库命令，再运行以下命令。 / Rerun each exact failure and require one match. Save the final suite separately and run the checks below.

```bash
cargo test --locked -p aleph-browser-provider --lib browser::live:: -- --test-threads=1
cargo test --locked -p alephcore --lib -- --test-threads=1 browser::live:: gateway::handlers::browser_viewer:: gateway::server::browser_viewer_ gateway::server::browser_live_runtime:: gateway::server::browser_provider_viewer
cargo test --locked -p alephcore --lib no_module_hand_rolls_the_cfg_test_prefix_cut
CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o target/evidence/harness-budget
target/evidence/harness-budget
cargo fmt --all -- --check
python3 qa/browser_live/check_docs.py --self-test
python3 qa/browser_live/check_docs.py
python3 qa/browser_live/check_memory.py --self-test
git diff --check "$base"
```

上轮合并后原筛选 162 项、双传输 12 项，共 **163** 项去重通过。Provider live 57 通过、1 忽略，单跑 Chrome 1 通过。保留这些用例。尽早安排 `cargo test --locked -p alephcore --lib` 整库验证，串行构建以控制内存。比较原有与新增失败，避免将无关子系统全部纳入本轮。按环境补 Linux 与 Windows 实机、远端 CI 证据，特别是支持受管 CLI 的正向路径。缺少授权或环境时继续其他验证，明确缺口，不为触发 CI 自行推送。先在本地证明门禁能捕捉回归，再决定是否扩大 CI。

Retain the 163 distinct Core browser tests, 57 provider passes and separate Chrome pass. Schedule the full Core library early. Distinguish existing failures from new regressions. Seek Linux, Windows and CI evidence where available, especially for managed CLI success. Report unavailable environments explicitly. Do not push to trigger CI. Validate new gates locally first.

## 参考资料 / Reference index

- **架构与边界 / Architecture** — [AGENTS](../../../AGENTS.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [红线 / Redlines](../../reference/REDLINES.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md) · [功能索引 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [Harness](../../reference/HARNESS_PHILOSOPHY.md) · [Harness 指令 / guidance](../../../src/harness/CLAUDE.md)
- **当前契约 / Current contracts** — [Browser Provider](../../reference/BROWSER_PROVIDER.md) · [Live Viewer](../../reference/BROWSER_LIVE_VIEWER.md) · [Design workflow](../../reference/DESIGN_WORKFLOW.md) · [Capability settings](../../reference/CAPABILITY_SETTINGS.md)
- **上轮 / Previous round** — [设计 / Design](../specs/2026-12-12-browser-issuer-fmt-design.md) · [计划 / Plan](2026-12-12-browser-issuer-fmt.md) · [验收 / Run](../runs/2026-12-12-browser-issuer-fmt.md) · [全部脚本与样本 / Scripts and samples](../runs/2026-12-12-browser-issuer-fmt/) · [Chrome](../runs/2026-12-12-browser-issuer-fmt/chromium.py) · [名称核对 / Name comparison](../runs/2026-12-12-browser-issuer-fmt/compare.py) · [最初遗留 / Original run](../runs/2026-12-12-agent-execution-permissions.md)
- **历史设计与平台证据 / Earlier designs and platform evidence** — [Provider 设计 / Design](../specs/2026-12-01-browser-capability-provider-design.md) · [实施 / Plan](2026-12-01-browser-capability-provider.md) · [验收 / Verification](../runs/2026-12-01-browser-provider-verification.md) · [跨平台跟进 / Cross-platform follow-up](../runs/2026-12-01-browser-provider-followup.md) · [原生工作区 / Workspace](../runs/2026-12-04-native-browser-workspace-evidence.md) · [设置 / Settings](../runs/2026-12-06-nsh-browser-settings-verification.md) · [macOS](../runs/2026-12-06-nsh-browser-settings-verification-macos.md) · [设计点选 / Selection](../runs/2026-12-10-design-mode-feedback-loop.md)
- **实现 / Implementation** — [签发 / Issuer](../../../src/browser/live/issuer.rs) · [组装 / Wiring](../../../src/gateway/server/browser_live_runtime.rs) · [路由 / Routes](../../../src/gateway/server/browser_viewer_route.rs) · [帧转发 / Frames](../../../src/gateway/server/browser_provider_viewer.rs) · [Gateway 进程管理 / Supervisor](../../../src/gateway/browser_provider/) · [IPC](../../../crates/aleph-browser-provider-ipc/src/) · [Provider live](../../../crates/aleph-browser-provider/src/browser/live/) · [协议 / Protocol](../../../shared/protocol/src/browser_live.rs)
- **实机与 CI / QA and CI** — [QA](../../../qa/README.md) · [Live prerequisites](../../../qa/browser_live/README.md) · [Live runner](../../../qa/browser_live/run.sh) · [Managed](../../../qa/browser_managed/run.sh) · [Dual engine](../../../qa/browser_dual/run.sh) · [Linux measurement](../../../qa/browser_provider/measure_linux.py) · [Linux NSH](../../../qa/browser_provider/verify_nsh_linux.py) · [Core CI](../../../.github/workflows/aleph-core-ci.yml) · [Repository contracts](../../../.github/workflows/repo-contracts.yml)
