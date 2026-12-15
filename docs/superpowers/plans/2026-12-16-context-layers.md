# 可重建会话上下文实施计划

> **执行要求**　使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans` 逐项实施，使用 `- [ ]` 跟踪进度。

**目标**　完整保存获准留存的历史，支持替换即时上下文实现，压缩后继续同一次运行。

**架构**　Rust Core 管理事件日志、原文对象、授权和有条件的折叠提交。Context Fabric 提供可替换算法。做梦机制只使用单独获准的证据。

**技术栈**　Rust、Tokio、SQLite、WASM、Context Fabric、NSH Panel、Desktop IPC、Gateway Web v1、Python 测试夹具。

**设计依据**　[已批准的设计](../specs/2026-12-16-context-layers-design.md) 对应 `1ddf7e33b4`，基线为 `02cd0daac0`。

## 全局约束

- 仅在 `.worktrees/context-layers` 下的 `feat/context-layers` 分支操作。禁止修改主分支、破坏性迁移和推送。
- 原文受删除、脱敏和分支规则约束。禁止扩大授权或额外记录隐藏推理。
- 采用架构 B 和超窗策略 A。关闭时不调用 L1。保留完整交互组，不生成隐式摘要，不把 68% 写死为触发阈值。
- 保留 `session_compact`、`session_decompress`、`ctx_search`、`/compact`、`/compress`、`session.compact`。授权归 Core。执行结果未知时禁止自动重试。
- 同一 Core 先在离线状态验证 IPC，再并行验证配对 Web 与 IPC，关闭 Gateway 后继续验证 IPC。
- 沿用现有模型设置和重试上限。选择 DeepSeek 时仅使用 Flash 系列。代码注释使用英文，本次新建文档只写中文。编译限内存、单作业，禁止并行运行 Cargo。

## 审阅重点

1. T2、T4 验证编辑分支复用旧范围时，缓存摘要也无法恢复已删除内容。
2. T1、T3 验证超大 Unicode 工具输出之后的修正得到保留，分页拼接与原始 UTF-8 字节一致。
3. T4、T5 验证摘要期间撤权会使迟到结果失效。
4. T7 验证两次有副作用的调用之间发生压缩，提交后即使崩溃也不重复操作。
5. T9、T10 验证重连时重复进度事件或切换会话不会导致界面一直显示运行中或泄露内容。

---

## 文件职责与执行约定

T1–T2 负责原文存储和授权回放，T3–T5 负责投影、策略和原子提交，T6–T7 接入工具和模型请求，T8 处理记忆来源，T9–T10 负责进度和验收。各项共用会话版本与测试协议。文件清单限定默认提交范围，新模块在相邻 `mod.rs` 注册。新增类型随首次定义它的模块创建，优先复用已有同义类型。

从工作树根目录运行。每个夹具使用独立临时目录，在测试进程中重定向 `HOME` 和 `ALEPH_HOME`，隔离共享技能状态，保留工具链路径。前后测量使用相同构建配置与依赖版本。运行 `git submodule status`，如构建需要，在本地展开锁定的 `plugins` 和 `skills`，保留子模块提交指针。先检查内存，以下函数只在执行期定义。Rust 测试筛选必须至少命中一例。

```bash
limited_cargo() {
  systemd-run --user --scope -q -p MemoryHigh=8G -p MemoryMax=11G -p MemorySwapMax=1G \
    flock "$(git rev-parse --absolute-git-dir)/context-build.lock" env CARGO_BUILD_JOBS=1 cargo "$@"
}
core_test() { limited_cargo test -p alephcore --lib "$1" -- --test-threads=1; }
```

缺少用户作用域时采用等价的控制组限制。证据保存于忽略目录 `graphify-out/verification/`。只暂存当前任务文件，执行 `git diff --cached --check`，再用 `git commit -m` 按指定标题和明确路径提交。先确认失败来自预期断言或缺失接口，环境故障单独处理。测试中小写场景变量由各项夹具生成，以断言为验收条件。

### T1 保存工具原文并建立基线

**文件**　修改 `src/tools/result_store.rs`、`src/tools/result_processing.rs`、`src/tools/scoped/dispatch.rs`、`src/harness/agent/act.rs`、`src/session/events.rs`。测试位于 `src/tools/result_store.rs`。新建 `qa/context_layers_dual.py` 复用 `qa/auto_mode_dual.py` 和 `qa/auto_mode_gateway.py` 中的夹具。

**接口**　复用 `ToolResultStore::for_session` 和 `read_call_blob`，定义 `RawRef { call_id: String, tool: String, digest: String, bytes: u64 }`、`ToolResultStore::archive_raw(&self, call_id: &str, tool: &str, body: &str) -> std::io::Result<RawRef>` 和 `read_raw(&self, source: &RawRef) -> std::io::Result<String>`，放在 `result_store.rs`。基线采集命令为 `python qa/context_layers_dual.py SERVER OUTPUT --baseline`。

- [ ] 复用 `desktop_core`、`fixture_env`、配对客户端和脚本提供方，建立 T1 命令行入口。固定合成输入并对序列化字节计算哈希。T10 拒绝比较哈希、模型配置或构建配置不同的结果。基线仅记录旧行为。
- [ ] 修改产品前用 `limited_cargo build -p alephcore --bin aleph-server` 构建。以 `target/debug/aleph-server` 和 `graphify-out/verification/before` 为基线命令的两个参数，采集短文、长文、Unicode 工具与运行中追加要求四类请求。保存提供方载荷、单调时钟耗时、请求字节、令牌计数来源、缓存计数、峰值常驻内存、命令、模型、夹具哈希及结果。基线失败先排查环境。
- [ ] 添加 `raw_archive_roundtrip`，断言 `assert_eq!(read_back, original); assert!(foreign_read.is_err()); assert!(tampered_read.is_err()); assert_eq!(effect_calls, 1);`。覆盖不同会话的同名调用、非法路径、写入中断、索引清除和脱敏。
- [ ] 运行 `core_test raw_archive_roundtrip`，确认因缺少归档接口而失败。
- [ ] 在入境处理前捕获获准留存的序列化结果，复用会话持久存储，原子写入并核验摘要值。保留原始授权参数和附件引用，通过兼容旧记录的可选字段或关联来源事件把 `RawRef` 绑定到持久结果。检查 `act.rs` 结算时未经过作用域处理的路径。写失败时保留执行回执并显式标出缺口。文件路径不能作为授权依据。
- [ ] 运行 `core_test raw_archive_roundtrip` 和 `core_test result_store`，应全部通过。
- [ ] 按指定路径提交 `context: preserve scoped tool sources before admission`。

### T2 构建授权原文视图

**文件**　新建 `src/session/raw_view.rs` 并编写测试。修改 `src/session/mod.rs`、`src/session/store.rs`、`src/session/service.rs`、`src/session/in_process.rs`、`src/session/actor.rs`、`src/session/projection.rs`。

**接口**　使用 T1 的 `RawRef` 和 `read_raw`，复用 `SessionId`、`SessionEventRecord`、`SessionError` 和 `with_fold_recovery`。定义 `RawRevision { head: u64, generation: u64, branch: String }`、`RawSnapshot { revision: RawRevision, events: Vec<SessionEventRecord>, gaps: Vec<(u64,u64)> }`。已有调用方授权后异步调用 `SessionService::raw_snapshot(&self, id: &SessionId) -> Result<RawSnapshot, SessionError>`。正文按需读取。

- [ ] 添加 `raw_view_legacy_and_edit`，断言 `assert_eq!(seqs, vec![1,2,5]); assert!(!text.contains(erased)); assert_eq!(missing.gaps, vec![(2,2)]);`。夹具含经核验的旧折叠 1–2、已编辑或删除的 3–4、仍有效的 5。覆盖无归属记录、序号复用、原文对象丢失、回滚、会话执行器重启和跨会话拒绝。
- [ ] 运行 `core_test raw_view_legacy_and_edit`，确认因缺少快照而失败。
- [ ] 在同一分支的一致性读取中只重建活跃原文和有压缩见证的退休记录，复用恢复证据与事件解码。排除摘要及遥测，保留回放元数据和调用标识。按留存规则在真实删除时使派生记录、索引和正文失效。不得扩大 `get_events` 或运行回放的访问范围。
- [ ] 运行 `core_test raw_view_legacy_and_edit` 和 `core_test fold_recovery`，应全部通过。
- [ ] 按指定路径提交 `session: expose verified canonical history without reviving edits`。

### T3 选择性折叠与原文滑窗

**文件**　新建 `src/context/compact/view.rs` 并编写测试。修改 `src/context/compact/mod.rs`、`src/context/compact/folds.rs`、`src/context/compact/event_snap.rs`、`src/harness/agent/prompt.rs`。

**接口**　使用 T2 快照与已有 `FoldRecord`。`ViewFold` 保存原始范围、标识、生成者版本、来源摘要值、子折叠和摘要正文。`ViewBudget` 包含扣除固定开销的输入额度、必需序号集和提供方成本函数。`project(raw: &RawSnapshot, folds: &[ViewFold], budget: &ViewBudget) -> Result<ProjectedView, ViewError>` 返回有序提示行、省略范围、用量和候选区间。空折叠集使用原文。`ViewError::RequiredOverCapacity` 携带所需与可用令牌数。

- [ ] 添加 `view_projection_boundaries`，断言 `assert_eq!(visible_ids, [1,2,5,6]); assert_eq!(omitted, [(3,4)]); assert!(crossing.is_err()); assert_eq!(expanded, original);`。固定目标 1 和修正 2，设置超大闭合组 3–4、最新组 5–6。覆盖嵌套、循环、混合归属、重复标识、未配对结果、活跃附件、审批、恰好放下和必需内容超窗。分页拼接须逐字节一致。
- [ ] 运行 `core_test view_projection_boundaries`，确认因缺少投影器而失败。
- [ ] 按原序投影已验证完整区间，每段只出现一次。先配对助手调用和结果，再保留必需项及最新连续完整组。超窗且可恢复的组换为授权分页引用，计入引用开销。必需内容超窗明确报错。摘要保持历史权限。复用前缀边界检查，允许折叠未结束运行中更早的闭合组。
- [ ] 运行 `core_test view_projection_boundaries` 和 `core_test event_snap`，应全部通过。
- [ ] 按指定路径提交 `context: project verified folds and whole raw exchanges`。

### T4 统一能力开关与插件降级

**文件**　修改 `src/context/fabric.rs`、`src/context/fabric/runtime.rs`、`src/context/fabric/tool_admission.rs`、`src/extension/capability.rs`、`src/extension/context_adapter.rs`、`src/builtin_tools/context_plugin.rs`、`src/tools/scoped/dispatch.rs`。测试位于 `src/context/fabric/runtime_task3_tests.rs`。

**接口**　复用 `AuthenticatedCaller` 和现有描述符授权。定义 `ContextMode::{Off,BuiltinAllowed,PluginOnly}`、`PolicySnapshot`，后者携带模式、归属、授权版本和会话策略版本。异步实现 `ContextFabric::policy_for(&self, caller: &AuthenticatedCaller) -> Result<PolicySnapshot, ContextFabricError>`。通过现有 Core 会话设置或事件持久化选择，默认 `BuiltinAllowed`。通过需确认的 `context_plugin` 操作和能力发现入口提供开关。

- [ ] 添加 `view_policy_matrix`，断言 `assert_eq!(off_calls, (0,0)); assert_eq!(replacement_calls, (1,0)); assert_eq!(no_provider_view, raw); assert!(!late_result_applied);`。分别统计工具入境、预检、压缩阶段的外部与内置调用。覆盖内置摘要失败、未授权、超时、取消、撤权、卸载、同名重挂、会话切换和重启。
- [ ] 运行 `core_test view_policy_matrix`，确认因缺少策略而失败。
- [ ] 优先解析已授权的 Replace，再按开关决定是否调用内置实现，保留 Compose 和 Interceptor 顺序。关闭后绕过缓存折叠和内置精简，仍执行独立安全检查。区分原文回退和确定性截断。缓存键包含分支、归属版本、策略和来源摘要值。取消不启动回退。禁止向插件发送未授权内容。
- [ ] 运行 `core_test view_policy_matrix` 和 `core_test context::fabric`，应全部通过。
- [ ] 按指定路径提交 `context: enforce one switch and authorized replacement policy`。

### T5 原子提交并去重

**文件**　新建 `src/context/compact/commit.rs` 并编写测试。修改 `src/context/compact/mod.rs`、`src/context/compact/manual.rs`、`src/context/compact/fold_ledger.rs`、`src/session/{events,store,service,in_process,actor}.rs`。

**接口**　接入 T2–T4。`FoldProposal` 携带会话、请求标识、原文版本、策略快照、来源摘要值、`Vec<ViewFold>` 和前后令牌估算。异步接口 `SessionService::commit_folds(&self, proposal: FoldProposal) -> Result<FoldReceipt, SessionError>` 返回请求标识、已提交版本、范围及节省量。复用 `emit_batch_with_effect` 并通过 `BatchEffect` 实现条件写入。同一请求只提交一次。

- [ ] 添加 `view_commit_atomic`，断言 `assert_eq!(retry, first); assert_eq!(new_retirements, 0); assert_eq!(after_conflict, before); assert_eq!(revoked_commits, 0);`。模拟双写入者、追加修正、撤权、取消、单个非法范围、零收益以及提交后确认前重启。
- [ ] 运行 `core_test view_commit_atomic`，确认因缺少事务而失败。
- [ ] 锁外计算，提交与策略变更串行化，在写入边界复核版本和摘要值。先查相同的已授权请求，再判断版本过期。相同请求标识配不同输入时拒绝。版本化折叠和回执共同追加，原文保持有效。兼容旧读取路径，避免重复计量。重启后重建有效折叠集，失败保持原视图。
- [ ] 运行 `core_test view_commit_atomic` 和 `core_test context::compact::manual`，应全部通过。仅对新的写入调整原有退休断言。
- [ ] 按指定路径提交 `session: commit versioned fold sets atomically`。

### T6 接入状态、压缩、展开、检索和检查

**文件**　修改 `src/builtin_tools/{mod,context_plugin,decompress,ctx_search}.rs`、`src/builtin_tools/sessions/compact_tool.rs`、`src/executor/builtin_registry/{definitions,groups,registry/tool_registry_impl,builder/optional_tools,builder/constructor/mod}.rs`、`src/gateway/handlers/session/db_handlers/modify.rs`、`src/gateway/execution_engine/slash_command.rs`。测试位于 `src/builtin_tools/sessions/compact_tool.rs`。

**接口**　接入 T3–T5。新增只读 `context_status`，支持按可选折叠标识检查详情。`SessionCompactArgs` 在原有指令之外接受可选 `ranges` 和 `revision`。`context_status` 返回用量、估算标志、可用范围、排除原因、版本和已授权元数据。扩展搜索与解压的可选来源及深度参数，保留旧默认值和返回字段。

- [ ] 添加 `view_tool_contract`，断言 `assert_eq!(old_args.ranges, None); assert_eq!(revision_after_expand, revision_before); assert_eq!(rpc_savings, tool_savings); assert!(foreign_search.is_err());`。为各斜杠命令别名、RPC 和工具使用相同但独立的夹具。覆盖单层展开、直达原文、索引历史与大输出检索、关闭状态和缺少见证。
- [ ] 运行 `core_test view_tool_contract`，确认因缺少范围参数而失败。
- [ ] 通过现有能力机制注册，身份由宿主注入。手动入口共用提案构造与回执转换。摘要按历史数据校验。分页与排序前先做授权过滤。明确返回跳过或关闭原因，手动请求不修改开关。将实际工具描述同步到发现入口。
- [ ] 运行 `core_test view_tool_contract` 和 `core_test builtin_registry`，应全部通过。
- [ ] 按指定路径提交 `tools: expose range-aware context operations through existing clients`。

### T7 运行中控制操作与真实请求

**文件**　修改 `src/harness/agent/{act,think,prompt,control}.rs`、`src/harness/agent.rs`、`src/context/compact/{manual,directive,rescue,compactor}.rs`、`src/memory/session_compactor/prepare_history.rs`。新建 `src/harness/tests/context_view.rs`，在 `src/harness/tests/mod.rs` 注册。

**接口**　接入 T2–T6。在 `act.rs` 定义 `control_groups(names: &[&str]) -> Vec<std::ops::Range<usize>>`，按原序分组并将每次压缩控制操作独立成组。每次尝试都向提供方请求构造器传入 T3 投影。`ExecutionJournal` 仍是执行记录的权威来源。

- [ ] 添加 `view_continue_same_run`，断言 `assert_eq!(groups, [0..1,1..2,2..3]); assert_eq!(executed, ["first","last"]); assert_eq!(finish_count, 1); assert_eq!(run_before, run_after); assert!(next_payload.contains(correction));`。依次执行有副作用的工具、压缩、另一个有副作用的工具，覆盖摘要期间追加要求、取消、提交后崩溃、结果未知、已完成回答、子运行、溢出、无收益区间、关闭及插件故障。逐项检查下一请求只包含一份选定内容，关闭时 L1 调用次数为零。
- [ ] 运行 `core_test view_continue_same_run`，确认分组缺失或载荷不符。
- [ ] 先结算前序普通工具，压缩不等待自身和后续调用。保护开放交互，写入最终回执后继续剩余调用，全部配对后再推理。复用增长提示、运行中消息和预算压力信号。过期输入重新装配，仅在预算改善且次数未达上限时重试溢出请求。已完成回答不得重发。
- [ ] 运行 `core_test view_continue_same_run`、`core_test reactive_compaction` 和 `core_test harness::tests::budget`，应全部通过。追踪调用方后移除重复回退、分段或退休路径，保留其他调用方使用的会话压缩行为。清理后重测。
- [ ] 按指定路径提交 `harness: continue after ordered context controls without replay`。

### T8 原文与做梦来源

**文件**　修改 `src/memory/store/raw_memory.rs`、`src/memory/store/markdown/raw_memory.rs`、`src/memory/compression/service.rs`、`src/memory/dreaming/mod.rs`、`src/memory/notes/ingest/apply.rs`、`src/session/in_process.rs`。测试位于 `src/memory/compression/service.rs` 和 `src/memory/dreaming/mod.rs`。

**接口**　使用 T2 来源标识，在授权队列元数据中加入可选 `RawSourceKey { session: String, branch: String, seq: u64 }`。保留旧序列化、时间、命名空间、处理及纠正规则。旧记录缺字段仍可读。

- [ ] 两组测试都加入 `view_memory_sources`，断言 `assert_eq!(evidence_count, 1); assert_eq!(note_source, original_key); assert_eq!(private_tool_bytes_seen, 0); assert_eq!(raw_after_processing, raw_before);`。在实时提炼和做梦阶段重放同一来源，覆盖重复折叠、关闭记忆、已授权附件和未经授权的新归档正文。
- [ ] 运行 `core_test view_memory_sources`，确认因缺少来源信息而失败。
- [ ] 将已有授权生产者绑定到稳定来源键，入库去重并保留事实出处。排除派生进度、折叠记录和工具遥测。混合检索与记忆模式独立于 L1，清理队列不得删除原文。
- [ ] 运行 `core_test view_memory_sources` 和 `core_test compress_to_notes_excludes_tool_invocation_telemetry`，应全部通过。
- [ ] 按指定路径提交 `memory: preserve authorized source identity through dreaming`。

### T9 共享进度与重连

**文件**　修改 `src/harness/callback.rs`、`src/harness/agent/think.rs`、`src/gateway/execution_engine/helpers.rs`、`src/gateway/session_projector.rs`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/modules/chat/ContextVial.tsx`。新建 `interfaces/panel/modules/chat/contextProgress.ts` 和 `interfaces/panel/modules/chat/contextProgress.test.ts`。

