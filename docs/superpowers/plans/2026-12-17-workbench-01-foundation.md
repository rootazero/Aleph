# 对话右栏实施计划 1 · 接通现有八个视图

> 执行者须先使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，按任务逐项勾选 `- [ ]`。实施前读完设计和所做任务依赖的接口。

**目标**　旧端继续使用原有功能，新端由同一份能力快照决定右栏能打开什么。

**架构**　扩展既有 `PanelTabDescriptor` 和 `TabRegistry`。Rust 负责投影、选择和代次，NSH 负责挂载内容与焦点。保留每种资源的原有授权入口。

**技术栈**　Rust、Serde、Zahir、NSH 0.10.0、Desktop IPC、Gateway v1、Python 3。

**设计**　[已批准的统一工作台设计](../specs/2026-12-17-right-pane-workbench-design.md) 第 31 至 87、112 至 126、157 至 189 行。

## 全局约束

- 这是总入口。按顺序执行本篇、[共享写入和五个实验版本](2026-12-17-workbench-02-resources.md)、[Design 和 Work](2026-12-17-workbench-03-editors.md)、[Trade](2026-12-17-workbench-04-trade.md)、[生成界面和联合验收](2026-12-17-workbench-05-catalog.md)。每篇交付后均可用已有功能，未就绪的功能不发布声明。
- 五篇均在 `.worktrees/right-pane-foundation` 的 `codex/right-pane-foundation` 工作。命令以该目录为根。产品基线 `dac5ae9c90`，设计提交 `9a9e1b5598`。禁止改主工作树、真实数据或三个参考库。测试数据、构建和原始记录限 `target/`。使用仓库已有锁文件与构建入口。
- 下文 `提交「消息」` 表示核对本任务文件清单，逐路径执行 `git add -- <本步路径>`、`git diff --cached --check -- <本步路径>`、`GRAPHIFY_SKIP_HOOK=1 git commit -m "消息" -- <本步路径>`。每个任务独立提交，未通过的检查保留原始证据。最后在分支内刷新图谱。
- `核验双端 <场景>` 的命令由任务 1 定义。每次新增生产路径都要在同一 Core 同时打开 IPC 和 `gateway:network`，交换先后顺序。Windows 用 Remote 和 Web，不能记作本机 IPC。每个场景覆盖首次、取消、重开、冲突、断线、撤权和异会话隔离。平台无此能力时记录不可用原因。
- 仅内置视图可注册。保留已有社区主页面。模式、宿主、生成内容均不能授权。禁止新建平行 registry、React 运行时或通用的网页 RPC 桥。代码注释用英文，文档用中文。
- 实施时先跑每个新测试验证失败，最小实现后用原命令复测。下文断言节选中的变量取自对应夹具和真实返回值。所有过滤测试检查命中数。除设计明确指定的行为外，数据库布局、精度、组件上限、接口名和文件划分均为实施建议。

## 审阅重点

1. 星图刷新失败时，键盘和鼠标都能到达重试操作。见任务 1。
2. 恢复的主导航里出现已迁到右栏的键，不能选中或渲染它。见任务 2。
3. 新端遇到损坏的快照，不能恢复旧权限。见任务 3。
4. A 会话关闭的本轮资源在切到 B 再回来后仍不弹出。见任务 4。
5. 打开入口随重连消失时，焦点退回当前会话输入框。见任务 5。

---

## 文件分工与顺序

协议只声明类型和内置常量。共享 Rust 投影使用一份注册表。Core 组合连接和能力事实。`interfaces/panel/src/lib.rs` 投影给 `shell`，`modules/chat` 只持有编辑草稿和显示状态。各任务列出的已有文件为修改点，标“新增”的文件随对应功能提交。路径中的花括号表示逐项展开。

### 任务 1　恢复可点击基线并记录双端现状

**文件**　`interfaces/panel/{modules/MemoryNebula.tsx,App.test.tsx}`。新增 `qa/{workbench_dual,test_workbench_dual}.py`、`qa/workbench/baseline.py`、`docs/superpowers/runs/2026-12-17-workbench.md`。读取 `qa/{research_dual,auto_mode_dual}.py`、`qa/nsh_s3_chat/run.py` 的隔离启动和配对流程。

