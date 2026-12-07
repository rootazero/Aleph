# NSH Panel Embedding 设置实施计划 / NSH Panel Embedding Settings Implementation Plan

> **执行技能 / Execution skill** 逐项使用 `superpowers:executing-plans` 或 `superpowers:subagent-driven-development`。复选框记录可验证的结果。 / Use `superpowers:executing-plans` or `superpowers:subagent-driven-development` task by task. Checkboxes track verifiable outcomes.

**目标 / Goal**　恢复 `4cc118298` 的 Embedding 设置页面，并保证重嵌入使用经 Core 确认已生效的配置。 / Restore Embedding Settings from `4cc118298` and ensure re-embedding uses the effective configuration confirmed by Core.

**架构 / Architecture**　Core 共享一个运行状态判定和接纳检查。NSH Panel 复用设置双栏、既有带连接作用域的 SDK 和重嵌入任务。 / Core shares one runtime status check with job admission. NSH Panel reuses the shared Settings layout, connection-scoped SDK, and re-embedding job.

**技术栈 / Tech stack**　Rust、Tokio、Serde、Vault、NSH TSX、Desktop IPC。 / Rust, Tokio, Serde, Vault, NSH TSX, and Desktop IPC.

**设计 / Spec**　[NSH Panel Embedding 设置恢复](../specs/2026-12-07-nsh-embedding-settings-design.md)

## 全局约束 / Global constraints

- 工作位置为 `.worktrees/nsh-embedding-settings` 的 `restore/nsh-embedding-settings`。历史页面用 `4cc118298`，性能对照用 `7350e5d8f2`。 / Work in `restore/nsh-embedding-settings` at `.worktrees/nsh-embedding-settings`. Use `4cc118298` for the historical surface and `7350e5d8f2` for measured comparison.
- Core 拥有状态、授权、凭据和工作接纳。设置刷新沿用既有 Capability 方法与事件。通过 Gateway 显式重启应用变更。 / Core owns state, authorization, credentials, and work admission. Keep settings on the existing Capability methods and event channels. Apply changes through an explicit Gateway restart.
- 桌面验收使用原生 NSH Shell 和真实 Desktop IPC。统计同一条件下的实际结果。 / Verify Desktop with the native NSH Shell and real Desktop IPC. Report measurements under matched conditions.

## 审阅重点 / Review focus

- `auto` 下 Core 解析结果与选择器不同，禁用或删除当前有效服务商时呈现正确状态。任务 1。 / Auto can resolve a different ID from the saved selector, and disabling or removing the effective provider must produce the correct state. Task 1.
- 同 ID 的密钥、端点、模型和维度变更需要重启，元数据变更保持 Ready。任务 1。 / Same-ID credential, endpoint, model, and dimension changes require a restart, while metadata changes preserve Ready. Task 1.
- 并发写入或失败返回时，读回只展示已保存的值。任务 1 和 2。 / Readback presents committed values during concurrent edits or failed writes. Tasks 1 and 2.
- 重连前的响应不能覆盖新连接，窄窗返回保护草稿，任务仍能跨路由取消。任务 2。 / Old responses cannot overwrite a newly connected session, compact back protects drafts, and cancellation survives a route change. Task 2.
- 拒绝失效目标必须发生在任务 ID、进度事件及嵌入请求产生前。任务 1 和 3。 / Reject a stale target before creating a job ID, progress event, or embedding request. Tasks 1 and 3.

### Task 1: Core configuration and job admission / Core 配置与迁移接纳

**文件 / Files**　`src/memory/embedding_manager.rs` 保存运行实例的构造输入。`src/gateway/handlers/embedding_providers.rs` 管理状态投影与写入。`src/gateway/handlers/memory/runtime.rs` 接纳迁移。`src/bin/aleph-server/commands/start/builder/handlers/memory.rs` 注册状态端点并给两个入口注入 Vault。修改相关的 `src/bin/aleph-server/commands/start/mod.rs`、`src/bin/aleph-server/commands/start/builder/handlers/memory_lifecycle_tests.rs`、`src/gateway/method_census.rs` 和 `src/gateway/server/connection/mod.rs` 注册、验证和速率分类点。 / The manager retains construction inputs, the provider handler projects state and persists settings, the Memory runtime admits jobs, and the builder supplies the vault and routes. Update the existing registration, lifecycle fixture, method census, and connection classification.

**接口 / Interfaces**　`embedding_providers.runtimeStatus` 返回 `{ saved_selector: string, desired_provider_id: string | null, live_provider_id: string | null, state: "ready" | "restart_required" | "unavailable" }`。`memory.reembed` 继续接受原有参数，并接受可选 `expected_provider_id`。既有 list、get、test 和事件包形状保持兼容。 / The admin status RPC returns the shown fields. Re-embedding accepts the optional expected ID alongside legacy params. Existing CRUD, verification, and event payloads remain compatible.

