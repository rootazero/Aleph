# Aleph Context 热路径与恢复设计 / Hot path and recovery design

## 意图与范围 / Intent and scope

减少一次 Think 为构造和评估模型请求付出的 CPU、存储和内存成本，缩小重复代码，并让工具原文回取、折叠恢复、缓存计量及其边界能从真实调用链验证。100× 加速和生产代码减半是优化目标。最终逐项报告同等行为下的实测结果和未达差距。范围包括 `src/context/` 及直接连接它的 Harness、Session、工具输出、配置和诊断代码。

Reduce the CPU, storage, and memory cost of preparing and assessing a model request in Think. Eliminate duplicate paths and verify result recovery, fold recovery, and cache accounting through normal entry points. Treat 100× speed and 50% fewer production lines as optimization targets and report the measured outcome and remaining distance at equivalent behavior. The scope is `src/context/` and its direct Harness, Session, tool-output, configuration, and diagnostics integration.

## 方案与取舍 / Approaches and trade-offs

| 顺序 / Order | 交付与代价 / Delivery and cost |
| --- | --- |
| 先收敛热路径，用户已选 / Hot path first, selected by the user | 先量各阶段成本，收敛请求计量和复用现有连线。只有历史读取或重放在候选版仍为主要 CPU 或 I/O 成本时，才进入活跃请求视图设计与验证。 / Measure each stage, unify request measurement, and reuse existing integrations. Proceed to active prompt view design and validation when storage reads or replay still dominate candidate CPU or I/O. |
| 先改历史读取 / History reads first | 用事件位置和折叠记录建立活跃请求视图。第一阶段就承担持久恢复、旧记录和并发读写的兼容性成本。 / Start with an active view derived from event positions and folds. The first delivery takes on compatibility for durable restoration, legacy rows, and concurrent writes. |

| 对照 / Reference | Aleph 映射 / Aleph mapping |
| --- | --- |
| context-mode `521531e8`，以来源索引原文并按回复预算截取 / Source-scoped indexing before reply selection | 复用 `ToolResultStore`、SQLite FTS 和 `ctx_search` 的最终 JSON 预算。覆盖原文持久化、可调用回取引用和权限内查找。范围以 Aleph 的 caller、session 和 epoch 为准。 / Reuse `ToolResultStore`, SQLite FTS, and the final JSON budget in `ctx_search`. Verify durable originals, recovery references and authorized search using Aleph caller, session, and epoch boundaries. |
| billion-context `a392b529d`，从折叠与事件生成请求视图，按实际请求和 usage 归因 / Rebuilds requests from the original history and fold state and attributes usage against the actual request | 复用 Session 账本、推理投影、Provider 计量、缓存监测和惰性折叠账本。测试固定前缀、变化尾部、重试，以及无法判断的供应商缓存归因。 / Reuse the Session ledger, reasoning projection, provider metering, cache monitor, and on-demand fold ledger. Verify stable prefixes, changing tails, retries, and cases where provider cache attribution is unavailable. |

## 阶段 1，连线、基线和计量 / Stage 1, integration, baseline, and measurement

1. 从 `b0021e2e2e` 回放同一组确定性会话，先运行既有 Context 测试、配置连线审计及 `qa/context_slim` 的适用模式。用真实 Gateway 和记录请求体的本地 mock provider 建立端到端基线，再归因 Think 的存储读取和解码、事件投影、压力估算、preflight/折叠及序列化。阶段计量优先复用已有 tracing，缺口由可复跑的测量夹具补齐。 / Replay the same deterministic sessions on `b0021e2e2e` and run the existing Context tests, wiring audit, and applicable `qa/context_slim` modes. Use the real Gateway and a local mock provider that records request bodies. Attribute Think time to storage reads and decoding, event projection, pressure estimation, preflight or fold, and serialization. Reuse existing tracing and fill missing observations with a reproducible fixture.
2. 将 `src/context/budget/mod.rs` 的估算结果与有副作用的预算决策明确区分。使用当前 provider reasoning 投影统一估算系统提示、工具定义、消息及分类拆分。在当前 Think 内，仅在实际输入和估算参数相同时复用。预算消费阶段仍以当前校准状态生成压力。更新 `last_pressure`、发布诊断和改变 breaker 的时机与次数按现行行为验证。使用现有预算对象与 Context Fabric 连线。 / Separate estimation from budget decisions that publish or change state. Estimate system, tool definitions, messages and category totals from the current provider reasoning projection. Reuse within the current Think when inputs and estimator parameters are equivalent. Derive the pressure at consumption using current calibration. Verify timing and frequency of `last_pressure`, diagnostics and breaker changes against current behavior. Reuse the existing budget and Context Fabric integration.
3. 将是否改写消息的事实沿现有 native/plugin preflight 和折叠出口传回。可验证的替换或追加在同一调用边界内更新计量，任何无法证明等价的路径重新估算，无须为确认复用而比较全量消息。保护尾部计入既有提醒及回取，覆盖末步提示、成功与无效折叠、插件失败和取消。逐个审计 `directive.rs`、`think.rs`、预算的旧计算入口，仅清理已证实无调用者或已归并的分支。 / Carry the fact of message mutation through the existing native/plugin preflight and fold outcomes. Proven replacements or appends update measurement at the mutation boundary. Recompute whenever equivalence is uncertain, without comparing the whole prompt to enable reuse. Include existing reminders and recall in tail protection and cover final-step hints, effective and ineffective folds, plugin errors, and cancellation. Audit old entry points in the budget, `directive.rs`, and `think.rs` and remove superseded or unused branches.
4. 沿现有工具输出管线验证保留原文、作用域、截断和持久化失败。优先修复能在真实入口复现的错误，使用当前 Capability 契约及权限校验。用已实现的 `context.breakdown`、CacheMonitor 和 `core/fold-economics` 交叉核对。只有证据表明现有原文、最终结果、估算 token 或 provider usage 的分项不足时，再补有明确消费者的连线。 / Trace the current output path and verify original retention, scope, truncation, and persistence failures. Fix reproducible through-entry-point defects using the current Capability and authorization paths. Cross-check `context.breakdown`, CacheMonitor, and `core/fold-economics`. Extend an existing integration for a concrete consumer when evidence shows a gap in the separation of original output, final result, estimated tokens, or provider usage.

