# Zahir 分阶段重构实施计划 / Staged Zahir Refactor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal** — 让中断回合只在可核实的工作目录续跑，验证生产 MCP 生命周期，并用配对测量决定是否保留投影优化。 / Continue interrupted turns only with verifiable workspace identity, verify the production MCP lifecycle, and use paired measurements to decide whether to retain a projection optimization.

**架构 / Architecture** — ProjectStore 在路径进入 SQLite 前验证编码。执行请求、恢复记录与 Tool 准入携带同一语义的目录证据，ResumeCoordinator 使用已有日记与回合结算。MCP supervisor 继续拥有代际、进程和清理。 / ProjectStore validates encoding before paths enter SQLite. Execution requests, recovery records, and Tool admission carry workspace evidence with the same meaning. ResumeCoordinator uses the existing journal and turn settlement. The MCP supervisor owns generations, processes, and cleanup.

**技术 / Tech stack** — Rust、Tokio、Serde、SQLite、现有 Gateway QA 与 Rust 探针。 / Rust, Tokio, Serde, SQLite, the existing Gateway QA and Rust probe.

**设计 / Spec** — [2026-12-08-zahir-staged-refactor-design.md](../specs/2026-12-08-zahir-staged-refactor-design.md)

工作区修复、配对性能测量及 Windows MCP 检查的执行结果见实测报告。完整 MCP 生产夹具需要 Linux 环境。 / The evidence report records the workspace repair, paired measurements, and Windows MCP checks. The complete production MCP fixture requires a Linux environment. [实测报告 / Evidence report](../runs/2026-12-08-zahir-staged-refactor.md)

## 全局约束 / Global Constraints

- 工作在 `refactor/zahir` 的 `.worktrees/zahir`，Rust Core 持有状态与授权。动态能力用 Capability 契约。 / Work in `.worktrees/zahir` on `refactor/zahir`. Rust Core owns state and authorization. Dynamic operations use the Capability contract.
- 自动 Tool 重放仍限于 `memory_runtime_status({})`。保留当下授权、请求指纹、有效 lease 与尝试预算检查。 / Automatic Tool replay stays limited to `memory_runtime_status({})`. Retain checks for current authorization, request fingerprint, valid lease, and attempt budget.
- 保留普通目录、本地原始调用、无目录回合及独占 worktree 的现有处理。保持现有 SQLite 和事件协议可读。 / Preserve treatment of ordinary directories, original local calls, workspace-free turns, and owned worktrees. Keep existing SQLite data and events readable.
- 候选性能比较需同主机、同编译配置、同夹具交替各五轮。保留结果等价性与生产入口证据。 / Interleave five runs per variant with identical build configuration and fixture on one host. Record result equivalence and production-entry evidence.

## 审阅重点 / Review Focus

| 输入或时序 / Input or timing | 可观察结果 / Observable result |
| --- | --- |
| 同时存在原生非法编码目录和字面 `U+FFFD` 目录 / Both a native invalid-encoding directory and its literal `U+FFFD` alias exist | 原始调用留在原目录；错误绑定及自动续跑不访问另一目录。 / Original execution stays in its directory. Invalid binding and automatic continuation never enter the alias. |
| 旧绑定与新绑定文本相同 / Old and new bindings contain identical text | 旧绑定的歧义随队列和两个 marker 保留，只有授权重新绑定为以后的请求提供验证。 / Both markers and the queue retain a legacy binding's ambiguity. Authorized rebind verifies subsequent requests. |
| 记录属于未来版本 / A record uses a future version | 会话可读，开放回合通过中断结算，模型调用次数为零。 / The session stays readable, the open turn settles as interrupted, and the model receives zero calls. |
| 启动中的 MCP 代际被撤销，再有并发首调 / Retire a starting MCP generation while first calls contend | 旧代永不发布，清理回执与新代身份相符。 / The old generation never publishes. Cleanup receipts and new generation identity match their owners. |
| 缓存命中掩盖成员或 schema 退化 / Cache hits hide a member or schema regression | 各 scope 的成员、代际和 schema 一致，更新后的请求仍得到新结果。 / Members, generations, and schemas match by scope. Requests after an update receive the updated result. |