**接口**　复用 T5 回执和现有窗口占用计量。`ContextProgress` 包含会话、运行、请求、版本、阶段、前后用量、估算标志和脱敏原因。`reduceContextProgress(previous: ContextProgress | null, next: ContextProgress, session: string): ContextProgress | null` 仅用于展示，以服务端状态为准。

- [ ] 添加 `view_progress_reconnect`，断言 `assert.equal(afterDuplicate.phase, 'committed'); assert.equal(foreign, null); assert.equal(activeIndicators, 1);`。覆盖延迟到达的运行事件、跳过、失败、取消、重启、排队和用量校正。Core 增加 `view_progress_redaction`，断言 `assert!(!wire.contains(secret));`。
- [ ] 运行 `nsh test interfaces/panel --filter contextProgress` 和 `core_test view_progress_redaction`，确认因缺少进度而失败。
- [ ] 两条通道复用工具与运行事件封装及订阅，按已提交状态发布最终进度，重连后恢复。界面以中英文提供同一项无障碍进度展示，包含用量、省略、失败与续跑状态。排除正文和凭据。界面不自行判断续跑。
- [ ] 重复上述两条命令，均应通过。运行 `nsh test interfaces/panel --filter vialLevel`，在 T10 检查桌面和窄屏渲染。
- [ ] 按指定路径提交 `panel: display scoped context progress across transports`。

