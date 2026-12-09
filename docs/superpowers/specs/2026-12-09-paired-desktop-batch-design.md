# 配对桌面 CLI 批处理 / Paired desktop CLI batches

2026-12-09 · `refactor/computer-use` · Baseline `e2b147c76a`

## 目标 / Goal

让 Agent 从辅助功能快照取得引用后，用一次 `aleph desktop batch` 提交一组有序动作。结果包括各步的交付回执，以及可选的末尾快照或验证。操作面以 agent-desktop 的 CLI 用法为主。Rust Core 持有授权、会话和回执，原生 Provider 报告后台操作能交付什么，Agent 根据结果决定下一步。

After reading an accessibility snapshot, an agent can send ordered actions with one `aleph desktop batch` call. The result contains per-action delivery receipts and an optional final snapshot or verification. The CLI follows the agent-desktop workflow. Rust Core owns authorization, sessions, and receipts. The native provider reports what it can deliver in the background. The agent decides how to proceed.

| 代码依据 / Source | 采用的做法 / Pattern applied in Aleph |
| --- | --- |
| [agent-desktop `e3d65c25f`](https://github.com/vercel-labs/agent-desktop/blob/e3d65c25fd9a5271b6cbc0c98b7761a4815377c0/src/batch/execution.rs#L83) | 会话内观察、按引用操作，回执按输入顺序返回。 / Observe within a session, act on references, and return results in input order. |
| [cua `c919f5f4a2`](https://github.com/trycua/cua/blob/c919f5f4a20274e55e6d0b8762d371dee80c198e/libs/cua-driver/rust/crates/platform-windows/src/input/delivery.rs#L12) | Windows 后台输入的可用性显式返回，可选的前台路径由调用方授权。 / Report Windows background delivery availability and require caller authorization for the foreground route. |
| [Orca `31eff247fa0`](https://github.com/stablyai/orca/blob/31eff247fa0717f8f86cafa87a225897c509b366/config/benchmarks/computer-use/trial_contract.py#L48) | 用目标夹具核对完成状态，同时测量对前台应用的影响。 / Check completion in the target fixture and measure disturbance to the foreground app. |
| [Aleph 的配对入口 / Aleph paired entry point](../../../src/gateway/desktop_capability/dispatch.rs) | CLI 已支持单步原生动作和独立验证。Agent 的桌面工具已有按序批处理与停止规则。 / The CLI supports single native actions and independent verification. The agent desktop tool already has ordered batches and stop rules. |

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **已选：Gateway 批处理 / Selected: Gateway batch** | 计划与回执归 Core 管理。每组任务提交一次，断连后查询原批次。需要扩展配对协议和会话内的提交状态。 / Core owns the plan and its receipt. A single request submits the sequence, and a reconnect can query the original batch. The paired protocol and session admission state need new variants. |
| CLI 本地编排 / CLI orchestration | 可较早复用现有 RPC 交付批量命令。每个步骤仍需往返，CLI 进程负责断连恢复。 / A batch command can ship using existing RPCs. Each step still takes a round trip, and the CLI process coordinates recovery. |
| 原生单步优化 / Native single-action optimization | 可以独立降低特定平台的单次动作或观察耗时。多步调用仍由 Agent 编排。 / Platform work can reduce individual action or observation latency. The agent still orchestrates each multi-step task. |

## 批处理契约 / Batch contract

- 入口是配对 `aleph desktop batch` 和已认证的 `capabilities.desktop.batch`。CLI 从一个文件或标准输入读取 JSON。使用现有的 `session_id`，并接受显式 `request_id`。CLI 可填入一个 ID，并在请求回包丢失时把 ID 交给调用方。`--json` 沿用版本化结果和退出码。 / The entry points are paired `aleph desktop batch` and authenticated `capabilities.desktop.batch`. The CLI reads JSON from a file or standard input. It uses the existing `session_id` and accepts an explicit `request_id`. The CLI can supply an ID and return it even if the reply is lost. `--json` follows the versioned result and exit codes.
- 计划由 1 至 16 个引用动作和可选的一个末尾观察组成，整体 JSON 输入上限 256 KiB。动作使用现有 `AxMutation` 的两种变体。末尾观察在快照和验证中二选一，沿用对应入口的目标范围和输入检查。CLI 入站时检查边界，Gateway 在申请回执和执行前独立检查完整输入。 / A plan has 1 to 16 reference actions and one optional final observation. The JSON input limit is 256 KiB. Actions use the two existing `AxMutation` variants. The final observation selects a snapshot or verification, using the existing input and scope checks for that operation. The CLI checks input bounds, and Gateway validates the full request before admission or execution.
- 接纳前检查结构、大小，以及全部引用当前是否属于该会话。复用 Core 的引用存储做这一步，避免触发原生调用。执行各步时重新检查引用和原生目标，因为前面的动作或其他观察可能使引用失效。接纳前检查失败时写入次数为零。执行中发现失效时保留已交付的前缀。 / Before admission, validate the shape, size, and current session ownership of every reference in the Core reference store. Each step rechecks the reference and native target because earlier actions or other observations can invalidate references. Admission failures produce zero writes. A reference that becomes stale during execution leaves the delivered prefix intact.
- 无法监测 Escape 的平台沿用现有单步授权。策略直接允许的动作仍可执行，需要运维批准的动作按既有路径拒绝。 / When the provider cannot monitor Escape, follow the single-action policy. Actions directly allowed by policy can proceed. Actions that require operator approval are refused through the existing path.
- 每个会话同时只接纳一个单步写调用或一个批次。会话在接纳批次时登记参数指纹，并占用现有的写入位置。批中的每一步沿用原生窗口复核、逐步审批、`ExecutionJournal` 和提交认领。批次结束才释放会话写入位置。状态更新在锁内完成，等待审批或原生响应时释放锁。 / Each session admits one single write or one batch at a time. When Core admits a batch, it records the request fingerprint and reserves the existing write slot. Each action uses the current native target checks, approval, `ExecutionJournal`, and submission claim. The batch releases the session write slot when it ends. State transitions take the lock, and waits for approval or native settlement release it.
- 结果按输入顺序返回每一步的已完成、未交付、交付未知或未开始状态，以及可用的效果证据和恢复提示。首个非成功动作终止后续步骤。所有动作成功交付后，Core 执行可选观察，并独立报告快照发布或验证结果。末尾观察失败时，已交付前缀保持可查询。 / The result carries ordered step states for completion, proven nondelivery, unknown delivery, or unstarted work. It includes available effect evidence and recovery hints. The first unsuccessful action stops the suffix. After the actions are delivered, Core runs the optional observation and separately reports the published snapshot or verification. If the observation fails, the delivered prefix remains queryable.
- 同会话同 ID 同参数返回已有批次状态。同 ID 不同参数返回 `request_conflict`。既有 ID 的判断先于新批次的引用、席位和容量检查。动作和批次沿用会话回执的保留时限与容量预算。末尾快照正文使用有界缓存，回执独立保留观察状态与恢复提示。通过 `desktop status --session <session> --request-id <id>` 查询状态。观察与会话关闭沿用现有入口。关闭、租约到期、撤权或 Escape 停止新动作。已认领的写入由原有提交边界结算，未知交付时保留现有按目标进程生效的提交围栏，并提示 Agent 重新观察，恢复判断由 Agent 作出。Gateway 重启后遵循现有会话过期语义，调用方从新会话和新观察恢复。 / The same ID and payload in one session return the existing batch state. A changed payload with the same ID returns `request_conflict`. Resolve an existing ID before checking references, write reservations, or capacity for a new batch. Actions and batches share the current session receipt lifetime and capacity budget. A bounded cache holds the final snapshot body. The receipt retains the observation status and recovery hint independently. Use `desktop status --session <session> --request-id <id>` to read the receipt. Observations and session closure use their existing entry points. Closure, lease expiry, revocation, or Escape stop new actions. The current submission boundary settles claimed writes. For unknown delivery, Core keeps the existing process-level settlement fence and prompts the agent to re-observe. The agent makes the recovery decision. A Gateway restart follows existing session expiry semantics, so callers recover from a new session and a new observation.

示例计划 / Example plan

```json
{
  "actions": [
    { "element": "<name-field-ref>", "mutation": { "kind": "set_value", "value": "Notes" } },
    { "element": "<save-button-ref>", "mutation": { "kind": "perform", "action": "AXPress" } }
  ]
}
```

## 原生调度与清理 / Native dispatch and cleanup

1. 先连通配对入口。把单步与批次的提交认领和回执构造收敛到现有 Gateway 入口。Agent 批处理和配对批处理共用可证实的错误判定与停止规则，各自沿用调用者授权。 / Connect the paired path first. Reuse the current Gateway code for write claims and receipts from single actions and batches. Agent and paired batches apply the same delivery and stop rules through their respective caller authorization.
2. 以 Windows 可控原生窗口为首个测量目标。使用前台见证窗口来确认语义操作保持后台。原生窗口身份、引用有效性、Provider 代际和回执状态在现有边界校验。全局指针由现有设置授权，当前台路径不可用时返回对应错误。 / Measure a controlled native Windows window first. Use a foreground witness window to verify that semantic actions stay in the background. Existing boundaries validate native window identity, reference validity, provider generation, and receipt state. The existing setting authorizes global pointer input. Route availability is part of the result.
3. 根据剖析调整快照和单步流程中的热点。先测相同 UIA/AX 语义下的 IPC、原生定位与验证成本。复用原生范围查询、遍历预算和 Windows UIA 缓存。保持窗口内写动作有序。 / Profile the snapshot and single-action paths before tuning them. Measure IPC, native lookup, and verification under the same UIA or AX semantics. Reuse native scope queries, traversal limits, and the Windows UIA cache. Keep writes ordered within the window.
4. 清理确认无调用者的代理接口与冗余 dispatch。首批位置为 `provider/platform.rs` 的非 Computer Use 投影和 `operations.rs` 的 `ActOnReference` 二次分派。逐个确认宿主消费者、Escape 和剪贴板路径后，用编译器检查与行为测试证明迁移完整。 / Remove unused proxy surface and duplicate dispatch after tracing their callers. Start with the non-computer-use projection in `provider/platform.rs` and the duplicate `ActOnReference` dispatch in `operations.rs`. Trace host consumers, Escape, and clipboard behavior, then verify the migration with compiler checks and behavior tests.

## 实测与验收 / Measurements and acceptance

| 验收项 / Acceptance item | 证据 / Evidence |
| --- | --- |
| 配对 CLI 与 Gateway / Paired CLI and Gateway | 实际 CLI 提交复用现有配对凭据。目标填两项并保存，Gateway 只接收一次批提交。分别测试重复 ID、改参冲突、会话并发、跨用户拒绝、预检失败和租约关闭。 / The real CLI submits through existing paired credentials. Two fields are set and saved through a single Gateway submission. Cover duplicate IDs, changed payloads, session concurrency, cross-user denial, preflight failure, and lease closure. |
| 回执与错误 / Receipts and errors | 确认拒绝、物理写入后的断连、撤权和验证失败。受控夹具核对实际写次数和后续未开始步骤。独立验证状态与动作证据均可查。 / Cover refusal, connection loss after a native write, revocation, and verification failure. The fixture checks native mutation counts and unstarted steps. Action evidence and verification are both queryable. |
| 后台操作 / Background operation | Windows 原生目标和见证窗口记录焦点、指针、前台输入、目标值和窗口归属。macOS 与 Linux 按可用原生会话报告对应覆盖范围。 / The Windows native target and witness record focus, pointer, foreground input, target value, and window identity. Report coverage for the native macOS and Linux sessions exercised. |
| 性能与代码量 / Performance and code size | 对同一主机、Release 配置和夹具交替运行基线与候选。冷启动、热快照、单步操作、同任务批量操作分别报告样本数、p50、p95 和范围。同步报告 CLI/IPC 调用数及相同模块的生产源码行数。保留逐次数据与复现命令。 / Alternate baseline and candidate on the same host, release profile, and fixture. Report sample counts, p50, p95, and range for cold start, warm snapshots, single actions, and matched batch tasks. Include CLI and IPC call counts and production source lines for the same modules. Keep trial data and reproduction commands. |

当前 Windows 基线通过 289 项桌面库测试、2 项配对 CLI 测试和 16 项 Windows AX 筛选测试。性能目标为关键场景提速 100 倍，代码量目标为可比口径减半。功能与正确性是本轮交付门槛。验收报告列出实际差异及测量范围。每种已修复故障优先通过结构或类型消除，再用行为回归覆盖剩余边界。 / The current Windows baseline passes 289 desktop library tests, two paired CLI tests, and 16 filtered Windows AX tests. The targets are a 100× speedup for key tasks and half the source size within the matched scope. The delivery gates are behavior and correctness. The acceptance report records measured changes and coverage. Use structure or types to remove each failure class where possible, then cover remaining boundaries with behavior tests.

实现后更新功能定位、CLI 合约和 Windows 后台能力文档。尤其要区分被动的 `capabilities.describe` 与会主动探测权限的 `desktop status`，并把旧 daemon Escape 记录标明为历史机制。 / Update the feature locator, CLI contract, and Windows background capability documentation. Distinguish passive `capabilities.describe` from the active permission probe in `desktop status`. Mark the old daemon Escape record as historical behavior. [Feature locator](../../reference/FEATURE_LOCATOR.md) · [Desktop bridge](../../reference/DESKTOP_BRIDGE.md) · [Windows runtime](../../reference/WINDOWS_RUNTIME.md)