**接口**　`python3 qa/workbench_dual.py target/debug/aleph-server target/workbench/<场景> --case <场景>`。先用 `cargo build --locked -p alephcore --bin aleph-server` 更新被测二进制。每次输出 `result.json`，含提交、服务实例、两个连接标识、通道、主体、场景、顺序和断言，失败返回非零。

- [ ] 在改动前用 `nsh test interfaces/panel/App.test.tsx --filter 'Nebula keeps its graph' --trace` 重现 1280 × 900 的 `Retry graph` 命中 `First note`。沿用原断言，增加键盘重试和窄屏检查。
- [ ] 复用 `qa/nsh_s3_chat/run.py` 的图像采集和输入驱动编写 `qa/workbench/baseline.py`。先用已知落点验证屏幕识别和计时，再用 `python3 qa/workbench/baseline.py --commit dac5ae9c90 --out target/workbench/before` 记录原八项排序、焦点、首个正确帧和代码范围。基线以 `git archive` 解至当前工作树的 `target/workbench/`，不切换分支。保存可复测的发行产物。
- [ ] 写 `test_baseline_requires_two_live_peers`，断言 `assertEqual(len(set(peer_ids)), 2)`、`assertEqual(len(set(server_ids)), 1)`，断开其中一端或两端都是 Web 时必须失败。
- [ ] 运行 `PYTHONPATH=qa python3 -m unittest test_workbench_dual`，先看到驱动缺失。
- [ ] 将星图错误和列表放入同一非重叠布局，保留旧图和选中项。实现 `baseline` 场景，两个连接同时保持，互读同一测试会话，断开网络能力后 IPC 仍可用。把原始失败、冷暖样本及版本索引写入验证记录。
- [ ] 重跑上述用例、`just panel-tsx-test` 和双端 `baseline`，要求原失败消失、整套零失败、负对照被识别。既有 901/902 结果保留在原基线列。
- [ ] 分路径提交「fix: 避免星图笔记遮住重试操作」和「test: 固定工作台双端与性能基线」。

### 任务 2　给既有声明增加位置，主导航保持兼容

**文件**　`shared/protocol/src/{lib,panel}.rs`，新增 `shared/protocol/src/workbench.rs`。更新 `shared/ui_logic/src/panel/{discovery,layout,projection,registry,source}.rs`、`src/extension/{panel,panel_publication/tests}.rs`、`src/gateway/handlers/panel_capabilities.rs`、`interfaces/panel/src/lib.rs` 中现有构造点和单测。

**接口**　`PanelTabDescriptor.placement: PanelPlacement`。`PanelPlacement::{MainTab,Workspace(WorkspaceSpec)}` 在声明内用 `slot` 区分 `main_tab` 与 `workspace`，旧式主页面省略 `slot`。`WorkspaceSpec` 绑定 `ViewId`、`Renderer::{Native,WebviewHtml,WebviewOrigin,PixelStream}`、`document_kind`、`accepts`、`capability`、`availability`、`context`。权限、键、顺序、版本、状态沿用外层。`TabRegistry::workspace_rows(&self) -> Vec<PanelTabDescriptor>` 读取同表，`rows()`、`ordered()` 和布局恢复只向主导航返回主页面。

- [ ] 添加 `placement_roundtrip`、`reject_workspace_shadow`、`restored_workspace_never_main`。断言 `assert_eq!(encode(decode(old)), old)`、`assert!(projection.registry().workspace_rows().len() == 8)`、`assert!(!restored.slots.iter().any(is_workspace))`。分别注入同键两位置、社区伪造、未知版本和主页面夹带专有字段，整份拒绝。
- [ ] 运行 `cargo test --locked -p aleph-protocol -p shared-ui-logic -p aleph-panel-ui --lib`，确认新接口缺失或错误接受声明。
- [ ] 在协议定义 `legacy_workspace_declarations() -> Vec<PanelUiCapabilityDeclaration>`，顺序为 `files, canvas, research, browser, design, tray, activity, approvals`，构造一份供新 Core 和旧 Core 兼容分支共用的声明。按 `BuiltIn`、`Verified`、键、入口和版本校验后再分区。缺少 `slot` 仅接受合法的旧主页面，拒绝未知位置。保留真正暂时不可用的社区主页面占位。
- [ ] 重跑三包测试及 `cargo test --locked -p alephcore --lib panel`，旧 JSON、主导航布局、社区权限、重复键均通过，生产构造点无遗漏。
- [ ] 提交「feat: 在既有 Panel 注册表区分主页面与工作台」。

