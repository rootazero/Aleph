# 对话动态工作空间 03 · 隔离生成应用 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让用户在同一个工作空间内运行自包含的策略参数模拟器，安全地保留版本、比较结果和发起追问。

**Architecture:** Core 保存不可变应用包和来源授权，受管的独立运行环境只接收获准快照。共享 Panel 显示可信边框、版本与确认。先用两个目标平台的实际运行结果选择隔离适配，再接通正式能力，旧客户端始终能使用既有内容。

**Tech Stack:** Rust 1.101.0、现有 SQLite 工作台存储、Capability、NSH 0.11.0、TSX、受管浏览器提供程序及其 IPC、Python。

**Spec:** [批准的设计 §3–7](../specs/2026-12-26-adaptive-workspace-design.md) · 依赖[统一宿主](2026-12-26-adaptive-workspace-01-host.md)与[声明式组合](2026-12-26-adaptive-workspace-02-composition.md)的合格提交。

## Global Constraints

- 项目 `.worktrees/` 下的隔离工作分支执行，命令从工作树根目录运行，禁止 main。先核对 `git status --short --branch` 和前阶段证据。仅暂存任务所列变更，`git diff --cached --check` 后逐项提交。
- Windows 与 macOS 本机桌面必须实际运行。Linux 本机、远程桌面、Web 和移动端逐端记录实际能力和降级。任一必测桌面只能展示摘要时，第三阶段未完成。
- 首版只运行自包含的 HTML、CSS 和 JavaScript。默认没有宿主凭据、业务 RPC、网络、设备、系统文件或跨应用存储访问。应用只能请求把选区和参数放进原会话草稿，或把配置另存为同一应用的新版本。禁止直接发消息、写用户文件、审批和下单。
- 仅 Core 授权。沿用现有工作台的主体、项目、会话实例、修订、代次、请求号和回执。UI 只在共享 Panel 实现。应用内容不进入受信任的 Panel 运行时。界面中英文同源，文档中文，代码注释英文。
- 复用阶段一采样命令和同职责范围。冷启动至少 10 次、暖展开和连续更新各至少 100 次、每种可运行拖拽组合 100 次，正确上屏 p95 小于 100 毫秒。分别报告延迟提升 100 倍、代码减半的实测差距。临时证据入 `target/qa/`，可保留证据入 `.superpowers/verification/`。

## Review Focus

1. 宿主能显示网页却无法限制资源或可靠终止时，不能宣告有执行能力（1）。
2. 老版本在新版本发布后重开，不能获得新权限或被静默覆盖（2、3）。
3. 有未决确认时换账户、重连或切版本，迟到确认和重复点击均不得产生额外动作（4、5）。
4. 快照来源在运行中撤权，用户不能继续看到旧帧、继续计算或提交旧参数（4、6）。
5. 应用无响应、切后台或连续打开关闭后，不应遗留活动实例、租约、帧或重复写入（1、6）。

---

## 文件分工和交接

Files 中 `B/` 指 `crates/aleph-browser-provider/src/`，`I/` 指 `crates/aleph-browser-provider-ipc/src/`，`G/` 指 `src/gateway/`，`W/` 指 `src/workbench/`，`P/` 指 `shared/protocol/src/`，`C/` 指 `interfaces/panel/modules/chat/`。新代码将运行适配、包和版本存储、能力授权、可信确认、面板组件分开。普通浏览标签和原型预览不共享应用实例、身份或持久存储。

既有声明式目录不携带应用代码。使用一个单独的 `application` 资源种类和 `workspace_apps_v1` 协商能力，复用现有 `catalog` 宿主的对象分派，不增加分类标签。此处的模块名、数据结构和接口是交给实施者的目标，任务 1 的数值是首轮实测预算，须依据双平台实测收紧或调整并记录原因。

### Task 1: 验证独立运行环境和终止能力

**Files:** 新建 `I/application.rs`、`B/application.rs`、`B/application/tests.rs`、`qa/workbench/app_runtime.py`、`qa/workbench/fixtures/strategy/index.html`。修改 `I/lib.rs`、`I/request.rs`、`B/lib.rs`、`B/dispatch.rs`、`B/runtime.rs`。参考 `B/viewers.rs` 和 `I/viewer.rs` 的帧与输入契约。

