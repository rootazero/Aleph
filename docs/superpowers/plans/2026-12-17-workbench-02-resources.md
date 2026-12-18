# 对话右栏实施计划 2 · 共享写入与五个渲染实验

> 执行者须先使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，按任务逐项勾选 `- [ ]`，同时阅读第一篇的全局约束。

**目标**　让人和 Agent 通过同一授权入口读写同一份原稿，先用可编辑表格和受控 HTML 证明端到端路径。

**架构**　沿用 Zahir 租约、会话可见性、Research 的事务回执模式和 Canvas 的版本校验语义。用一个惰性打开的本地 SQLite 存储承载新增资源，Canvas 原稿仍由原 `CanvasStore` 管理。实验驱动与产品渲染器分离。

**技术栈**　Rust、rusqlite、Tokio、Serde、NSH 0.10.0、Python 3、已有浏览器和平台测量工具。

**设计**　[设计第 59 至 110、157 至 189 行](../specs/2026-12-17-right-pane-workbench-design.md) · [前置的投影、开关和双端命令](2026-12-17-workbench-01-foundation.md)。

## 全局约束

- 资源以主体、会话、种类、稳定 ID 隔离，项目范围由 Core 解析。`workspace_v1` 只决定协议是否可用。新增写操作按当次权限、代次和版本校验。Tool 复用实际运行上下文，不接受模型提供的主体。
- 以下文件、类型与命令是实施约定。按任务追加有类型变体，禁止持久化任意操作脚本。未获批准的外部格式不进入生产协议。关闭能力时不启动数据库、线程、订阅或浏览进程。
- 渲染器须先通过完整输入、授权和恢复。`sendInput` 保持默认关闭。WebView 在对应平台通过 E1、E2 前，Work 与 Trade 主编辑器使用原生方案。

## 审阅重点

1. 成功响应丢失，另一端已更新，重试仍返回最初回执，不能重写。见任务 6。
2. 超过 JavaScript 安全整数的修订号不可被四舍五入。见任务 6。
3. 撤权后重放已成功请求也不能读回旧内容。见任务 7。
4. 输入法候选窗口打开时失焦，取消不落库，确认不能落两次。见任务 8。
5. 重启内容进程后，旧实例发来的有效格式消息也必须丢弃。见任务 9。

---

## 文件分工

`shared/protocol/src/workbench.rs` 承载跨端类型。`src/workbench` 负责新资源原稿和原子操作，`src/capability` 控制生命周期，Gateway 与工具只做身份适配。`interfaces/panel/modules/chat` 复用可编辑控件。实验入口位于 `qa/workbench`，禁止将实验切换开关装进正式版。

### 任务 6　实现最小表格和可重试的原子提交

**文件**　修改 `shared/protocol/src/workbench.rs`、`src/{lib,utils/paths}.rs`。新增 `src/workbench/{mod,store,office,tests}.rs`。对照 `src/research/store.rs` 和 `src/canvas/store.rs`，不改旧表。

**接口**　沿用 `ResourceKey`。`Document { key: ResourceKey, revision: Revision, body: Body }`，首个 `Body::Sheet(Grid)` 包含稳定行、列和稀疏单元格。`Edit { key: ResourceKey, request_id: String, base_revision: Revision, ops: Vec<Op> }` 首个 `Op::SetCell` 接受行列 ID 与文本。`Revision(u64)` 在新协议中使用十进制字符串。`Receipt { key: ResourceKey, request_id: String, revision: Revision }`。`Store::apply(&mut self, access: &Access, edit: Edit) -> Result<Receipt, WorkbenchError>`，同模块提供 `create`、`get`、`list`、`receipt`、`purge`。`Access` 为 Core 生成的主体、会话、项目范围和可执行动作集合。`ResourceKind::Sheet` 对应 `Body::Sheet`。`store.rs` 中 `create(&mut self, access: &Access, document: Document, request_id: &str) -> Result<Receipt, WorkbenchError>` 只接收基版 0，`get(&self, access: &Access, key: &ResourceKey) -> Result<Document, WorkbenchError>` 返回当前授权版本，`list(&self, access: &Access) -> Result<Vec<ResourceKey>, WorkbenchError>` 按会话筛选，`receipt(&self, access: &Access, key: &ResourceKey, request_id: &str) -> Result<Option<Receipt>, WorkbenchError>` 只查本人请求，`purge(&mut self, session: &str) -> Result<(), WorkbenchError>` 清除会话关联。

