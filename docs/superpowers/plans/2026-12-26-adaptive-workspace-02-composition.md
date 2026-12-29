# 对话动态工作空间 02 · 声明式组合 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让模型用同一个版本化组件目录组合交易、办公、编码、设计任务，让用户从真实选区继续对话。

**Architecture:** 扩展 `workspace_document` 与 `surface`，保留现有资源键、存储、回执和宿主。Core 验证引用并执行有界计算，Panel 原位更新获准组件。四类任务是组合验收样本，禁止按模式硬编码四个页面。

**Tech Stack:** Rust 1.101.0、serde、schemars、NSH 0.11.0、TSX、Python、已有模拟交易定点类型。

**Spec:** [批准的设计 §3–7](../specs/2026-12-26-adaptive-workspace-design.md) · 依赖[阶段一合格提交](2026-12-26-adaptive-workspace-01-host.md)

## Global Constraints

- 工作树限项目 `.worktrees/`，使用 `design/task-workspace` 或其隔离后继。先确认分支、阶段一合格提交及工作树状态。所有命令从工作树根目录运行，按任务显式暂存、`git diff --cached --check` 后提交。
- `workspace_v1` 和 `workspace_catalog_v1` 按原义保留。表单和看板最多 256 个组件、8 层布局，`complete` 前不可执行动作。旧对象可回读，未知版本只读，不能通过刷新暗中升级原稿。
- 同一主对象只挂载一个可写编辑器。关联视图只读，显式进入才获得编辑焦点。原稿、修订、授权、计算和接收方由 Core 管理。选择与展示参数仅在本地变化，明确保存或发送才持久化。
- 全程保留“模拟”、现有订单确认、审批和 `workbench.review`。不从模型输出、预览截断数据或未来行情推算真实结果。界面中英文同源，注释英文，文档中文。
- 按阶段一口径逐端记录冷启动至少 10 次、暖展开和连续更新各至少 100 次、拖拽每种组合 100 次且正确上屏 p95 小于 100 毫秒。延迟提升 100 倍、同职责代码减半分别报告实测差距。证据放 `target/qa/`，保留件归档 `.superpowers/verification/`。

## Review Focus

1. 旧客户端与新版 Core 混用时，未协商的组件不能暴露内容或形成空白可写表单（1）。
2. 增量追加形成跨批重复 ID、循环父链或第 9 层时，整次操作原子失败（2）。
3. 同一段选区在换会话、回执迟到或引用更新后，不能把过期数据交给 Agent（3）。
4. 选区跨停牌、空行情、超出播放游标或包含第 51 行时，用户看到的结果必须有正确数据范围（4、5）。
5. 诊断和设计稿的局部标识相同，切换顺序后选区不能串到另一个对象或重复发送（6、7）。

---

## 文件分工和交接

下文 Files 中 `C/` 为 `interfaces/panel/modules/chat/`，`G/` 为 `src/gateway/`，`W/` 为 `src/workbench/`，`P/` 为 `shared/protocol/src/`。协议 `catalog.rs` 负责有版本的可序列化类型，新 `composition.rs` 负责引用约束和查询。原有 `Store` 管事务，网关只做调用者和传输投影。`CatalogView.tsx` 所属编辑器只注册一次。新 `WorkspaceComposition.tsx` 组合已有视图，`workspaceSelection.ts` 只处理选区。每个功能任务的翻译写入 `locales/en/workbench.json` 与 `locales/zh-Hans/workbench.json`，用 `node tools/i18n/generate.mjs` 生成并仅暂存本任务产物。

### Task 1: 协商第二版目录并保护旧读取路径

**Files:** 修改 `P/system_hello.rs`、`P/workbench/catalog.rs`、`shared/client/src/connection.rs`、`G/panel_project_context.rs`、`G/event_emitter/workbench.rs`、`G/server/connection/{mod.rs,dispatch.rs,event_admission.rs}`、`G/handlers/{panel_capabilities.rs,workbench.rs}`、`desktop/nsh-shell/src/panel_host.rs`、`interfaces/panel/web/host.js`、`interfaces/panel/web/host.test.mjs`、`qa/workbench/production_clients.py`、`qa/workbench/production_client.mjs`、`qa/workbench/adaptive.py`。复用 `W/mod.rs` 的 `Command` 解析入口。