### T10 双通道验收、对比和文档

**文件**　扩展 `qa/context_layers_dual.py`，新建 `qa/test_context_layers_dual.py`、`docs/superpowers/runs/2026-12-16-context-layers.md`。更新 `docs/reference/{FEATURE_LOCATOR,CONTEXT_PLUGINS,AGENT_LOOP_CONTEXT_BUDGET,MEMORY_SYSTEM}.md`。

**接口**　使用 T1 命令行入口与 T6–T9 通信行为。最终运行省略 `--baseline`。以夹具、通道、运行和请求为键保存 JSON 证据。仅保存合成夹具与脱敏证据。

- [ ] 添加 `test_context_layers_dual`，断言 `assert ipc_run == web_observed_run; assert side_effects == 1; assert post_shutdown_ipc; assert off_summary_calls == 0; assert recovered_bytes == original_bytes`。使用刻意破坏的轨迹，验证过期终态进度、重复调用、跨会话泄露和原文变化都能被检测到。
- [ ] 运行 `python -m unittest discover -s qa -p 'test_context_layers_dual.py'`，确认因缺少轨迹校验而失败。验证旧基线缺少新进度和回退行为。
- [ ] 实现轨迹校验与脚本提供方。覆盖离线 IPC 启动、启用网络能力、授权配对 Web、双端并发、同一运行的状态查询与压缩、重连、关闭网络、重启和 IPC 续跑。在 1360 和 390 像素宽度检查实际界面、取消、键盘访问与错误恢复。不能以端口就绪代替 IPC 验证。
- [ ] 重跑单元检查及 `limited_cargo test -p alephcore --lib -- --test-threads=1`、`limited_cargo build -p alephcore --bin aleph-server`、`python qa/context_layers_dual.py target/debug/aleph-server graphify-out/verification/after`、`nsh test interfaces/panel`。要求测试命中、轨迹断言通过且无未解释回归。固定夹具比较前后冷启动与热路径的样本数、P50/P95、字节、令牌、实测缓存命中、压缩耗时和峰值常驻内存。不可得指标标为未知，记录失败与未测项。
- [ ] 将每项变化映射至已测试的生产符号，同步四份现有参考文档。检查变更链接和 `git diff --check`，核对 `git status -sb`，以 `qa: verify rebuildable context across IPC and Gateway and refresh references` 提交。相对 `02cd0daac0` 审阅整个分支，保留隔离分支，不合并、不推送。