- [ ] 写 `same_base_one_commit`、`lost_reply_returns_original`、`large_revision_exact`、`batch_is_atomic`。断言 `assert_eq!(successes, 1)`、`assert_eq!(retry, original)`、`assert_eq!(wire, "9007199254740993")`、`assert_eq!(after_invalid_batch, before)`。同键换载荷报 `RequestMismatch`，旧基版报 `Conflict { current }`，重启后依然成立。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench::tests`，先观察类型或提交入口缺失。
- [ ] 在现有数据目录按需打开 `workbench.db`，资源表和回执表使用同一事务。`BEGIN IMMEDIATE` 内先验访问范围，再按主体、完整资源键和请求号核对规范化载荷，命中原请求先返回回执，否则比对版本、应用整批、检查大小和溢出、写原稿与回执、提交。新建用调用方稳定 ID 和基版 0，首版 1。禁止空批次制造版本。不同权限的读者不共享回执。Canvas 只存关联，删除关联不删除项目画布。
- [ ] 重跑上述测试，增加磁盘失败、进程重开、版本上界及不同主体同名资源。检查原稿和回执都成功或都未变化。
- [ ] 提交「feat: 持久化工作台原稿和幂等回执」。

### 任务 7　接通能力、RPC、工具和失效通知

现有管理页面 `GatewayWorkspaces.tsx` 使用 `workspace.*`，其中 `workspace.changed` 仅管理员可见。工作台使用独立的 `workbench.*`，同一连接按各自权限调用和订阅。协商 `workspace_v1` 不改变管理员权限。

**文件**　新增 `src/{capability/workbench,gateway/handlers/workbench,gateway/event_emitter/workbench,builtin_tools/workbench}.rs`。修改 `src/capability/{mod,projection_host}.rs`、`src/gateway/{handlers/mod,handlers/panel_capabilities,handlers/session/db_handlers/modify,event_emitter/mod,event_visibility,events/frame,lane,method_admin,method_authz,method_census,method_visibility,source_census}.rs`、`src/gateway/server/connection/{mod,dispatch,rpc,event_admission}.rs`、`src/bin/aleph-server/commands/start/builder/handlers/session.rs`、`src/builtin_tools/mod.rs`、`src/executor/builtin_registry/{builder/core_tools,definitions,groups,registry/tool_registry_impl}.rs`、`qa/workbench_dual.py`。

**接口**　`workbench.list`、`workbench.get`、`workbench.create`、`workbench.apply`、`workbench.receipt` 分别返回可见摘要列表、`Document`、新建回执、编辑回执、已授权的原回执或空。`workbench.changed` 将资源键里的 `session` 映射为已有事件的 `session_key`，通知只含 `session_key, kind, id, revision, run_id?`。`workspace_document` 工具的封闭操作集与 UI 共用 `execute(access: Access, command: Command) -> Result<Reply, WorkbenchError>`，仅可操作已开放的内容，预留业务动作由后续任务按类型加入。

- [ ] 写 `revoked_receipt_denied`、`agent_cannot_assert_owner`、`disabled_never_opens_db`。断言 `assert!(after_revoke.is_err())`、`assert!(!db.exists())`、`assert_eq!(published_for_retry, 0)`。覆盖未协商、他人会话、不属于该项目、重启旧句柄、伪造 actor 和仅有模式偏好。
- [ ] 先跑 `cargo test --locked -p alephcore --lib workbench` 看到入口缺失。
- [ ] 复用 `src/capability/research.rs` 的注册及 `with_current` 语义，绑定已有所有权树。按实际连接在分派处检查协商。用户沿用 `SessionStore`、`visibility` 和连接身份，Agent 沿用 `TURN_CONTEXT` 及工具授权。对范围内的同步短事务使用现有阻塞执行机制，持锁期间不得等待网络。停用先禁止新调用，再结清在途并回收对象。删除会话同步清理资源、关联与回执。
- [ ] 接通注册、方法分类、权限、限流、工具 schema 和两类事件订阅。新写方法走 Core 回执而非通用响应缓存。先提交再广播一次，按订阅者重新裁剪，非本轮通知只刷新已有资源。断线回读最新版本。错误保留版本冲突、能力失效和不可用原因，未授权不暴露资源是否存在。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench` 及 `cargo test --locked -p alephcore --lib census`，核验双端 `resources`。E6 让真实工具与 Panel 对同一版本竞写，交换 IPC 和 Gateway 顺序，分别模拟响应丢失、断线、撤权和重启，验证一个新版本、一个事件和原回执。
- [ ] 提交「feat: 经现有能力和双通道共享工作台写入口」。

### 任务 8　在原生表格和受控 HTML 之间保留编辑

**文件**　修改 `shared/protocol/src/workbench.rs`、`interfaces/panel/{src/workbench.rs,shell/Shell.tsx,shell/sdk.ts,modules/chat/Workbench.tsx,modules/chat/ConversationFiles.tsx}`、`src/gateway/handlers/panel_capabilities.rs`。新增 `interfaces/panel/modules/chat/{workbenchDraft.ts,SheetEditor.tsx,WorkbenchPreview.tsx,WorkbenchEditing.test.tsx}`，更新 `qa/workbench_dual.py`。