**Interfaces:** 新增 `Feature::WorkspaceCatalogV2`，线名 `workspace_catalog_v2`。`pub fn can_present_catalog(version: u32, v1: bool, v2: bool) -> bool` 放在 `P/workbench/catalog.rs`。`CATALOG_VERSION` 保持 1，新增 `COMPOSITION_VERSION: u32 = 2`。新客户端在任务 3 同时请求 v1 与 v2，单独 v2 无效。`qa/workbench/adaptive.py` 增加 `matrix --before REF --after REF --out DIR`，调用 `production_clients.build_client` 与 `verify_clients` 执行两端版本的笛卡尔积。原参数 `modern` 控制 `PanelModel` 是否有连接参数。阶段一与二都已有该参数，新增独立的 `catalog_version: int` 指示预期能力，保留旧基线调用。Core 依然单独检查主体、资源和每项操作。

- [ ] **1. 写测试**　`catalog_version_matrix` 校验 1/2/未知三种目录和四种协商组合。`matrix` 以阶段一和候选客户端分别连接阶段一和候选服务，验证列表、深链、事件、读写和能力关闭后的结果。

```rust
assert!(can_present_catalog(1, true, false));
assert!(!can_present_catalog(2, true, false));
assert!(can_present_catalog(2, true, true));
assert!(!can_present_catalog(2, false, true));
assert!(!can_present_catalog(92, true, true));
```

- [ ] **2. 看失败**　`cargo test --locked -p aleph-protocol catalog_version_matrix` 应缺少版本判定函数。
- [ ] **3. 实现**　沿现有 `WorkspaceCatalogV1` 从 hello、连接、投影到事件准入逐处接入。按原稿的 `catalog_version` 检查列表、直接访问和事件。`workbench.changed` 缺版本字段，Core 在提交时为内部投影附带实际目录版本，禁止从 `kind=surface` 或客户端字段猜测。旧端事件线格式不变。在序列化前过滤不支持的目录，直接访问只提供经授权的兼容摘要或原有明确错误，不暴露未授权源。客户端直到任务 3 能挂载新版前保留旧声明，通过测试客户端先协商。未知版本以已有 `UnsupportedSurface` 只读处理。
- [ ] **4. 验证**　重跑步骤 2、`cargo test --locked -p alephcore --lib workbench` 和 `node --test interfaces/panel/web/host.test.mjs`，检查新增用例实际执行。保留旧版读写证据。
- [ ] **5. 提交**　`git add -- shared/protocol/src shared/client/src/connection.rs src/gateway desktop/nsh-shell/src/panel_host.rs interfaces/panel/web qa/workbench/{production_clients.py,production_client.mjs,adaptive.py} && git commit -m 'feat(workbench): 协商第二版组件目录并隔离旧读取'`

### Task 2: 按同一份契约生成、追加和保存

**Files:** 新增 `W/composition.rs`，修改 `W/mod.rs`、`P/workbench.rs`、`P/workbench/catalog.rs`、`W/catalog.rs`、`W/store.rs`、`W/tests.rs`、`src/builtin_tools/workbench.rs`、`G/handlers/workbench.rs`。

**Interfaces:** 复用 `Body::Surface`、`ResourceKind::Surface`、`Edit`、`Op::AppendComponents`、`Op::FinishSurface` 和 `Op::RefreshReference`。新增 `Component::Embed { id: String, reference: String, role: EmbedRole }`。`EmbedRole` 线值为 `price_chart, risk_table, grid, trend, paragraph, diagnostic, diff, verification, design`。`SourceKind` 在现有 `sheet/simulation` 上增 `document/design_draft/evidence`，`evidence` 是已验证运行记录的引用。`SourceKey::resource(&self) -> Option<ResourceKey>` 在 `evidence` 时为 `None`。`W/composition.rs` 提供 `validate_composition(surface: &Surface) -> Result<(), WorkbenchError>` 和 `supports_catalog(version: u32) -> bool`。

