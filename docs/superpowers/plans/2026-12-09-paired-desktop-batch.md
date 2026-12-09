# 配对桌面批处理实施计划 / Paired desktop batch implementation plan

[设计 / Design](../specs/2026-12-09-paired-desktop-batch-design.md) · [验证记录 / Verification](../runs/2026-12-09-paired-desktop-batch-verification.md) · `refactor/computer-use`

**目标 / Goal**。配对操作者一次提交已观察的引用动作。Core 按序授权、派发并保留回执。 / A paired operator submits an ordered set of observed references. Core authorizes, dispatches, and records each action.

## 1. 协议与 CLI / Protocol and CLI

- [x] 在 `shared/protocol/src/desktop_capability.rs` 新增 `BATCH`、`DesktopBatchRequest`、`DesktopBatchPlan`、`DesktopBatchAction`、`DesktopBatchObservation` 和 `DesktopBatchReceipt`。计划使用 `validated_json(&self) -> Option<Vec<u8>>` 校验长度、动作与可选观察并生成规范化 JSON。限制 16 步和 256 KiB，复用 `AxMutation`、`DesktopDelivery` 与 `DesktopEffect`。令 `DesktopActRequest::valid(&self) -> bool` 和批步骤共用动作形状校验。 / Add the batch method and request, plan, step, observation, and receipt types. Share validation with `DesktopActRequest` and reuse the existing mutation, delivery, and effect types.
- [x] 扩展 `interfaces/cli/src/commands/{cli_args,desktop}.rs`。`desktop batch --session ID --file PATH` 读取计划。`--file -` 读标准输入。客户端联系 Gateway 前校验。连接发出后丢失回包时返回请求 ID 与状态查询提示。 / Add the batch CLI. Read `--file -` from standard input and validate before connecting. On a lost reply after submission, return the request ID and a status recovery hint.
- [x] 扩展 `interfaces/cli/tests/desktop_cli.rs`。验证无效文件零连接，传输使用单条批 RPC，回包丢失后保留原 ID。运行 `cargo test --locked -p aleph-cli --test desktop_cli`。 / Cover input validation, the single batch RPC, and request ID recovery with the real CLI integration tests.

## 2. Core 接线 / Core wiring

- [x] 在 `src/gateway/desktop_capability/session.rs` 加入 `admit_batch(owner, request, validate_refs)` 和批次 ticket。保留已接纳请求的指纹与回执。单步与批次共用容量和写入席位，批内动作使用现有 action ticket。旧 ID 在新接纳条件前查询，参与者身份与接纳、提交、快照发布继续绑定。 / Add batch admission and a batch ticket. Share receipt capacity and the write reservation. Use existing action tickets for batch steps and look up prior requests before new admission checks.
- [x] 在 `src/gateway/desktop_capability/dispatch.rs` 注册批 RPC，复用现有原生动作 worker、快照发布和验证路径。持有席位直到可选观察完成。预检读取 Core 引用存储，实际派发逐步重新核对。 / Register the batch RPC and reuse the action worker, snapshot publication, and verification. Hold the reservation through the optional observation. Preflight Core references and recheck each action before it runs.
- [x] 扩展 Gateway 测试。批次用例覆盖重复提交、改参冲突、跨用户拒绝、单步和批次互斥、失效引用预检零写、关闭后保留状态未知的步骤，以及验证失败仍保留已交付前缀。保留现有原生提交撤权用例。 / Cover batch replay, conflict, ownership, exclusion, zero writes on invalid references, receipt retention after closure with an unknown step, and a retained prefix after observation failure. Preserve the existing native submission revocation test.

## 3. 原生验证、收敛与文档 / Native verification, cleanup, and docs

- [x] 在配对 CLI 回环夹具中对照逐步与整批提交，核对 16 步动作顺序。在 `desktop/windows/tests/uia_live.rs` 独立验证目标状态、前台焦点、指针与写入次数。保存原始样本、p50、p95、范围、调用数和源码行数。 / Compare 16 ordered actions through the paired CLI loopback fixture. Independently measure target state, foreground, cursor position, and writes in the owned Windows fixture. Record individual trials, latency, call counts, and source size.
- [x] 核对受管提供器的原生提交路径。保留原生提交保护，复用验证谓词的形状校验。编译受管提供器，并运行 Core 桌面与 Windows UIA 测试。 / Trace native submission in the managed provider. Keep its submission guards and share predicate shape validation. Build the provider and run the Core desktop and Windows UIA checks.
- [x] 更新 `docs/reference/{FEATURE_LOCATOR,DESKTOP_BRIDGE,WINDOWS_RUNTIME}.md`，记录计划格式、回执查询、后台支持、主动权限查询和历史 Escape 机制。在验证记录中保留复现步骤、样本与覆盖范围。 / Update the CLI references with the plan, receipt lookup, background support, active probe, and prior Escape mechanism. Record reproduction, samples, and coverage.
- [ ] 测量配对 Gateway 接原生控件时的端到端耗时，并单独测量热快照与原生单步延迟。 / Measure end-to-end latency with the paired Gateway and native controls, plus warm snapshot and single native action latency.

## 审查重点 / Review focus

- 旧 ID 和关闭或过期的会话共存时保持回执可查询。 / Receipt lookup survives session closure or expiry for the existing retention interval.
- 读到旧引用的批次与并发快照发布竞争时，提交前重新核对。 / Recheck references if a concurrent observation supersedes them.
- 断连后，已提交操作继续结算，后续步骤遵循首个失败停止的规则。 / A submitted operation settles after disconnect and the first failure stops the suffix.
- 动作与末尾观察的回执各自保留真实状态。 / Report actions and final observation independently.
- 新路径计时和对照都以夹具实际完成为准。 / Count timing trials only when the fixture confirms the intended task.