**接口**　`createDraft(sdk: PanelSdk, key: ResourceKey): Draft` 按主体和资源隔离。`Draft.stage(ops: Op[]): void`、`flush(): Promise<Receipt | null>`、`recover(): Promise<void>`。`SheetEditor` 接受 `grid, draft, readOnly`，后续嵌入文档复用同一个 `Draft`。`WorkbenchPreview` 接受 Core 生成的离线 HTML 和版本，内联内容不提供权限桥。固定来源消息必须核对当前来源、实例和允许的事件类型。

- [ ] 写 `composition commits once`、`cancel blur reconnect`、`render never saves`。断言 `expect(writesDuringComposition).toBe(0)`、`expect(committedValues).toEqual(['中国'])`、`expect(writesAfterCancel).toBe(0)`。
- [ ] 运行 `nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx`，确认不能通过。
- [ ] 接通表格声明、入口和资源通知。使用现有 `Field` 的组合事件和最终值消重。切页、关闭、断线时隔离未确认输入。保存前固定请求号和基版，结果未知先核回执，再回读。冲突显示对方版本并提供复制、放弃和明确重做。撤销与重做都提交新版本，外部更新使旧撤销失效。授权只读摘要与编辑操作分开。渲染受控 HTML 前清除脚本、事件属性及未授权网络引用。选区回到原会话时附上资源键、修订、选区和说明，过期需刷新。
- [ ] 重跑用例和 `nsh check interfaces/panel`。核验双端 `editing`，要求关闭重开读到原值，HTML 预览零写入、无脚本或外链直通，账户切换后无旧草稿，异会话不串写。
- [ ] 提交「feat: 在工作台编辑原生表格并隔离预览」。

### 任务 9　用五个版本实测 E1 至 E4

**文件**　新增 `qa/workbench/{run.py,metrics.py,test_metrics.py,fixture.tsx,fixture.html,macos.swift,linux.py,windows.ps1}`。复用 `qa/nsh_s3_chat/{run.py,run_linux.py,native-view.swift,x11-motion-probe.c}` 和 `qa/browser_dual/drive.py` 的输入、取样和隔离启动。更新第一篇验证记录。

**接口**　`python3 qa/workbench/run.py --suite E1,E2,E3,E4 --variants native,html,origin,obscura,chromium --rounds 5 --drags 100 --out target/workbench/perf`。同一份表格、带目标价线的图表、同一语义操作和固定尺寸，正式发行构建与测试夹具分开标识。输出逐次事件、屏幕帧标记、环境、资源采样和结果表。

- [ ] 写 `test_nearest_rank`、`test_no_paint_is_incomplete`、`test_detached_frame_is_ignored`（先重启内容进程再投递旧实例消息）。断言 `assertEqual(p95(range(1,101)), 95)`、`assertFalse(passes(100))`、`assertEqual(saved_from_old_instance, 0)`。
- [ ] 运行 `python3 -m unittest discover -s qa/workbench -p test_metrics.py`，缺少度量或误将收帧当上屏须失败。
- [ ] 分别接入 NSH 原生控件与 Canvas、受控 HTML、固定来源 WebView、Obscura 和 Chromium 像素流。后两者限有权本机端。用单调时钟和实际屏幕录制识别首次正确落点，记录采样精度，无法确认显示的样本标未完成。测冷暖各至少五轮，轮换版本顺序，逐组合每轮 100 次拖拽，最近秩 `ceil(p*n)`，保留样本量、中位数、范围、p50、p95、错误落点、丢帧和未完成数。
- [ ] 执行上述套件。macOS、Debian、Windows 用系统真实输入法选择 `zhongguo` 的“中国”，组合零写入、确认一次，含取消、失焦和重连。E2 要求注入至首次正确上屏 p95 小于 100 毫秒，缺帧不能算作零延迟。E3 在 macOS 和 Debian 验证 Local、Remote、Web，在 Windows 验证 Remote 和 Web，三类桌面端均须完成新增编辑。iOS 实测打开、滚动、缩放和查看。保存两类原型的实际截图、键盘焦点及可访问性树。E4 采样空闲波动、打开、隐藏、停用、重新启用、断连、杀内容进程后的后代进程、RSS、帧请求和订阅，停用后回到空闲实测波动范围，旧句柄无效，其他视图可操作。
- [ ] 重跑度量单测。仅在同一平台可完成编辑、权限和恢复且 E1/E2 合格的版本中比较响应与资源，记录采用路径和不可用原因。若原生也无法编辑，保留该项未通过，禁止用单测或 JPEG 到达时间补齐。实验版本不进入生产包。
- [ ] 提交「test: 对照五种工作台渲染方式的真实输入和上屏」。
