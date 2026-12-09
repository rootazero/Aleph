# Zahir 分阶段重构 / Staged Zahir refactor

## 目标 / Goal

Zahir 应让用户在 provider 替换或 Gateway 重启后得到一致、可解释的调用结果。Rust Core 持有权限、所有权与会话状态。可动态发现、调用、替换、订阅或管理的操作通过 Capability 契约暴露。首批工作沿生产入口交付能独立验证的修复，并建立可复跑的性能与代码量基线。

Zahir should give users consistent and explainable call outcomes after provider replacement or Gateway restart. Rust Core owns authorization, ownership, and session state. Dynamically discoverable, callable, replaceable, subscribable, or manageable operations use Capability contracts. The first work uses production entry points, delivers independently verifiable fixes, and establishes repeatable performance and code-size baselines.

提速 100 倍与生产代码减半是整个项目的探索目标。每份结果注明指令、检出提交、测量范围和原始证据。首批验收以行为和实测结果为准。

A 100× speedup and a 50% reduction in production code are project goals. Each result records the commands, commits, measurement scope, and raw evidence. First-batch acceptance depends on observed behavior and measurements.

## 方案选择 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 分阶段收敛，已选 / Staged convergence, selected | 复用生产授权、启动、撤销与恢复入口。先修补已定位的身份边界，用验收和剖析决定后续合并。 / Reuse production authorization, startup, revocation, and recovery. Fix the identified identity boundary first. Use acceptance tests and profiles to decide what to consolidate. |
| 优先统一生命周期 / Shared lifecycle first | 可以更早验证 MCP、Memory 与插件能否共用接口。首批改动会同时影响三个所有者及其关闭顺序。 / Tests a common interface earlier. The first change would affect three owners and their shutdown ordering. |

## 对照依据 / Reference evidence