**Interfaces:** `RuntimeLimits { memory_bytes: u64, startup_ms: u64, unresponsive_ms: u64, max_instances: u16 }`，初值为 256 MiB、5000、2000、1 个前台实例。`RuntimeSupport { isolated: bool, offline: bool, bounded: bool, terminable: bool }` 可复制，`runnable(&self) -> bool` 要求四项同时成立。`I/application.rs` 定义 `RuntimeInput { instance: String, assets: BTreeMap<String, Vec<u8>>, snapshot: Vec<u8>, limits: RuntimeLimits }`。`B/application.rs` 提供 `AppRuntime::start(input: RuntimeInput) -> Result<AppRuntime, RuntimeError>`，`RuntimeError` 区分不支持、超预算、超时与提供程序失效。`async fn pause(&mut self)`、`async fn stop(&mut self)` 可重复调用。`qa/workbench/app_runtime.py --host windows|macos --out DIR` 输出策略检查、实际执行、响应、暂停、强制终止和回收证据。

- [ ] **1. 写测试**　`application_requires_all_guarantees` 逐个关闭四个条件。`application_stop_is_idempotent` 重复停止同一实例，验证回收一次，晚到帧被忽略。

```rust
let ok = RuntimeSupport { isolated: true, offline: true, bounded: true, terminable: true };
assert!(ok.runnable());
assert!(!RuntimeSupport { isolated: false, ..ok }.runnable());
assert!(!RuntimeSupport { offline: false, ..ok }.runnable());
assert!(!RuntimeSupport { bounded: false, ..ok }.runnable());
assert!(!RuntimeSupport { terminable: false, ..ok }.runnable());
```

- [ ] **2. 看失败**　`cargo test --locked -p aleph-browser-provider-ipc application` 与 `cargo test --locked -p aleph-browser-provider application` 应缺少新类型或生命周期实现。两条命令均须匹配实际测试。
- [ ] **3. 实现隔离适配**　先验证现有受管提供程序以独立进程和临时隔离空间运行本地内存资源的能力。使用专属的离线资源入口、禁用通用宿主桥和默认浏览配置，通信仅限实例绑定的帧、局部输入和类型化意图。资源预算与强制终止由页面外的所有者实施。不得放宽原 `sendInput`、通用网络或普通浏览授权。不能满足任一保证则返回不支持，记录缺口，改用能满足同一契约的平台隔离适配后重测。不能将配置声明当成运行证据。
- [ ] **4. 实测后定型**　重跑步骤 2。Windows 运行 `python qa/workbench/app_runtime.py --host windows --out target/qa/apps/windows`，macOS 同命令替换两处平台名。加载自有模拟数据，检查参数改变后的实际图形、实例资源计量、暂停后零新帧、无响应后受控停止和关闭后释放。每项要有独立观测，任一失败不启用正式执行能力。记录最终实现、预算和两端版本。
- [ ] **5. 提交**　`git add -- crates/aleph-browser-provider/src crates/aleph-browser-provider-ipc/src qa/workbench/app_runtime.py qa/workbench/fixtures/strategy && git commit -m 'feat(browser): 提供可暂停和终止的独立应用运行环境'`

### Task 2: 建立不可变版本和可逆的存储迁移

**Files:** 新建 `P/workbench/application.rs`、`W/application.rs`、`W/application/tests.rs`。修改 `P/workbench.rs`、`W/mod.rs`、`W/store.rs`、`W/tests.rs`、`src/builtin_tools/workbench.rs`。

**Interfaces:** `AppBundle { entry: String, assets: BTreeMap<String, Asset>, summary: String, inputs: Vec<InputSpec>, outputs: Vec<OutputKind>, sources: Vec<SnapshotRef> }`。`Asset` 含受限媒体类型和内容，`InputSpec` 为标识、类型、默认值及允许范围，`OutputKind` 仅 `Quote`、`SaveVersion`。`SnapshotRef` 含获准的模拟资源键、修订和允许字段。输入输出与来源共同声明所需权限，未声明的能力不可用。`AppVersion { key: ResourceKey, revision: Revision, parent: Option<Revision>, bundle: AppBundle, config: BTreeMap<String,String> }`。`validate_bundle(bundle: &AppBundle) -> Result<(), WorkbenchError>`，`Store::app_version(&self, access: &Access, key: &ResourceKey, revision: Revision) -> Result<AppVersion, WorkbenchError>`。