### 任务 3　将协商结果接入快照和两类客户端

**文件**　`shared/{protocol/src/system_hello,client/src/connection}.rs`、`src/gateway/server/connection/{mod,local_ipc,web_v1,dispatch}.rs`、`src/gateway/{panel_project_context,handlers/mod,handlers/panel_capabilities}.rs`、`desktop/nsh-shell/src/panel_host.rs`、`interfaces/panel/{web/host.js,web/host.test.mjs,shell/panelRpc.ts,shell/view.ts,shell/sdk.ts,shell/Shell.tsx,src/lib.rs,App.test.tsx}`、`qa/workbench_dual.py`。

**接口**　`Feature::WorkspaceV1` 对应 `workspace_v1`。`PanelCallerContext::workspace_v1(&self) -> bool` 只读连接实际协商结果。`PanelModel.view` 增加 `workspace` 并沿用已有 `projectionError`，`PanelSdk.workspaceViews(): readonly WorkspaceViewSpec[]` 供当前连接使用。`WorkspaceViewSpec` 为 `shell/view.ts` 的只读投影，`ViewId` 由协议中的内置标识产生，保留 `id`、显示名、渲染器、状态、原因和资源匹配字段。

- [ ] 添加 `workspace_negotiation_matrix` 和 `workspace denies downgrade`。对四种新旧组合，断言 `assert_eq!(legacy_wire_count, if both_new { 8 } else { 0 })`，只计算原八项以便后续扩展。新端接旧 Core 正常快照显示原八项。协商成功后收到空列表、非法声明、过期项目代次或鉴权失败时断言 `expect(newWrites).toEqual([])`，不启用兼容列表。
- [ ] 运行 `cargo test --locked -p alephcore --lib workspace_negotiation_matrix` 与 `node --test interfaces/panel/web/host.test.mjs`，确认旧握手缺特性。核对命中过新增测试，零匹配不计通过。
- [ ] 两个 `system.hello` 入口把 `granted` 交给 `DispatchPeer`，经现有请求上下文传至 `project_panel_snapshot`。保留快照空参数，按实际挂载、调用人和宿主收窄八项。一次追加全部声明，保留扁平的项目上下文与现有字段。同步处理 Shell 首次加载和项目切换。旧端不收到右栏，只有明确未协商且旧快照有效才使用兼容列表。连接切换清空旧授予。
- [ ] 重跑上述测试和 `cargo test --locked -p aleph-client -p aleph-nsh-shell -p aleph-panel-ui --lib`、`nsh test interfaces/panel/App.test.tsx --filter 'workspace denies downgrade'`。核验双端 `negotiation`，用新旧实际客户端与基线服务交叉匹配，含无本机浏览权、仅托盘、失效快照和旧连接迟到。
- [ ] 提交「feat: 按连接协商发布工作台能力」。

### 任务 4　按资源选视图，统一处理自动打开和恢复

**文件**　修改 `shared/protocol/src/workbench.rs`，新增 `shared/ui_logic/src/panel/workbench.rs`、`interfaces/panel/src/workbench.rs`，在 `shared/ui_logic/src/panel/mod.rs`、`interfaces/panel/src/lib.rs` 导出，单测随模型。

**接口**　`ResourceKey { session: String, kind: ResourceKind, id: String }`（`ResourceKind` 为按 `snake_case` 序列化的封闭枚举） 定义在 `shared/protocol/src/workbench.rs`。`WorkbenchModel::reduce(&mut self, event: WorkspaceEvent) -> WorkspaceEffect` 处理 `Open, Offer, Dismiss, Switch, Invalidate, Revoke`，返回 `Show, Hint, Keep, Close, Explain` 之一。NSH 绑定 `WorkbenchModel.dispatch(event: unknown): unknown` 只做转换和错误映射。视口按连接主体、项目和资源键隔离，单例以视图键代替 ID。