## Task 1: 项目绑定、队列与回合恢复 / Project binding, queue, and turn recovery

**文件 / Files** — `src/projects/store.rs` 持有数据库边界。`src/gateway/handlers/agent.rs` 选择可信目录。`src/sandbox/context.rs`、`src/gateway/execution_engine/{mod.rs,run_loop/mod.rs}` 与 `src/gateway/busy_queue/durable.rs` 携带目录及来源。`src/orchestrator/harness_bridge/runner_impl.rs` 写入第二个 `RunStarted`。`src/session/{events.rs,reduction.rs,tool_execution.rs}` 持久化并读取证据。`src/tools/scoped/dispatch.rs` 签发凭据。`src/gateway/resume_coordinator.rs` 决定回合能否续跑。验证扩充相邻单测及 `tests/resume_coordinator_integration.rs`。 / Test in the adjacent unit modules and the existing integration suite.

**接口 / Interfaces** — 本计划使用 `WorkspaceEvidence::{NoWorkspace, Verified { path: String }, Unverified, Unsupported}`，Serde 未知标签落入 `Unsupported`。`Option<WorkspaceEvidence>` 的 `None` 表示旧 marker，和显式 `NoWorkspace` 区分。`WorkspaceEvidence::capture(path: Option<&Path>) -> Self` 严格读取原生字符串。项目绑定以同一份数据库读取得到路径及验证位。`ExecWorkspace::UnverifiedDirectory(PathBuf)` 携带旧歧义绑定，加上该变体后 `.root()` 和现有文件作用域与 `Directory` 一致。`ReplayAttestation::V2` 沿用 `V1` 的指纹、owner、scope，工作目录改用 `WorkspaceEvidence`。 / Absent evidence denotes a legacy marker and differs from explicit `NoWorkspace`. Capture checks the native string losslessly. Project lookup reads path and verification together. Unverified directories retain the same live filesystem scope. V2 keeps the fingerprint, owner and scope and uses the same evidence type.