- [ ] **1. 写测试**　`application_versions_survive_restart` 在临时库建第 1 版，保存配置为第 2 版，关闭重开。`application_commit_is_atomic` 覆盖两个写者、重复请求、重用请求号提交不同内容、失败回滚、旧库打开和会话删除。

```rust
let first = store.app_version(&access, &key, Revision(1)).unwrap();
let second = store.app_version(&access, &key, Revision(2)).unwrap();
assert_eq!(second.parent, Some(first.revision));
assert_ne!(first.config, second.config);
assert_eq!(first.bundle.summary, second.bundle.summary);
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib application_versions` 应缺少应用版本存储。
- [ ] **3. 定义包与只读路径**　在 `P/workbench.rs` 新增 `ResourceKind::Application`。先让 `Store::app_version` 支持精确版本读取，默认从普通列表、文档读取及广播中过滤应用。限定根入口为 `index.html`，资源只允许包内相对标识，拒绝重复、缺失入口、未声明类型和超预算输入。单包不超过 64 个文件、解码后合计 2 MiB，传输仍受已有更小的帧上限约束。禁止自动拉取外部资源。只在校验、归属和来源权限通过后发布，禁止存储授权令牌和快照原始数据。在 `W/mod.rs` 定义 `Command::PublishApplication { key: ResourceKey, base_revision: Revision, request_id: String, bundle: AppBundle }`。`workspace_document` 仅在任务 3 的协商与权限检查可用后接受该命令，工具无权启动应用或代表人确认。
- [ ] **4. 实现事务**　沿用 `W/store.rs` 的工作台事务和请求回执。新增仅追加的 `application_versions` 表，按会话实例、对象 ID 和修订唯一，当前头在同一事务更新。初次发布使用基修订 0，更新要求当前头匹配。旧版另存需明确基于哪一版且重新核对当前头。失败不发布事件。将关联新表纳入现有会话删除事务。旧对象表和历史版本不改写。
- [ ] **5. 验证**　`cargo test --locked -p alephcore --lib workbench`、`cargo test --locked -p aleph-protocol workbench` 应通过。核对初次打开旧库、64/65 文件与字节边界、重复提交只生成一次、删除并重建同名会话不能复用旧对象。
- [ ] **6. 提交**　`git add -- shared/protocol/src/workbench.rs shared/protocol/src/workbench src/workbench src/builtin_tools/workbench.rs && git commit -m 'feat(core): 按会话实例保存应用包、版本和回执'`

### Task 3: 将运行资格和摘要分开投影

**Files:** 修改 `P/system_hello.rs`、`P/workbench.rs`、`P/workbench/application.rs`、`W/mod.rs`、`src/builtin_tools/workbench.rs`、`G/browser_provider/{mod.rs,client.rs,tests.rs}`、`shared/client/src/connection.rs`、`src/capability/workbench.rs`、`src/capability/projection_host.rs`、`G/panel_project_context.rs`、`G/event_emitter/workbench.rs`、`G/handlers/panel_capabilities.rs`、`G/handlers/workbench.rs`、`G/server/connection/{mod.rs,dispatch.rs,event_admission.rs}`、`desktop/nsh-shell/src/panel_host.rs`、`interfaces/panel/web/host.js`、`interfaces/panel/web/host.test.mjs` 和 `qa/workbench/{production_clients.py,production_client.mjs,adaptive.py}`。

**Interfaces:** `Feature::WorkspaceAppsV1`，`AppAvailability = Hidden | Summary | Runnable`。`app_availability(readable: bool, negotiated: bool, local: bool, support: &RuntimeSupport) -> AppAvailability` 由 Core 的投影适配器计算，跨层通过自有轻量描述传递四项能力，禁止 Core 链接运行引擎。`AppSummary` 只包含对象引用、修订、授权摘要、可运行性和原因码。

- [ ] **1. 写测试**　`application_projection_matrix` 覆盖新旧端、仅能查看、撤权、远程、无运行适配和版本切换。旧端列表与事件均不能包含未知种类。