- [ ] **1. 写测试**　扩展 `W/catalog.rs` 现有边界夹具，在 `composition_rejects_invalid_append` 测 256/257、8/9、跨批重复、缺父、环、重复位置、未知角色、无权来源、未完成按钮和失败后修订不变。

```rust
assert_eq!((MAX_COMPONENTS, MAX_DEPTH), (256, 8));
assert!(supports_catalog(1) && supports_catalog(2));
assert!(!supports_catalog(92));
assert!(validate_composition(&cyclic).is_err());
assert_eq!(store.get(&access, &key).unwrap().revision, before);
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib composition_rejects_invalid_append` 应缺少新类型或接受非法追加。
- [ ] **3. 定义协议**　`P/workbench/catalog.rs` 中 v2 只增加可列举的角色和类型化引用。表格对应 `grid/trend`，模拟对应 `price_chart/risk_table`，文档对应 `paragraph`，运行证据对应 `diagnostic/diff/verification`，设计稿对应 `design`。`W/catalog.rs` 与 `G/handlers/workbench.rs` 分别处理工作台键和外部证据。仅允许 Core 从当前会话获准的运行记录解析 `evidence`，无法复核归属时拒绝。稳定标识由 Core 校验，布局只允许已知父项。v1 仍拒绝新增角色。
- [ ] **4. 完成写入**　替换 `Store` 和目录校验中单版本判断，原子验证追加后的整体，校验通过再提交及通知。只有 `finish_surface` 完成后允许已授权动作，重试沿用 `request_id`。`workspace_document` 沿用 `Command`。从已验证的当前轮次获取可用目录版本，缺少能力信息时只创建 v1。暂不开启生产客户端的 v2 写入。用原有 `workbench.get` 的编辑投影返回获准摘要、来源和实际修订，不回传隐藏数据。
- [ ] **5. 验证**　步骤 2、`cargo test --locked -p alephcore --lib workbench` 及 `cargo test --locked -p aleph-protocol workbench` 全过。通过工具依次创建、追加、完成、关闭重开，摘要、布局和标识一致。旧对象不被重写。
- [ ] **6. 提交**　`git add -- shared/protocol/src/workbench.rs shared/protocol/src/workbench/catalog.rs src/workbench src/builtin_tools/workbench.rs src/gateway/handlers/workbench.rs && git commit -m 'feat(workbench): 校验并保存专业组件组合'`

### Task 3: 稳定组件身份、选区与发送确认