- [ ] 在 `src/projects/store.rs` 写 `workspace_binding_keeps_verified_literal_replacement_character` 和平台限定的 `workspace_binding_rejects_invalid_native_encoding`。断言旧行歧义、重新绑定后变为 verified、同名可见 alias 存在时拒绝非法目录、失败前后的绑定一致。 / Assert old ambiguity, authorized rebind verification, rejection with an existing alias, and unchanged prior state on failure.
- [ ] 运行 `cargo test --locked --offline -p alephcore --lib workspace_binding_`，确认测试在对应缺口上失败。 / Run the focused tests and observe the expected failure.
- [ ] 通过现有项目 schema 迁移增加 `workspace_path_verified` 列，旧行默认为 false。新绑定取得规范化、无损的文本后原子写入路径和验证位。`create`、`add_for`、`bind_workspace`、`find_by_path_for` 和 JSON 迁移使用同一无损转换。保留 JSON 迁移的旧记录语义，遇到不能无损写入的条目时沿用其迁移失败和重试处理，避免复制为 alias。 / Add a default-false column through the existing migration path. Atomically write the path and verification for new bindings. Share the lossless conversion across creation, binding, lookup and import. Preserve legacy provenance and let the existing migration failure path handle a path that cannot be represented.
- [ ] 在队列、两个运行写入者、凭据读取和恢复集成测试中覆盖旧普通路径、旧歧义路径、显式无目录、新的字面 `U+FFFD`、非法原生编码、未知版本。使用现有事件存储写入 marker 及悬空调用。断言歧义行记录一次中断结算及一次关闭，重启两次后模型与 Tool 均为零次，服务报告包含明确原因。旧队列与新未验证队列各断言一次永久结算和零次执行。正常对照仍使用原目录并遵守授权。 / Exercise both writers, the queue, attestation decoding and recovery with the same input matrix. Use the existing event store with a dangling call. Check single interruption and close, zero Tool or model calls over two boots, and the workspace reason. Verify once-only settlement and zero execution for legacy and explicitly unverified queue survivors. Valid controls resume in the original directory with authorization.
- [ ] 运行 `cargo test --locked --offline -p alephcore --lib workspace_evidence` 与 `cargo test --locked --offline -p alephcore --test resume_coordinator_integration workspace`，捕捉 marker 和恢复处的原行为。 / Run marker and integration targets and observe the original behavior.
- [ ] 从 `bound_workspace_of` 把未验证的旧 `U+FFFD` 绑定标为 `UnverifiedDirectory`。保持原生执行目录。通过现有 `ExecWorkspace` 传播来源，队列保存此标记。重建旧队列 payload 时把无来源的 `U+FFFD` 标为歧义。自动重新投递遇到歧义时使用队列现有的拒绝与结算链路，标明原因并发送可见反馈。无法无损持久化的原生请求使用既有进程内队列路径。 / Tag ambiguous bindings at selection and preserve native execution. Carry the tag through the durable queue. Treat older payloads with an ambiguous path accordingly. On automatic reinjection, use the queue's refusal and settlement path with a visible reason. Keep the existing in-process queue path for native requests that lack a lossless durable encoding.
- [ ] 写入 `RunStarted.workspace_evidence` 并透过 `RunStartFacts.workspace_evidence` 读取。普通路径保持旧 `project_root` 的无损表示。旧 marker 维护原解码方式，并单独拒绝无法证明身份的路径。两个写入者使用同一证据捕获逻辑，Tool 签发 V2，保留 V1 兼容分支。 / Carry evidence through the marker and reducer. Retain the lossless legacy path for ordinary directories. Classify ambiguous legacy paths separately. Both writers share capture semantics. Issue V2 and continue to read V1.
- [ ] ResumeCoordinator 在生产重放、尝试预算消费和模型 retrigger 之前校验目录证据。使用已有边界修补和 `abandon` 路径中断并关闭；在修补写入失败时保持后续 boot 可重试。V1 歧义凭据不可签发请求；V2 凭据与已校验的请求证据逐字段对比。 / Check workspace evidence before replay, attempt consumption and model invocation. Reuse boundary repair and abandon; preserve recoverability when settlement fails. Refuse ambiguous V1 attestations and compare V2 evidence against the verified request.
- [ ] 复跑上述测试及完整 `resume_coordinator_integration`。用隔离 Gateway 运行 `qa/resume_boundary/run.sh` 的 `replay-original`、`replay-claim`、`replay-entry` 和目录歧义用例，保留模型请求日志与日记结算证据。若环境缺少依赖，记录准确受阻命令和实际通过的替代层级。 / Rerun focused and full integration tests and the three replay fault stages plus the ambiguous-workspace case. Retain model and journal evidence and identify any environmental blocker precisely.
- [ ] 审阅旧行、并发重绑、队列重建及中断幂等性，然后提交目录修复。 / Review old data, concurrent rebind, queue recreation and interruption idempotency, then commit the workspace fix.

## Task 2: MCP 生产生命周期 / MCP production lifecycle

**文件 / Files** — `qa/mcp_provider/{README.md,drive.py,run.sh}` 与 `src/gateway/mcp_provider/supervisor.rs`。只有验收复现缺口时修改相应 owner 和测试。 / Change production owner code and tests only for a reproduced gap.

**接口 / Interfaces** — 现有被动 `ProviderRegistration`、MCP 管理与检查入口、`ensure_ready()` 和 supervisor 的退役回执。 / Existing passive registration, MCP management and inspection, `ensure_ready()`, and supervisor retirement receipts.