```rust
assert_eq!(app_availability(false, true, true, &ok), AppAvailability::Hidden);
assert_eq!(app_availability(true, true, false, &ok), AppAvailability::Summary);
assert_eq!(app_availability(true, false, true, &ok), AppAvailability::Hidden);
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib application_projection_matrix` 应缺少投影函数。
- [ ] **3. 实现**　沿工作台现有 Capability 登记专属运行资格。`negotiated` 表示已协商摘要协议和 `catalog` 宿主。仅关闭运行开关时将 `support` 降级，保留获准摘要。测试客户端先行协商，正式客户端在任务 6 挂载摘要后再声明。应用包读取、发布、执行、另存分别复查权限。菜单与深链均使用同一投影。能力来自受信任的本机提供程序与已验证的连接，客户端声明只能缩减能力。新端支持展示摘要，不支持运行时原因可见。旧 Core 不认识该能力时新端不提议运行。旧客户端读已有表格等功能不变。任何时候未授权主体都拿不到包内容和历史摘要。
- [ ] **4. 验证**　重跑步骤 2、`cargo test --locked -p alephcore --lib workbench`、`node --test interfaces/panel/web/host.test.mjs`。阶段二矩阵增加独立的 `apps: bool` 能力预期。实连旧、新组合检查列表、通知、手动重开和能力关闭，浏览器或原型可用时不能自动获得运行资格。
- [ ] **5. 提交**　`git add -- shared/protocol/src shared/client/src/connection.rs src/workbench/mod.rs src/builtin_tools/workbench.rs src/capability src/gateway desktop/nsh-shell/src/panel_host.rs interfaces/panel/web qa/workbench/{production_clients.py,production_client.mjs,adaptive.py} && git commit -m 'feat(gateway): 按连接与运行资格投影应用摘要'`

### Task 4: 绑定运行实例、最小快照与及时回收

**Files:** 新建 `G/handlers/workbench/application.rs`、`B/application/session.rs`。修改 `G/browser_provider/{mod.rs,client.rs,driver.rs,lifecycle.rs,tests.rs}`、`G/handlers/workbench.rs`、`src/bin/aleph-server/commands/start/builder/handlers/session.rs`、`G/{method_authz.rs,method_admin.rs,method_visibility.rs,method_census.rs,lane.rs}`、`G/server/connection/{mod.rs,dispatch.rs,rpc.rs}`、`src/capability/workbench.rs`、`P/workbench/application.rs`、`I/application.rs`、`B/application.rs`。

**Interfaces:** 新增受限 RPC `workbench.application`，由工作台 handler 分派 `summary, versions, start, frame, input, pause, resume, stop, review, confirm, receipt`。读写和运行操作按类型逐项鉴权。`P/workbench/application.rs` 的 `Snapshot` 只包含来源键、修订和可见柱的字段映射列表 `bars`。`RunBinding` 包含主体、端点、项目代次、会话实例、应用键与版本、当前来源修订、连接代次、能力租约和运行实例 ID。`snapshot_for(access: &Access, version: &AppVersion, source: &Document) -> Result<Snapshot, WorkbenchError>` 只读模拟账本当前可见且声明过的字段。`RunBinding` 由服务端产生并维护，页面只持本实例的受限通信通道。

- [ ] **1. 写测试**　`application_revocation_stops_frames` 和 `application_wrong_generation` 覆盖运行中来源撤权、同 ID 重建、换项目、断线和迟到帧。用声明只含 `close` 的快照验证最小数据。