| 参考 / Reference | 机制和映射 / Mechanism and fit |
| --- | --- |
| cordis-rs `9722d6844abe` | Fiber 串行变更，一代资源拥有自身效果，清理完成才结算生命周期操作。将该保证映射到 MCP supervisor 已有的代际和清理回执。 / A Fiber serializes transitions. A generation owns its effects. Lifecycle completion waits for cleanup. Apply this guarantee through the MCP supervisor's existing generations and cleanup receipts. [Lifecycle ADR](https://github.com/dshbox/cordis-rs/blob/9722d6844abe46567a22f18e4a2d7bae95825319/docs/adr/0029-lifecycle-commits-complete-and-critical-sections-are-closed.md) |
| Cordis `6b5d9a2e74f3` | 必需服务的实现身份与修订控制 Fiber 刷新。Aleph 已用自己的注册发布、provider 状态和代际验证可见性及执行资格。 / Required service identity and revision drive Fiber refresh. Aleph uses registry publications, provider state, and generation to verify visibility and eligibility. [Fiber](https://github.com/cordiverse/cordis/blob/6b5d9a2e74f3be7ba7b711228310eddf0f5f2dba/packages/core/src/fiber.ts#L405) |
| Pi Durable `8d91521bf51a` | 持久化请求身份、阶段决定和允许重放的输入。合并写入后发布结果。沿 Aleph 的 SQLite 事务、`ReplayAttestation` 和现有尝试预留落地。 / Persist request identity, phase decisions, and inputs eligible for replay. Publish after atomic commit. Use Aleph's SQLite transactions, `ReplayAttestation`, and existing attempt reservation. [Durable specification](https://github.com/earendil-works/pi/blob/8d91521bf51a18cb362bfc651ea483bcc92a6914/packages/durable/docs/spec.md) |
| DeepSeek Harness `841f76d3c519` | Cordis vendor 补丁维护卸载及依赖刷新顺序。会话从追加日志恢复，并补齐中断回合。Aleph 对应入口是 MCP supervisor 和 `ResumeCoordinator`。 / Vendored Cordis preserves unload and dependency refresh ordering. Session recovery reconstructs history and closes interrupted turns. Aleph uses the MCP supervisor and `ResumeCoordinator` for these respective operations. [Vendor changes](https://github.com/deepseek-ai/deepseek-harness/blob/841f76d3c51966375ebed9b25512ebce4ac02079/vendor/README.md#patches) · [Crash recovery](https://github.com/deepseek-ai/deepseek-harness/blob/841f76d3c51966375ebed9b25512ebce4ac02079/docs/subsystems/persistence.md#crash-recovery-preserves-an-interrupted-turn) |

## 首批设计 / First batch

1. **在首次持久化时保护工作目录身份。** 项目目录绑定先验证规范化路径，再写入现有项目存储。非 UTF-8 路径无法写入该文本契约，绑定请求返回明确错误。对正常本地调用已经使用的原生路径，保留执行、准入与结算。生产 `RunStarted` 的写入者记录三种状态：没有工作目录、已验证的无损目录、无法核实的目录。Tool 重放凭据沿用同一份工作目录证据。新持久记录区分有可靠来源的字面 `U+FFFD` 和旧记录中的歧义。旧的无歧义路径沿用当前行为，旧的歧义绑定须经授权重新绑定才可获得验证。旧记录、未验证绑定或显式不可恢复状态导致目录身份存疑时，恢复协调器为未决调用记录中断结果，结束该回合的自动续跑，并给出可见原因。允许用户在确认目录后重新发起。现有凭据、存储、日记和授权仍负责重放判定。生产自动 Tool 重放限于 `memory_runtime_status({})`，要求当前授权、原请求证据、有效 lease 和未消费的尝试预算。 [绑定](../../../src/projects/store.rs) · [运行记录](../../../src/session/events.rs) · [签发](../../../src/tools/scoped/dispatch.rs) · [恢复](../../../src/gateway/resume_coordinator.rs)

   **Protect workspace identity at its first persistence boundary.** Validate the canonical project path before writing a binding to the existing project store. The text contract returns an explicit binding error for paths outside UTF-8. Original local calls that already use such native paths retain execution, admission, and settlement. Production `RunStarted` writers record one of three states: no workspace, a verified lossless workspace, or an unverified workspace. Tool replay attestations use the same workspace evidence. New persisted records distinguish verified literal `U+FFFD` from ambiguity in older records. Unambiguous legacy paths keep their current behavior. Ambiguous legacy bindings acquire verification through an authorized rebind. When a legacy record, an unverified binding, or an explicit unrecoverable state makes the directory identity uncertain, recovery settles pending calls as interrupted, ends automatic continuation of the turn, and reports the reason. The user can confirm the directory and submit again. Existing credentials, storage, journals, and authorization continue to decide replay eligibility. Production automatic Tool replay remains limited to `memory_runtime_status({})` and requires current authorization, original request evidence, a valid lease, and an unused attempt. [Binding](../../../src/projects/store.rs) · [Run record](../../../src/session/events.rs) · [Issuance](../../../src/tools/scoped/dispatch.rs) · [Recovery](../../../src/gateway/resume_coordinator.rs)

2. **验证并加固已有生产生命周期。** 以 MCP 为首个动态 provider。用已有 Gateway 启动与管理入口检查被动发现、并发首调、启动途中退役、旧代失效及清理确认。对每个复现的缺口，在原持有者中修复第一个失效的判断。共享逻辑须有至少两个现有调用点、相同语义和一组行为测试。迁移调用者后，同一提交删除已替代逻辑。Memory runtime、MCP supervisor 和插件管理器各自拥有其资源和清理职责。 [MCP supervisor](../../../src/gateway/mcp_provider/supervisor.rs) · [生产验收](../../../qa/mcp_provider/run.sh) · [架构约束](../../reference/REDLINES.md)

   **Verify and harden the existing production lifecycle.** MCP is the first dynamic provider. Exercise passive discovery, concurrent first use, retirement during startup, generation revocation, and cleanup receipts through existing Gateway startup and management entry points. Fix each reproduced gap at the first failing decision in the current owner. Shared code requires at least two existing callers, identical semantics, and behavior tests. Delete superseded code in the same commit as the caller migration. Memory runtime, the MCP supervisor, and the plugin manager own their resources and cleanup. [MCP supervisor](../../../src/gateway/mcp_provider/supervisor.rs) · [Production acceptance](../../../qa/mcp_provider/run.sh) · [Architecture constraints](../../reference/REDLINES.md)

3. **测量后再优化发现路径。** 复跑 `describe` 和 `attach` 的现有探针。保持 Tool 数量、schema、scope、返回成员、owner generation 和编译配置一致。用剖析选择可以降低生产等待或分配的改动，再以同一套探针和 Gateway 入口对照。若生产测量没有可复现的收益，提交基线、剖析与对照结论。只有源码和测试都证明某段代码已无调用者或存在等价实现时，才删除它。 [探针](../../../examples/zahir_projection_probe.rs) · [投影测试](../../../examples/zahir_projection_probe/checks.rs)

   **Measure discovery before optimizing it.** Run the existing `describe` and `attach` probes with the same Tool counts, schemas, scopes, members, owner generations, and build configuration. Use a profile to choose a change that can reduce allocation or production latency. Compare the change through the same probes and a Gateway entry point. If production measurements show no repeatable gain, deliver the baseline, profile, and comparison. Delete code once source inspection and tests establish that it has no callers or that a replacement preserves its behavior. [Probe](../../../examples/zahir_projection_probe.rs) · [Projection tests](../../../examples/zahir_projection_probe/checks.rs)

## 验收和文档 / Acceptance and documentation

| 验收 / Check | 通过条件 / Pass condition |
| --- | --- |
| 路径与持久记录 / Paths and stored records | 测试无项目、可逆路径、原生非法编码、字面 `U+FFFD`、旧版歧义凭据、未知版本，以及有损转换后的对应目录恰好存在。覆盖项目绑定和两个生产写入入口，验证原调用、日记、自动重放、中断结算和模型续跑。 / Cover no project, a lossless path, invalid native encoding, literal `U+FFFD`, ambiguous legacy evidence, unknown versions, and an existing directory at the converted path. Exercise project binding and both production writers. Verify the original call, journal, automatic replay, interrupted settlement, and model continuation. |
| 生产行为 / Production behavior | 运行生产重放的已有故障注入检查以及 MCP 生命周期验收。覆盖授权拒绝、并发尝试、旧代 lease 和清理失败。记录每一项通过、失败或受阻的证据。 / Run the existing replay fault injection and MCP lifecycle acceptance checks. Cover authorization refusal, concurrent attempts, stale leases, and cleanup failure. Record each check as passed, failed, or blocked. |
| 性能和删除统计 / Performance and deletion accounting | 在同一主机用相同构建配置交替运行基线和候选，至少各五次。记录 p50、p95、各轮范围、工作与错误计数及剖析结果。提前声明 scope，列出合并及删除文件、生产代码净行数、测试代码净行数。 / Interleave at least five runs per revision on the same host with identical build settings. Record p50, p95, ranges, completed work, errors, and profiling evidence. Declare the code scope in advance and record consolidated or deleted files, net production lines, and net test lines. |
| 文档 / Documentation | 按当前检出校对 `FEATURE_LOCATOR.md`、`ARCHITECTURE.md`、`MCP_CAPABILITY.md` 和相关研究段落。记录 MCP 冷启动接线、生产 provider 状态转换，以及有界重放与通用调度的范围。 / Check `FEATURE_LOCATOR.md`, `ARCHITECTURE.md`, `MCP_CAPABILITY.md`, and the relevant research sections against the current checkout. Record production MCP lazy activation, provider transitions, and the boundaries of bounded replay and general scheduling. |

首批生产范围包含现有 Tool 发现、MCP 生命周期与受限重放。跨 owner 改造、扩大自动重放范围、通用持久任务调度和其他 Capability kind 需要各自的生产证据和追加设计。实现计划决定测试放置位置、内部类型命名和剖析手段。

The first batch covers existing Tool discovery, MCP lifecycle, and bounded replay. Cross-owner changes, broader automatic replay, general durable scheduling, and other Capability kinds require their own production evidence and design. The implementation plan determines test placement, internal type names, and profiling tools.