- [ ] 从 `qa/mcp_provider/README.md` 构建 Gateway 和侧车，使用 `scripts/stage_development_provider.sh <debug|release> mcp`。通过 `uv run --no-project --with 'websockets>=15' qa/mcp_provider/run.sh --gateway <gateway> --provider <staged-provider> --keep` 获取生产 fixture 证据；根据 Linux 专属依赖优先探测可用的隔离 Linux 运行环境。 / Stage the Gateway and sidecar and run the documented fixture in an available isolated Linux environment.
- [ ] 对照 fixture 断言与代码，逐项记录被动发现零启动、授权拒绝零启动、并发首调只启动一次、启动中退役不发布、旧代调用无效、清理失败没有假确认及成功清理回执。缺乏断言时用已有阻塞或代际替换夹具补齐覆盖。 / Record zero starts on discovery and denial, a single start under concurrency, no publication after retirement during start, stale-generation refusal, no premature acknowledgement on cleanup failure, and acknowledgement after cleanup. Extend existing lifecycle controls for any uncovered arm.
- [ ] 如果生产或 supervisor 测试复现行为差异，先补回归并复现，再在第一个失效判断处修复。复跑既有测试与生产夹具，记录明确受阻的环境检查。提交实际修复或验收扩展。 / Reproduce each failing behavior before fixing the first invalid decision. Rerun existing tests and the production fixture. Commit an actual fix or acceptance coverage change.

## Task 3: 性能边界、参考文档和结果 / Performance boundary, reference docs, and results

**文件 / Files** — `examples/zahir_projection_probe.rs`、`examples/zahir_projection_probe/checks.rs`、`src/capability/{backend.rs,projection_host.rs,zahir_facade.rs}`、`docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,MCP_CAPABILITY}.md`、`docs/research/aleph_modularization_plan.md`、`docs/research/Everything-externally-composable-is-a-Capability.md`，以及一份新的双语 run 记录。 / One new bilingual run record plus the listed probes, owners, references, and research docs.

**接口 / Interfaces** — 原生产 `describe`、`attach` 及 Gateway Tool 发现入口。每个样本保留 Tool 数量、schema 类别、scope、owner generation、结果成员和错误。 / Existing production `describe`, `attach`, and Gateway Tool discovery entry points. Match each sample's Tool count, schema class, scope, owner generation, members and errors.

- [ ] 运行 `cargo test --locked --offline -p alephcore --example zahir_projection_probe` 保全行为对照。冻结相同编译配置的基线探针二进制并记录版本、主机、构建参数与五轮输出。固定代码量范围为实际修改的生产 Rust 文件，测试 Rust/QA 与文档单列。 / Run the probe tests, freeze the baseline executable with its parameters and revision, capture five runs, and declare the changed-production-file size metric. Report test and documentation changes separately.
- [ ] 用采样剖析或 Rust 分配测量定位开销，记录方法与样本。在 Gateway 入口确认相同模式；仅隔离证据指向的一个变量。若无可归因候选，记录所用负载和测量边界。 / Profile CPU samples or allocations, identify the same cost through the Gateway entry point, and isolate one evidenced variable. Document tested load and limits if no candidate emerges.
- [ ] 用相同配置交替运行基线与候选五轮，先验证结果成员、schema、代际、错误和工作量，再列 p50、p95、各轮范围和 Gateway 结果。补一次 provider 状态改变后刷新结果的断言。生产收益可复现时保留候选；记录其余结果与回退。 / Interleave five runs per candidate and baseline. Check membership, schemas, generations, error and work counts before comparing p50, p95, run ranges and Gateway results. Assert refresh after provider changes. Retain the candidate if the production gain is repeatable and report the outcome otherwise.
- [ ] 依照检出代码更新参考文档，包括 MCP 被动注册、授权首调，Memory 生产转换、有限 Tool 重放与通用调度的边界。检查改动文档的相对链接。 / Bring references into agreement with passive MCP registration, authorized first use, production Memory transitions, bounded replay and general scheduling limits. Validate relative links.
- [ ] 记录对照项目的可复核出处、验收和性能表、删除与净行数、受阻项、前置提交和再现命令。复核全过程与独立分支差异后提交文档及得到证实的优化。 / Record verifiable reference sources, acceptance and benchmark tables, deletions and line deltas, blockers, revisions and reproduction commands. Review the changes in the isolated branch and commit documentation and proven optimizations.