- [x] 新增 `runtime_status_tracks_resolved_provider_and_effective_changes`。使用构造参数未变但名称和验证状态变化、`auto`、禁用、无有效服务商，以及同 ID 的模型、维度、端点和凭据变化作为表驱动断言。状态数据中只允许公开字段。 / Add the named table-driven regression for automatic selection, disabled and missing providers, same-ID edits, metadata-only edits, and a projection that serializes only public status fields.
- [x] 新增 `reembed_rejects_stale_or_pending_target_before_start` 与失败写入专项断言。检查错误路径不持有任务、无外部请求，既有无预期 ID 的匹配调用仍可启动，已禁用项无法设为默认。 / Add admission and failed-write regressions. Check no job or external request on rejection, legacy admission for a matching provider, and rejection of disabled defaults.
- [x] 运行 `cargo test -p alephcore --lib runtime_status_tracks_resolved_provider_and_effective_changes` ，记录引入状态投影前的编译失败。接纳过滤器在 Core 连线后单独运行。 / Record the compile failure before adding the status projection. Run the admission filter after wiring Core.
- [x] 使用一次读取将 live embedder 与其构造参数绑定。以 `embedding_resolver::resolve` 解析已保存选择，通过当前 Vault 读取与构造路径一致的有效密钥，比较实际使用的参数。Crypto、配置与状态测试断言密钥仅留在 Core。 / Bind the live embedder and construction inputs in one read. Reuse the resolver and the current vault source, and compare effective inputs used by the live provider. Core retains credentials.
- [x] 注册管理员状态 RPC。重嵌入使用同一判定和同一个已核对的 embedder，向旧目标或待重启返回明确错误。继续将终态和取消交给既有运行任务。 / Register the admin status RPC. Use the same check and the exact validated embedder for admission. Keep task completion and cancellation on the existing job path.
- [x] 按持久化成功后发布事件的边界修复 Embedding 写入。复用删除路径里的候选配置提交方式。若凭据写入先于配置持久化，验证失败时恢复原值，并报告恢复错误。 / Use the existing candidate-configuration pattern and publish after successful persistence. When a vault write precedes config persistence, restore the prior value on failure and surface rollback errors.
- [x] 重跑 Rust 状态、接纳、`embedding_providers` 与 Memory lifecycle 专项，运行 `just check-rpc-wiring`，核对管理员方法分类及兼容请求通过，再提交 Core 变更。 / Rerun Rust status, admission, provider, and Memory lifecycle filters and `just check-rpc-wiring`. Verify admin classification and compatible callers, then commit the Core unit.

### Task 2: NSH settings directory and forms / NSH 设置目录与表单

**文件 / Files**　`interfaces/panel/shell/GatewayEmbeddingProviders.tsx` 负责页面状态、加载和连接作用域。`interfaces/panel/shell/ModelSettingsLayout.tsx` 提供共享行徽标与布局。`interfaces/panel/shell/reembedJob.ts` 保留任务作用域并携带预期目标。测试在 `interfaces/panel/App.test.tsx` 和 `interfaces/panel/shell/sdk.test.ts`。 / The gateway page owns view state and scoped requests, the shared layout renders row badges, and the job preserves operation scope while supplying the expected target. Extend existing Panel and SDK tests.

**接口 / Interfaces**　`ReembedJob.start(sdk: PanelSdk, expectedProviderId: string)` 调用 `memory.reembed` 并发送 `{ expected_provider_id: expectedProviderId }`。`ProviderDirectoryRow` 保留原 `badge` 参数，添加可选 `secondaryBadge`。 / `ReembedJob.start` sends the expected provider ID. Shared rows retain their existing badge input and accept an optional second badge.

