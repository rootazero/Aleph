# Aleph 下一轮计划：关闭 Core 验证缺口 / Aleph Core Verification Closure Plan

> **执行 / Execution** — 在新会话使用 `superpowers:executing-plans` 逐项执行。允许对不重叠的交付物并行，以及独立审阅。 / Use `superpowers:executing-plans` task by task in a new session. Parallel work requires disjoint deliverables. Independent review is allowed.

**目标 / Goal** — 关闭第二轮架构验收留下的 9 项既有 Core 失败，为每项留下可复现的原因、修复和回归证据。 / Close all nine inherited Core failures with reproducible causes, fixes, and regression evidence.

**架构 / Architecture** — 来源负责发布和生命周期，Rust Core 执行授权，Zahir 提供作用域访问，Harness 驱动模型回合，Plugin 管理扩展包。按每项现有权威修复，沿公共调用入口验证。 / Sources own publication and lifecycle, Core enforces authorization, Zahir provides scoped access, Harness drives model turns, and Plugins manage extension packages. Repair at the existing authority and verify through public entry points.

**技术 / Tech stack** — Rust、Cargo、Python 3、现有 Core tests 和 MCP Gateway 夹具。 / Rust, Cargo, Python 3, existing Core tests and Gateway MCP fixtures.

**依据 / References** — [架构设计 / Architecture design](../specs/2026-12-11-aleph-composition-architecture-pass-2-design.md) · [第二轮实测 / Pass two evidence](../runs/2026-12-11-aleph-composition-architecture-pass-2.md) · [9 项完整测试名 / Nine exact test names](../runs/2026-12-11-aleph-composition-architecture-pass-2/core-baseline-failures.csv) · [子系统路由 / Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [新会话 Prompt / New-session prompt](2026-12-11-aleph-core-verification-handoff.md)

## 起点与约束 / Starting point and constraints

- 从新会话的本地 `main` 建立干净的 `.worktrees/<branch>/`。`d4c4081d3fd5d905ebb3c524af37058b49dc4b95` 是已合入的产品验收锚点，在新检出记录实际 HEAD，并确认包含此提交。采集同一检出的基线。 / Branch from local `main` into a clean `.worktrees/<branch>/`. Record actual HEAD, verify it includes the acceptance anchor above, and capture a baseline from that checkout.
- 保留现有授权、session 事件兼容、归属与租约撤销、MCP 默认暴露边界。任何对默认暴露或会话语义的有意变更先取得确认。 / Preserve authorization, session-event compatibility, ownership and lease revocation, and default MCP exposure boundaries. Confirm intentional changes to default exposure or session semantics.
- 每个失败按证据归类，按最低成本的永久修复收口。涉及文档时同步维护中英双语的现有入口。 / Classify each failure by evidence and choose the smallest permanent repair. Keep existing bilingual entry points current when behavior changes.
- 第二轮的计数是筛选执行次数，筛选间可能重叠。比较时分别报告通过、失败、忽略和跳过。 / Prior counts are per-filter executions, with possible overlap. Report passes, failures, ignored tests, and skips separately.

## 1. 冻结基线 / Freeze the baseline

- [ ] 记录 HEAD、工具链、平台和测试产物 SHA-256。构建 Core lib 测试一次，以 CSV 的完整名称逐项执行。保留同一目录下的逐项状态和日志。 / Record HEAD, toolchain, platform, and test binary SHA-256. Build Core library tests once and run each CSV name exactly, saving exit codes and logs together.
- [ ] 将结果与第二轮的 `FAIL → FAIL` 比较。若当前用例已经通过，查明是**语义已修复**还是**测试消失**。通过状态来自恰好执行 1 项的输出。 / Compare against the previous `FAIL → FAIL`. For a passing current case, identify whether behavior was fixed or the test disappeared. A passing case must report exactly one test executed.

```bash
mkdir -p .superpowers/core-verification
cargo test --locked -p alephcore --lib --no-run --message-format=json \
  > .superpowers/core-verification/core-build.jsonl
# Select the executable from compiler-artifact with target.name=alephcore and profile.test=true.
RUST_MIN_STACK=33554432 "$CORE_TEST_BIN" "$CASE" --exact --test-threads=1
```

日志存放在隔离 worktree 的忽略目录。基线与候选的 lib 测试均从各自源码根目录执行，源码扫描用例依赖 `CARGO_MANIFEST_DIR`。 / Keep logs in an ignored directory in the worktree. Run each baseline and candidate library binary from its own source checkout. Source-scanning tests depend on `CARGO_MANIFEST_DIR`.

## 2. 修复执行与持久化契约 / Repair execution and persistence contracts

| 当前失败 / Observed failure | 入口 / Entry points | 验收 / Acceptance |
| --- | --- | --- |
| Fork 提示事件清单期待 `ToolCallRequested`，实际包含 `ToolExecutionTracked`。 / Fork event inventory expects `ToolCallRequested` and sees `ToolExecutionTracked`. | `src/agents/subagent_spawner/fork/tests.rs`、同级 fork 组装、`src/session/events.rs` | 用同一 Tool 轮次验证现有持久事件和兼容旧记录能生成正确提示，有序成对呈现调用与结果。先查两个事件在 reader、writer 和 prompt 中的语义，再决定生产逻辑或断言修复。 / Check that current and supported legacy records reconstruct the ordered call and result. Trace both event meanings through writers and readers before changing production or the assertion. |
| Special terminal 夹具缺 Tool journal，现有调用失败。 / Special terminal fixture lacks the Tool journal and invocation fails. | `src/capability/special_tests.rs`、`src/capability/zahir_facade.rs`、`src/tools/scoped/dispatch.rs` | 经正式 journal 装配的合法调用成功，旧捕获拒绝，拒绝分支无 handler 进入。保留 journal 缺失时的失败约束。 / Authorized invocation with the real journal wiring succeeds. Stale capture is refused without handler entry. Preserve the missing-journal failure boundary. |
| Tool 单项超限被条件提交失败中断。 / Conditional Tool commit failure masks Tool budget recovery. | `src/harness/tests/task10_wiring/mod.rs`、`src/harness/agent/act.rs`、`src/session/` | 用支持真实条件提交语义的 fixture 证明超限成为 Tool error，回合继续。用实际存储或等价原子实现验证重复或过期写入的拒绝。 / Verify with conditional-commit semantics that overrun becomes a Tool error and the turn continues. Use real storage or equivalent atomic semantics to verify refusal of duplicate or stale writes. |
| Code Worker 输出形状为 JSON 字符串，测试期待对象。 / Code Worker output is a JSON string where the test expects an object. | `src/tools/scoped/tests.rs` 的 `r1a`、`src/tools/scoped/dispatch.rs`、`src/capability/code_workers/` | 按 producer、canonical Tool result、模型或 Gateway consumer 逐层核对契约。在正确的一层断言内容及 wire shape，并验证 `run`、`session`、`checkout`、`project`、`code_scope`。 / Trace producer, canonical result, and model or Gateway consumer. Assert content and wire shape at the right boundary, including `run`, `session`, `checkout`, `project`, and `code_scope`. |

- [ ] 按上表逐项执行 RED、因果定位、最小修复和 GREEN，每条验证调用相邻入口。每个可独立验收的修复单独提交。 / For each row, capture RED, establish cause, apply the smallest repair, and capture GREEN with neighboring coverage. Commit each independently verifiable fix.

## 3. 核实来源权威和默认暴露 / Validate source authority and default exposure

| 当前失败 / Observed failure | 入口 / Entry points | 验收 / Acceptance |
| --- | --- | --- |
| Slot census 报 `SkillsProvider` 的全局 `INSTALLED`。 / Slot census reports the global `SkillsProvider` `INSTALLED`. | `src/capability/census.rs`、`src/skill/provider/mod.rs`、实际安装和读取调用点 / actual installer and callers | 按进程内共享状态与生命周期权威定位。优先复用现有 owner 或 Slot 契约。用现有消费入口验证未安装、安装与卸载或所有者失效的行为，census 可捕获未来等价旁路。 / Identify lifecycle authority and reuse an existing owner or Slot contract where possible. Verify uninstalled, installed, and retired or owner-expired states at existing consumer entry points, and preserve census detection of equivalent bypasses. |
| 默认 MCP 列表新增 `code_worker_status`。 / Default MCP list now includes `code_worker_status`. | `src/gateway/mcp_face/config.rs`、`src/gateway/mcp_face/mod.rs`、`src/tools/` 中 Tool 注册 / Tool registration | 查引入提交、元数据和实际调用授权，确认默认可见性契约。实机核验默认目录、显式暴露和共享令牌规则，断言无额外工具泄露。 / Trace the introducing commit, metadata, and authorization. Verify the intended default list, explicit exposure, and shared-token rules through the real endpoint, including absence of extra Tools. |
| MCP 持久化替换失败测试在旧绑定上得到 `None`。 / MCP persisted replacement failure test gets `None` for the old binding. | `src/mcp/manager/test_support.rs`、`src/mcp/manager/handle.rs`、现有 typed provider 实现 / existing typed provider implementation | 先证明旧定义和目录已成功发布，再注入可控持久化失败。观察旧定义和 generation 的既定失败语义，目录无半发布，旧权限语义完整。 / Establish that the old definition and catalog were published before injecting persistence failure. Verify the existing definition and generation guarantees, no partially published catalog, and intact authorization semantics. |

- [ ] 每项记录生产来源、测试修改理由和正负例。MCP 入站与出站使用各自的夹具和真实入口。 / Record the owning source, rationale for any test change, and positive and negative controls. Use the respective real entry points and fixtures for inbound and outbound MCP.

## 4. 固化审批停放与释放 / Enforce approval park and release

- [ ] 在 `src/tools/scoped/tests.rs` 复现两个 census 失败，核对 `src/sandbox/workspace/{approval,mod}.rs` 和 `src/tools/scoped/dispatch.rs`。区分实际发起审批的位置和写入停放与释放事件的边界。 / Reproduce both census failures and distinguish the approval entry from the durable park and release boundary in the named files.
- [ ] 将正确性固化在已有 API 的类型约束或配对运行时用例中，收窄剩余源码门禁。正例验证 `park → approved → effect` 和 `park → denied` 且无 effect。负例移除一次 stamp 或 release，证明门禁或运行时断言拒绝。 / Encode the invariant in an existing API or paired runtime tests, with a narrowly scoped remaining source gate. Verify `park → approved → effect` and `park → denied` with no effect. Remove a stamp or release in a negative control and confirm detection.
- [ ] 运行两个 exact tests、`cargo test --locked -p alephcore --lib sandbox::workspace::` 与 `cargo test --locked -p alephcore --test parked_gate_integration`。 / Run both exact tests, the workspace test filter, and the parked-gate integration target.

## 5. 集成验收与后续准入 / Integration acceptance and follow-up gate

- [ ] 对候选重新构建，逐项记录 9 项结果并复跑第二轮 12 个筛选。结果表每行包含测试全名、基线与候选、归因、修复方式和证据路径。更广的 Core suite 若实际执行，单列其结果。 / Rebuild the candidate, record the nine exact outcomes, and rerun the 12 prior filters. Report exact test names, baseline and candidate, cause, repair type, and evidence. Report broader Core results separately if run.

  ```text
  capability::  tools::registry::  tools::scoped::  harness::  session::events::
  clarification::  gateway::mcp_face::  memory::runtime::
  tool_only_wasm_discovery_stays_cold_without_mounting_a_vm
  agents::subagent  mcp::manager::  gateway::execution_engine::run_loop::tests::
  ```

- [ ] 复跑 [repository contracts](../../../.github/workflows/repo-contracts.yml)、`cargo test --locked -p alephcore --example zahir_projection_probe` 和 `cargo test --locked -p aleph-harness-runtime -p aleph-slot-api -p aleph-mcp-provider`。对 MCP 行为改动重跑 [MCP 真实入口夹具](../../../qa/mcp_face/README.md)。 / Rerun repository contracts, the projection probe tests, and the three runtime crates. For MCP behavior changes rerun the live fixture at its normal entry point.
- [ ] 若触及 Gateway 网络或发现 LAN 异常可复现，固定同一台机器、端口、配置、环境和工具链，对比 bin-only 与 bin+example 冻结产物。记录 SHA、监听、LAN `/health` 和鉴权阶段，`SKIP` 单列。无法复现时如实记录；确认生产问题才入修复计划。 / If Gateway networking changes or the LAN anomaly reproduces, compare frozen bin-only and bin+example artifacts on the same host, ports, config, environment, and toolchain. Record hashes, listening state, LAN health, and auth outcomes. Report SKIP separately. Schedule a repair only when a production issue is established.
- [ ] 有行为或入口变化时更新 `FEATURE_LOCATOR.md` 和相应 reference。新增运行回执并提交，校验链接及 `git diff --check`。 / Update `FEATURE_LOCATOR.md` and the relevant reference when behavior or entry points change. Commit a run receipt and check links and `git diff --check`.
- [ ] 验收条件是九项 exact 结果均绿、相关筛选与门禁无新增失败、安全或兼容不变量有证据。若改变热点路径，沿用第二轮交替采样方法，报告 p50、p95、工作量、输出等价和范围。下一项性能优化由真实 workload 的剖析结果决定。 / Acceptance requires nine exact passes, no new failures in relevant filters and gates, and evidence for security or compatibility invariants. If a hot path changes, reuse the paired benchmark method and report p50, p95, load, output equivalence, and ranges. Choose the next optimization from a measured real workload.