```rust
let payload = serde_json::to_value(snapshot_for(&access, &version, &source).unwrap()).unwrap();
assert!(payload["bars"][0].get("close").is_some());
assert!(payload["bars"][0].get("volume").is_none());
assert!(payload.get("orders").is_none());
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib application_` 应缺少运行绑定或快照函数。
- [ ] **3. 接通生命周期**　将新方法加入启动注册、授权、可见性、调度、方法清单和双通道适配。通过 `G/browser_provider/` 的客户端和生命周期管理取得任务 1 的专用实例，Core 只依赖 IPC 契约。仅摘要和授权版本目录可按普通读取投影返回。启动须来自本机明确用户操作。按请求重新检查当前许可和版本，先校验才把包与最小快照交给提供程序。帧和局部输入沿用已有查看者传输的尺寸及背压约束，专用实例不允许通用导航。未实现的复核与确认一律返回不可用。
- [ ] **4. 实现失效**　绑定状态切换时先使旧帧及待确认请求无效，再停止提供程序、撤销租约、释放临时资源。隐藏暂停，离开终止，恢复先重新授权。来源修订变化要求用户明确更新快照。运行超时显示可重试摘要，重试创建新实例，旧消息不能恢复旧帧。
- [ ] **5. 验证**　步骤 2、`cargo test --locked -p aleph-browser-provider application`、`cargo test --locked -p alephcore --lib method_census` 全过。核对每条命令有对应测试，核实应用停止后旧帧、输入、重复停止不触发业务操作。
- [ ] **6. 提交**　`git add -- src/gateway src/bin/aleph-server/commands/start/builder/handlers/session.rs src/capability/workbench.rs shared/protocol/src/workbench/application.rs crates/aleph-browser-provider/src crates/aleph-browser-provider-ipc/src && git commit -m 'feat(workbench): 绑定应用实例、快照与回收'`

### Task 5: 可信确认、草稿和另存版本

**Files:** 修改 `P/workbench/application.rs`、`W/application.rs`、`W/application/tests.rs`、`G/handlers/workbench/application.rs`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/shell/sdk.ts`。新建 `C/ApplicationView.tsx`、`C/ApplicationView.test.tsx`。翻译源及生成物沿用阶段二。

**Interfaces:** `AppIntent = Quote { selection, parameters } | SaveVersion { config }`。`review` 返回 `AppReview { review_id, kind, key, revision, recipient, fields }`，服务端保存与 `RunBinding`、原始字段及当前头的绑定。`confirm` 接受 `review_id, request_id`，返回待追加的草稿片段或新版本回执。`receipt` 按原主体、会话实例、应用键及请求号确认结果，撤权后不返回草稿正文。`ApplicationView(props: AppProps): JSX.Element` 从 `AppProps` 取得 `sdk: PanelSdk`、`t: Translator`、`summary: AppSummary` 和 `appendDraft(text: string): void`。页面没有发起确认的入口。

- [ ] **1. 写测试**　`application_confirmation_bound_once` 测旧版请求、输入变化、接收方变化、断线、换账户和重复请求。`application review stays in Panel` 用记录宿主调用的数组确认副作用。

```ts
await app.press("label:加入草稿");
expect(sent.length).toBe(0);
expect(drafts.length).toBe(1);
expect(drafts[0].startsWith("已有输入")).toBe(true);
```

- [ ] **2. 看失败**　`nsh test interfaces/panel/modules/chat/ApplicationView.test.tsx` 与 `cargo test --locked -p alephcore --lib application_confirmation_bound_once` 应分别缺少可信操作区和确认实现。
- [ ] **3. 实现复核**　校验声明、字段类型范围、大小、来源、作用域和修订。只在可信 Panel 中说明应用、版本、字段和接收会话，由人决定。确认时复查同一绑定、同一字段及当前授权。取消或任何一项变化都要重新复核。按请求号查回执，重复请求不重复写入，未知结果先查而不重放。旧应用版本不得自动使用新权限。
- [ ] **4. 实现结果处理**　`Quote` 用阶段一 `appendFeedback` 追加到原会话，按请求号去重，保留未发输入，不调用发送。`SaveVersion` 只新增一次不可变版本，旧实例停留在原版直至用户显式切换。切新版本前保留未提交输入或让用户决定是否放弃，新增权限需单独获准。面板关闭或重连后不得自动恢复确认。
- [ ] **5. 验证**　步骤 2、`cargo test --locked -p alephcore --lib application_` 和 `just i18n-check` 通过。确认应用重复发意图无法重复保存、不能批准或交易。
- [ ] **6. 提交**　`git add -- shared/protocol/src/workbench/application.rs src/workbench src/gateway/handlers/workbench/application.rs interfaces/panel locales && git commit -m 'feat(panel): 在可信工作空间复核应用请求'`

### Task 6: 验收完整模拟器并清理过渡路径

**Files:** 修改 `C/Workbench.tsx`、`C/WorkspacePicker.tsx`、`C/workspaceReferences.ts`、`C/ApplicationView.tsx`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/App.test.tsx`、`interfaces/panel/src/workbench.rs`、`interfaces/panel/web/host.js`、`desktop/nsh-shell/src/panel_host.rs`、`shared/ui_logic/src/panel/workbench.rs`、`qa/workbench/adaptive.py`、`qa/workbench/test_adaptive.py`、`qa/workbench/fixtures/strategy/index.html`。校对 `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING,CAPABILITY_SETTINGS,DESKTOP_SHELL,MODE_SYSTEM,CANVAS,DESIGN_WORKFLOW}.md`。