- [ ] 写 `open_prefers_valid_exact_match`、`dismiss_survives_session_switch`、`old_generation_never_reopens`，验证 `assert_eq!(offer_after_a_b_a, Keep)`、`assert_eq!(dirty_offer, Hint)`、`assert_eq!(next_idle_turn, Show(key))`。同一资源更高修订更新原实例。未知文件可解释地转文件入口，撤权不能走该回退。
- [ ] 运行 `cargo test --locked -p shared-ui-logic -p aleph-panel-ui --lib workbench`，先确认缺少状态转换。
- [ ] 按已授权显式选择、资源种类、精确内容类型、顺序、键稳定选择。校验端点、主体、项目代次、连接、会话、前台运行和修订，旧入口先调用资源已有的列表或读取方法，由 Core 校验作用域。后续新原稿按任务 7 的 `workbench.get` 解析，不向客户端授予额外读取权限。打开中、编辑中、组合中或待保存时仅提示，点击提示后重新解析权限和版本，允许用户主动切换。全屏、团队和后台不抢焦点。关闭记录跟随会话和运行，损坏恢复条目仅丢该项。撤权清理草稿和选区，断线保留同主体未提交输入。
- [ ] 重跑 `workbench` 过滤测试，覆盖空目录、撤销后同键重装、重复投递、乱序返回和多端不同滚动位置。
- [ ] 提交「feat: 统一资源匹配和自动打开状态转换」。

### 任务 5　将八个原视图接入共享工作台，删除旧分支

**文件**　`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/shell/{WorkspacePane.tsx,Shell.tsx,sdk.ts}`、`interfaces/panel/modules/chat/{CanvasLibrary,CanvasEditor,ResearchPane,BrowserWorkspace,DesignPreview,WorkspaceTray,ConversationFiles,SessionActivity,ExecutionApprovals}.tsx`、`interfaces/panel/App.test.tsx`、`qa/workbench_dual.py`。新增 `interfaces/panel/modules/chat/{Workbench,Workbench.test}.tsx`。检查 `interfaces/panel/shell/PanelRightWorkspace.tsx` 的构建及动态引用。

**接口**　`Workbench(props: WorkbenchProps): JSX.Element` 接收当前 `PanelSdk`、可见性、上下文和原组件回调，`openResource(key: ResourceKey, preferred?: ViewId): void` 与 `offerResource(key: ResourceKey, runId: string): void` 走任务 4。按 `ViewId` 穷尽分发，标识对应关系用 Rust 导出的键集合测试，禁止再按模式注册。

- [ ] 写 `workspace restores visible opener`、`workspace releases hidden viewers` 和八项参数化用例。断言 `expect(focus).toBe('composer')`、`expect(hiddenFrameRequests).toBe(0)`。检查点击提示后只打开对应资源，收起后恢复可见入口或回到输入框，托盘不能跨主体，历史研究手动开，研究首改等待工具结算，审批必须经原入口，设计反馈带原草稿，Canvas 深链接和演示可恢复。
- [ ] 运行 `nsh test interfaces/panel/modules/chat/Workbench.test.tsx`，先证实旧挂载或缺少资源入口无法满足断言。
- [ ] 复用 `WorkspacePane`、原标题和可访问名称。切页先完成已确认输入，保留焦点、选区、缩放、草稿，停帧、取消订阅、释放 WebView 和本视图的浏览租用。恢复时重新校验。崩溃只影响本视图，重试取最新版本。移除 `Chat.tsx` 的 `WorkspaceView`、`workspaceTabs()`、重复可用性、标题、关闭和挂载分支，保留业务回调。确认无加载路径后删除 `PanelRightWorkspace.tsx`，如有实际调用则迁移该调用后删除。
- [ ] 运行 `just panel-tsx-test`、双端 `legacy`，并执行 `python3 qa/auto_mode_dual.py target/debug/aleph-server target/workbench/auto` 和 `python3 qa/research_dual.py target/debug/aleph-server target/workbench/research`。要求宽窄布局、鼠标拖宽、键盘调宽与重置、焦点、旧用例和双通道均通过，Remote 和 Web 不启动本机浏览器。
- [ ] 提交「refactor: 用共享工作台承接对话原有八项视图」。