**Files:** 新建 `C/WorkspaceComposition.tsx`、`C/WorkspaceComposition.test.tsx`、`C/workspaceSelection.ts`、`C/workspaceSelection.test.ts`，修改 `C/CatalogView.tsx`、`C/workbenchDraft.ts`、`C/draftAttachments.ts`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/shell/sdk.ts`、`desktop/nsh-shell/src/panel_host.rs`、`interfaces/panel/web/host.js`。

**Interfaces:** `Binding = {endpoint:string; subject:string; project:string; generation:string; session:string; instance:string; kind:string; id:string; revision:string}`，`generation` 取宿主的连接、项目和权限代次组合。`Selection = {source:Binding; component:string; range:Range}`，`Range` 是按 `type` 区分的 `cells`（行列 ID 数组）、`time`（标的、起止时间十进制串）、`paragraph`（块 ID）、`lines`（文件、侧别、首尾行）、`shape`（元素 ID 数组）。导出 `sameBinding(a: Binding,b: Binding): boolean`、`canQuote(pick: Selection, current: Binding | null): boolean`、`WorkspaceComposition(props: CompositionProps): JSX.Element`，`CompositionProps` 含已验证的 `surface`、当前来源、`readOnly`、`select(pick: Selection): void` 和 `open(source: Binding): void`，沿用宿主取得的授权范围。

- [ ] **1. 写测试**　`selection_stays_with_source` 与 `composition reorder preserves state` 用同一组件 ID 不同作用域的样本，测试撤销、换项目、只读、确认中来源变化、重复点击与输入法。

```ts
expect(canQuote(pick, {...pick.source, instance:"other"})).toBe(false);
expect(canQuote(pick, {...pick.source, generation:"next"})).toBe(false);
expect(canQuote(pick, {...pick.source, project:"other"})).toBe(false);
expect(canQuote(pick, {...pick.source, revision:"6"})).toBe(false); // source is revision 5
expect(canQuote(pick, null)).toBe(false);
expect(canQuote(pick, pick.source)).toBe(true);
```

- [ ] **2. 看失败**　`nsh test interfaces/panel/modules/chat/workspaceSelection.test.ts interfaces/panel/modules/chat/WorkspaceComposition.test.tsx` 缺少导出或重排丢草稿。
- [ ] **3. 实现**　按工作对象和稳定组件 ID 复用实例。`CatalogView` 用索引关联布局、组件和来源，不再为每项遍历全部数据。只渲染已校验片段。未知角色或源不可用时保留布局、移除内容，禁止动作。沿用阶段一队列与 `appendFeedback`，用户确认前仅写入草稿。发送前复查实例、权限、修订及接收方，过期显示重新选择。只读可以查看，不借选区写入原稿。
- [ ] **4. 开启协商并验证**　原生与 Web 在实际支持的角色范围内协商，缺少呈现器的角色只显示只读摘要。按 Panel 现有断点测试宽窄屏、主题、字号与键盘导航。运行生成器、步骤 2、`nsh test interfaces/panel/modules/chat/CatalogView.test.tsx`、`just i18n-check`。断言未完成、旧回执和恢复重放均产生 0 次发送。
- [ ] **5. 提交**　`git add -- interfaces/panel desktop/nsh-shell/src/panel_host.rs locales && git commit -m 'feat(panel): 增量呈现有稳定身份的组件和选区'`

### Task 4: 让模拟图表与风险表共享已知行情

**Files:** 修改 `W/composition.rs`、`W/trade.rs`、`G/handlers/workbench.rs`、`C/WorkspaceComposition.tsx`、`C/TradeChart.tsx`、`C/TradePanel.tsx`、`C/TradePanel.test.tsx`、`C/WorkspaceComposition.test.tsx`。

**Interfaces:** 在 `W/composition.rs` 建 `RiskWindow { symbol: String, start: u64, end: u64, quantity: Units }` 与 `RiskResult { count: usize, downside: Amount }`。`risk_window(sim: &Simulation, query: &RiskWindow) -> Result<RiskResult, WorkbenchError>` 为只读计算，通过 `workbench.get` 的 `presentation: "editor"` 查询。仅在 v2 下由 `G/handlers/workbench.rs` 的 `parse_panel` 取出 `query: {component, source_revision, kind:"risk", symbol, start, end, quantity}`，其余字段仍按 `Command::Get` 严格解析。时间和数量按十进制串传输。来源必须取自已获准的组件引用，校验修订后只读计算，不写入仓位。`downside` 标为“区间首个收盘价至最低价的模拟损失”，明确不含费用。

- [ ] **1. 写测试**　`composition_risk_hides_future` 夹具使用收盘 10、最低 8、仓位 3，游标后再放一根最低价 1 的行情。另测非交易时段、负数量、空区间、溢出和不同标的。UI 测试 `risk selection keeps drawings`。

```rust
let r = risk_window(&sim, &query).unwrap();
assert_eq!(r.count, 2);
assert_eq!(r.downside, "6".parse::<Amount>().unwrap());
assert!(risk_window(&sim, &empty_window).is_err());
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib composition_risk` 应缺少函数。
- [ ] **3. 实现**　复用模拟账本可见行情和定点运算。按标的、前 `cursor` 根已知柱和闭合时间区间求交，停牌不插值，空集显示无数据。仓位乘以首收与最低价之差，检查溢出。Core 重验来源修订。`TradeChart` 传 `time` 选区，风险表只接受仍匹配的返回。固定画线、缩放与模拟标识，按钮只能显式打开原生模拟确认。
- [ ] **4. 验证**　步骤 2、`nsh test interfaces/panel/modules/chat/TradePanel.test.tsx interfaces/panel/modules/chat/WorkspaceComposition.test.tsx` 应通过。调整数量 3 到 2 后显示 4，订单写入次数为 0。
- [ ] **5. 提交**　`git add -- src/workbench src/gateway/handlers/workbench.rs interfaces/panel locales && git commit -m 'feat(workbench): 联动可见模拟行情与风险表'`

### Task 5: 打通周报表格、趋势与段落编辑

**Files:** 修改 `W/composition.rs`、`G/handlers/workbench.rs`、`C/SheetEditor.tsx`、`C/OfficeEditor.tsx`、`C/WorkspaceComposition.tsx`、`C/WorkspaceComposition.test.tsx`、`C/WorkbenchEditing.test.tsx`。

**Interfaces:** 新增 `selected_cells(grid: &Grid, rows: &[String], column: &str) -> Result<Vec<String>, WorkbenchError>`。给任务 4 的 v2 查询增加 `{component, source_revision, kind:"cells", rows, column}`，返回同一修订按原行序的显示值，拒绝未知行列或重复行，不改变 v1 预览。`cells` 选择经绑定校验后驱动趋势，段落写入复用 `Op::PutBlock`，复制表格继续用 `Op::CopyGrid`。

- [ ] **1. 写测试**　`composition_grid_beyond_preview` 使用 51 行 9 列，第 51 行第 9 列单独设置 999。`report snapshot stays independent` 修改源表后检查复制内容与联动视图区别。

```rust
assert_eq!(selected_cells(&grid, &["r51".into()], "c9").unwrap(), vec!["999"]);
assert!(selected_cells(&grid, &["deleted".into()], "c9").is_err());
```

- [ ] **2. 看失败**　`cargo test --locked -p alephcore --lib composition_grid` 应缺查询或返回被截断的数据。
- [ ] **3. 实现**　旧 `catalog_sources` 的 50 行、8 列预览不能代替计算输入。Core 按真实键、行列、修订及传输预算读取，超限显式分段或要求缩小范围。选区变化只重算对应视图。切入段落前保留表格草稿、输入法状态，提交冲突按原稿修订处理。来源变更后固定版本需显式刷新，正文快照保持原值。
- [ ] **4. 验证**　步骤 2 与 `nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx interfaces/panel/modules/chat/WorkspaceComposition.test.tsx` 应通过。手动选第 51 行、追问段落、改源表、重开周报，核对实际值与回执。
- [ ] **5. 提交**　`git add -- src/workbench/composition.rs src/gateway/handlers/workbench.rs interfaces/panel locales && git commit -m 'feat(workbench): 连接表格选区、趋势与周报正文'`

### Task 6: 让诊断、差异和验证结果可追溯

**Files:** 修改 `W/composition.rs`、`G/handlers/workbench.rs`、`C/Diff.tsx`、`C/ToolCard.tsx`、`C/workspaceReferences.ts`、`C/WorkspaceComposition.tsx`、`C/WorkspaceComposition.test.tsx` 和 `interfaces/panel/App.test.tsx`。

**Interfaces:** `EvidenceRef = {session:string; run:string; message:string; call:string}` 收紧阶段一证据引用，`reference` 中的 `id` 使用 Core 解析的同会话记录标识。`EvidenceChange = {owner:EvidenceRef; version:string; change:Change}` 保留 `Diff.tsx` 的 `Change` 和实际文件版本。`evidenceLines(ref: EvidenceRef, changes: readonly EvidenceChange[], path: string): EvidenceChange | null` 只返回归属和路径均匹配的唯一记录。`lines` 选择同时保留文件版本、左右侧和对应行号。

- [ ] **1. 写测试**　`workspace evidence keeps run and line` 让两个运行对同一路径给出不同差异，注入晚到的第一轮结果、同名文件、缺失输出、被裁剪行和未执行测试。

```ts
expect(evidenceLines(ref, changes, "missing.rs")).toBe(null);
expect(evidenceLines(ref, changes, "src/login.rs")?.owner.run).toBe(ref.run);
expect(evidenceLines({...ref, call:"other"}, changes, "src/login.rs")).toBe(null);
expect(app.shows("测试通过")).toBe(false);
expect(app.shows("src/login.rs")).toBe(true);
```

- [ ] **2. 看失败**　`nsh test interfaces/panel/App.test.tsx --filter 'workspace evidence'` 应缺定位或误换焦点。
- [ ] **3. 实现**　按消息与调用归属从已授权执行记录中解出诊断、变更和测试状态，禁止用任意文件路径发起读取。未取得对应证据时回到原记录并清楚说明。复用 `Diff`，选择诊断只定位匹配版本，测试阶段事件仅更新验证区。选区追问进入原会话，不自动运行命令。
- [ ] **4. 验证**　重跑步骤 2 和 `cargo test --locked -p alephcore --lib workbench`。手动停留在差异第 42 行再完成测试，确认选区、滚动、输入框和证据归属不变。
- [ ] **5. 提交**　`git add -- src/workbench/composition.rs src/gateway/handlers/workbench.rs interfaces/panel locales && git commit -m 'feat(workbench): 关联真实诊断、变更与验证证据'`

### Task 7: 设计选区与跨模式验收

**Files:** 修改 `C/CanvasLibrary.tsx`、`C/CanvasEditor.tsx`、`C/CanvasEditor.test.tsx`、`C/workspaceSelection.ts`、`C/WorkspaceComposition.tsx`、`C/WorkspaceComposition.test.tsx`、`C/DesignPreview.tsx`、`qa/workbench/adaptive.py`、`qa/workbench/test_adaptive.py`、`qa/workbench_dual.py`。校对 `docs/reference/{FEATURE_LOCATOR,CAPABILITY_SETTINGS,SUBSYSTEM_ROUTING,MODE_SYSTEM,CANVAS,DESIGN_WORKFLOW,DESKTOP_SHELL}.md`。

**Interfaces:** `designPick(source: Binding, component: string, ids: readonly string[]): Selection` 生成 `shape` 选区。阶段一 `capture --stage 2` 增加四种组合的 `reorder,remove,replace` 变体和发送记录，`compare` 保留同负载检查。

- [ ] **1. 写测试**　`design selection remains bound` 给两份设计稿相同元素 ID，在无本机预览权限、重排、删除、替换、重复点击和重新打开时验证反馈归属。

```ts
const pick = designPick(a, "main", ["title"]);
expect(canQuote(pick, {...a, id:"other"})).toBe(false);
expect(canQuote(pick, a)).toBe(true);
```

- [ ] **2. 看失败**　`nsh test interfaces/panel/modules/chat/WorkspaceComposition.test.tsx --filter 'design selection'` 应缺设计适配器。
- [ ] **3. 实现**　复用原生画布、已授权选区及已有设计选项。切换选项保留位置，发送前重查画布版本和元素。不能启动受管预览时仍允许编辑可用设计稿。移除已由共用选区和来源投影替代的重复逻辑，保留原协议适配。
- [ ] **4. 验证**　运行步骤 2、`just panel-tsx-test`、`just i18n-check`、`python -m unittest discover -s qa/workbench -p 'test_*.py'`。对四类任务分别重排、去掉组件、换内容，验证没有模式模板依赖，重复发送、重复编辑实例和越权读取均为 0。
- [ ] **5. 记录并提交**　更新上述文档的目录版本、支持角色、快照语义、数据限制及验证入口。`git add -- interfaces/panel locales qa/workbench qa/workbench_dual.py docs/reference && git commit -m 'feat(workbench): 组合设计选区并覆盖跨模式交互'`
- [ ] **6. 实机交接**　将阶段一合格提交记为环境变量 `PHASE1`。执行 `python qa/workbench/adaptive.py matrix --before "$PHASE1" --after HEAD --out target/qa/phase2/matrix`，四组连接的协商与读写必须符合任务 1。运行 `python qa/workbench/adaptive.py capture --revision HEAD --host windows --stage 2 --out target/qa/phase2/windows`。用同一脚本将 `HEAD` 改为 `"$PHASE1"`，输出到 `target/qa/phase2/base/windows`。执行 `python qa/workbench/adaptive.py compare --before target/qa/phase2/base/windows --after target/qa/phase2/windows --out target/qa/phase2/delta/windows`。在其余受支持主机重复。核实旧端可继续工作、降级只读、会话切换后释放。发生回退时停止新 v2 写入，保留原稿及授权摘要。记录合格提交给[阶段三](2026-12-26-adaptive-workspace-03-apps.md)。