- [x] 扩展 `settings embedding distinguishes a started job from completion`，测试原生内联表单、重启状态、开始请求和跨路由取消。增加 `settings embedding merges configured presets and protects a draft`，检查预设单行、双徽标、空密钥读取、弃改及测试验证语义。 / Extend the existing lifecycle test and add the named directory and draft regression.
- [x] 用 `nsh test interfaces/panel/App.test.tsx --filter 'settings embedding'` 验证新增断言首先失败。 / Confirm the new assertions fail before implementation.
- [x] 以 Core 预设顺序生成目录，标准 ID 原位合并，其余按自定义列出。通过共用组件恢复品牌、状态、布局、独立滚动、窄窗返回和空态。 / Merge configured standard IDs into the ordered preset directory and render remaining providers under Custom. Reuse shared components for branding, labels, scroll, compact navigation, and empty state.
- [x] 统一新增和详情的字段渲染。跟踪草稿与上一次 Core 值，接通测试、保存读回、设为默认、删除确认和既有弃改路径。启用开关和操作按钮读取实时草稿与 Core 状态。 / Share field rendering across creation and details. Wire canonical readback, draft and saved testing, default selection, delete and discard confirmations, and reactive actions.
- [x] 使用连接作用域读取运行状态。只在 Ready 时传入实际 ID，保留进度、计数、取消、失败详情与早到终态缓冲。验证重连时旧查询结果无法应用。 / Load runtime status within the connection scope and send the effective ID only when Ready. Preserve progress, counts, cancellation, failure details, and early terminal buffering. Exercise stale reconnect traffic.
- [x] 重跑 `nsh test interfaces/panel/App.test.tsx --filter 'settings embedding'`、`nsh test interfaces/panel/shell/sdk.test.ts`、`just panel-tsx-test` 和 `nsh check interfaces/panel`。审阅其他服务商页与旧控件行为，再提交 Panel 变更。 / Rerun targeted and full tests and the NSH check. Review the shared row against sibling pages, then commit the Panel unit.

### Task 3: Native acceptance, measurements, and documentation / 原生验收、测量与文档

**文件 / Files**　以 `qa/nsh_prefs/run.py`、`qa/nsh_prefs/native_panel_benchmark.py` 和 `qa/nsh_s2_shell/` 为复用入口，运行证据写入独立目录。更新 `docs/reference/FEATURE_LOCATOR.md`、`docs/reference/memory/RETRIEVAL.md`，将命令与实测对照附到本次验收记录。 / Reuse the existing native runner, benchmark scaffolding, and AX utilities. Keep evidence isolated. Update the feature locator and Memory retrieval reference and record verified commands and measurements in the receipt.

- [x] 用相同构建配置准备基线和候选的原生 Shell，并共用一个 Gateway。使用临时 HOME、ALEPH_HOME 和 localhost Ollama 请求夹具，固定服务商参数、逻辑视口、样本量和测量边界。 / Prepare matched native shell builds and use the same Gateway for both. Use temporary homes and a deterministic localhost Ollama fixture with fixed provider settings, viewport, samples, and measurement boundaries.
- [x] 验证目录与表单的原生控件，观察 Gateway 重启前后状态。让夹具计数并记录目标，证明不匹配时无嵌入请求，匹配时使用预期模型。验证迁移进度、取消、失败及完成。 / Drive the real native controls and observe state before and after restart. Use fixture request counts and targets to prove stale-target rejection and correct embedding when admitted. Exercise progress, cancellation, failure, and completion.
- [x] 对同一基线与候选重复测量共同交互。记录中位数、离散范围、样本量和同范围代码行数。基线全量 Panel 已通过 497 项，重嵌入事件专项已通过 1 项。测试耗时与页面延迟分开记录。 / Repeat matched actions and record median, spread, samples, and fixed-scope code counts. The baseline passed 497 Panel cases and the targeted event regression. Report suite duration separately from interaction latency.
- [x] 校对双语参考文档与真实结果。运行 `git diff --check` 并核对提交范围在隔离分支内，再提交文档和验收记录。 / Reconcile bilingual references with observed behavior and results. Run `git diff --check`, verify the isolated branch scope, and commit the references and receipt.

## 合并后的迁移契约 / Integrated migration contract

- `memory.reembed.status { task_id? }` 读取当前任务或最近终态，状态归属 Memory runtime。`memory.reembed.cancel { task_id? }` 拒绝过期 ID，Panel 始终传入所观察的 ID。Core 在实际重嵌入完成后发布终态。 / The Memory runtime owns the active job and latest outcome. Status can be scoped by task ID. Cancellation rejects expired IDs, and Panel always sends its observed ID. Core publishes the terminal event once migration work ends.
- Panel 在同一 Gateway 和主体重连时恢复任务。宽窄布局继续使用共享目录、详情和模型设置控件。 / Panel restores observation on reconnection to the same Gateway and subject. Wide and compact layouts use the shared directory, detail, and model settings controls.
- 草稿连接测试仅在服务商 ID 和目标源均匹配已保存配置时复用 Vault 凭据。已保存连接的验证标记在配置写入成功后生效。 / Draft tests reuse the vault credential only when the provider ID and destination origin match saved settings. Verification for a saved connection takes effect after the configuration write succeeds.
- 模型切换前标记签名未完成，迁移完全成功后再记录新签名。两个原分支的测量各自对应其验收提交。 / A provider signature change invalidates the stored signature until migration succeeds completely. Each branch's measurements apply to its own verified revision. [本地分支验收 / Local branch verification](../runs/2026-12-07-nsh-embedding-settings-verification.md)