**Interfaces:** 给阶段一 TS `ResourceKey` 和 Rust 选择器扩展 `application → catalog` 显式映射，`ResultRef` 增 `{type:"application"; key:ResourceKey; revision:string}` 分支，Rust 桥为应用无损传递十进制修订。阶段一 `capture --stage 3` 记录 `executed,displayed_revision,frames_after_close,duplicate_writes,active_leases,reason` 及各场景截图。`application_passes(host: str, row: dict) -> bool` 区分必须运行与允许降级的平台。

- [ ] **1. 写测试**　`workspace application history opens summary` 使第 1 版引用在第 2 版存在时仍先展示第 1 版摘要，恢复和重放都不会启动。`test_required_hosts_cannot_fallback` 使用已确认无残留的摘要记录。

```python
self.assertFalse(application_passes('windows', dict(row, executed=False)))
self.assertFalse(application_passes('macos', dict(row, executed=False)))
self.assertFalse(application_passes('windows', dict(row, frames_after_close=1)))
```

- [ ] **2. 看失败**　`python -m unittest discover -s qa/workbench -p test_adaptive.py`、`nsh test interfaces/panel/App.test.tsx --filter 'workspace application'` 应缺平台判定或引用错误。
- [ ] **3. 接通并清理**　先完成摘要与降级展示，再让宿主声明 `workspace_apps_v1`。将获准应用纳入最近对象和消息引用，不新增常驻标签。只在用户选择运行时加载，顶部始终能辨认版本和模拟状态。完成拖动参数、重算、切图、追问、另存、旧版回看及故障恢复。删除未采用的试验适配、临时开关、无调用方的旧分派和无效文案，保留真实兼容消费者。
- [ ] **4. 验证功能**　重跑步骤 2、`just panel-tsx-test`、`just i18n-check`、`cargo test --locked -p alephcore --lib workbench`、`python -m unittest discover -s qa -p 'test_workbench*.py'` 和阶段一的状态机测试。核实授权摘要和实际运行分别有断言。按支持矩阵检查每个降级端的原因与可阅读内容。
- [ ] **5. 校对与提交**　在 Files 所列文档记录三个阶段的入口、组件版本、隔离边界、回退和测试命令，区分设计支持与实际跑过的平台。`git add -- interfaces/panel desktop/nsh-shell/src/panel_host.rs shared/ui_logic/src/panel/workbench.rs qa/workbench docs/reference locales && git commit -m 'feat(workbench): 交付隔离模拟器与多端降级路径'`
- [ ] **6. 双平台实测**　`python qa/workbench/adaptive.py capture --revision HEAD --host windows --stage 3 --out target/qa/phase3/windows`，macOS 替换两处平台名。两端均要记录运行、图形变化、仅一次保存、零隐式发送、断源后旧内容清除、挂起终止、恢复和循环开关后的释放。缺证据、跳过、模拟运行和仅有摘要不能计入通过。再执行 `linux`、`remote`、`web` 和 `mobile` 的适用清单。将阶段二合格提交记为 `PHASE2`，按阶段二任务 7 的 `matrix` 和 `compare` 命令替换为 `"$PHASE2"` 与 `target/qa/phase3/`，用同一脚本重测共同负载，单列新增的应用启动和交互数据。保存原始结果、失败样本、版本和对照差距。
- [ ] **7. 交付与回退演练**　在隔离配置关闭应用运行能力，复测旧文档、表格、工作台、应用摘要和原稿留存。恢复能力后必须由用户显式重启。更新既有文档中的实测结论，`git add -- docs/reference && git commit -m 'docs: 记录工作空间平台实测与回退范围'`。核对分支范围、未达目标及残余风险，不在本计划中合并 main 或发布。