## 阶段 2，按瓶颈推进 / Stage 2, driven by the bottleneck

长会话中若历史读取或重放仍是正常请求路径耗时最大的阶段，并在至少五组配对回放中持续复现，则进一步验证从已有事件序号、批次和折叠位置物化活跃请求视图的收益。Session Store 和 Session actor 提供状态与写入顺序，Harness 消费其读视图。初次加载、旧记录、视图失效或异常恢复允许使用现有严格重放。重点覆盖连续折叠、重启、并发追加、同 ID 不同 turn、乱序工具回复、工具执行收据、用户任务锚点和供应商推理重放。若主耗时落在别处，记录数据并在当前 Context 边界内优先修复测到的主因。更改持久化 schema、授权模型或公开协议需单独批准。

When history reads or replay remain the largest stage on a normal long-session request over at least five paired replays, validate the benefit of materializing an active prompt view from existing event sequences, batches and fold locations. The Session Store and actor own state and write ordering. The Harness consumes the read view. Use existing strict replay on cold start, legacy data, invalidation, or recovery as needed. Cover successive folds, restart, concurrent append, call ID reuse across turns, out-of-order replies, execution receipts, the initiating user task, and provider-specific reasoning replay. If a different stage dominates, record the evidence and prioritize that measured bottleneck within Context. A persisted schema, authorization model, or public protocol change requires separate approval.

## 验收与永久修复 / Acceptance and durable fixes

- 测试短会话、长会话、大工具结果、中日韩文本和代码、图片、推理签名、有无折叠、重启续跑及 Context opt-out。逐版比较受影响协议实际模型请求的消息顺序和内容、稳定前缀、工具配对、保护尾部、取消与恢复行为。对批准修复的行为差异用独立断言覆盖。 / Exercise short and long history, large tool output, CJK and code, images, reasoning signatures, folded and unfolded state, restart, and Context opt-out. Compare real request content and order, stable prefixes, tool pairing, protected tails, cancellation, and recovery for affected protocols. Assert intentional fixes separately.
- 同机同构建配置、相同数据和 mock provider 响应。基线与候选交替，预热后每个场景至少五对，保存原始样本和失败。按阶段及端到端报告中位数和样本范围，记录估算完整扫描次数、读取的事件数与字节数、峰值内存、实际出站体积与 provider usage 字段。固定 mock usage 用于验证连线，真实供应商缓存收益须有对应 usage 证据。 / Use the same machine, build configuration, data, and mock response. Alternate baseline and candidate, retain at least five post-warmup pairs per scenario, and keep samples and failures. Report phase and end-to-end medians and observed ranges, full estimation passes, event rows and bytes read, peak memory, outbound bytes, and provider usage fields. Fixed mock usage verifies the integration. Evidence from actual provider usage is required for cache savings claims.
- 固定行数统计清单，分别报告 `src/context/` 与纳入改动的调用文件，区分生产代码、测试和夹具，并核对每处删除是否有现行入口承接。测试发现缺陷时优先让设计或类型排除无效状态，再用现行入口的自动验证覆盖。 / Freeze the line-count manifest and report `src/context/` and touched integration separately, with production code distinguished from tests and fixtures. Verify that each deletion has a surviving entry point. Prefer designs or types that exclude invalid states, then use automated checks through normal entry points.
- 修正 `FEATURE_LOCATOR.md` §2 的压力、触发阈值与模型预算锚点，以及 `AGENT_LOOP_CONTEXT_BUDGET.md` 的 Think 调用名和实际连线，随最终代码核对相关参考页。提交在 `.worktrees/context-layer` 的 `refactor/context-layer`。 / Correct pressure, trigger, and model budget anchors in `FEATURE_LOCATOR.md` §2 and the Think name and call chain in `AGENT_LOOP_CONTEXT_BUDGET.md`. Verify related references against the resulting code. Commit on `refactor/context-layer` in `.worktrees/context-layer`.

## 交给实施者的选择 / Decisions left to the builder

计量对象的 Rust 形状、旧 API 的兼容封装、可复用的夹具和 profiler 由实施者决定。固定测试内容与计数口径，再采候选数据。诊断数据沿既有边界传递，避免暴露提示或工具原文。跨系统动态发现、调用或替换继续使用已有 Capability 入口。

The builder chooses the Rust representation, compatibility wrappers, fixtures, and profiler. Freeze workload and counting rules before collecting candidate samples. Keep diagnostics within current boundaries without exposing prompts or original tool content. Continue using the existing Capability entry points for dynamic discovery, invocation, or replacement.
