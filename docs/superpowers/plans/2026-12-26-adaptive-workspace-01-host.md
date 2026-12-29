# 对话动态工作空间 01 · 统一宿主 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 取消常驻分类栏，让对话直接打开当前工作，同时保留 14 项入口、用户的编辑状态和真实执行证据。

**Architecture:** Core 保持资源和授权权威，共享 Rust 状态机裁决显示。Panel 适配提议、读取和交互，宿主管理尺寸和焦点。沿用现有 `workspace_v1`，不改变老客户端的目录顺序。

**Tech Stack:** Rust 1.101.0、NSH 0.11.0、TSX、Python、Node、现有原生和 Web 测试宿主。

**Spec:** [批准的设计 §1–4、§5 第一阶段、§6–7](../specs/2026-12-26-adaptive-workspace-design.md)

## Global Constraints

- 只在 `D:/Workspace/Aleph/.worktrees/task-workspace` 的 `design/task-workspace` 或项目 `.worktrees/` 下从其已核实提交派生的隔离分支执行。先运行 `git status --short --branch` 与 `git rev-parse --show-toplevel`。不要在 main 执行。
- 本系列命令相对工作树根目录，使用 Bash，`python` 指可导入 Pillow 的环境。临时结果写 `target/qa/`，长期证据按任务归档到 `.superpowers/verification/`。脚本支持有空格的路径，缺少依赖和真实宿主须明确报告，不能记作通过。
- 三阶段沿用设计 §6–7。每个缺陷先以自动检查复现，再记录根因、修复与回归。复用已刷新且无模型参与的三个模块图查调用方。源码有变时对更新后的模块快照运行 `graphify update . --no-cluster`，用 `git grep`、编译和实测复核删除范围。全仓图谱缺失时明确报告覆盖范围。
- 以 `ad00fcba94` 为旧版。首次改产品前固定测量范围。冷启动至少 10 次，暖展开与连续更新各至少 100 次，每种可运行拖拽组合 100 次，正确上屏的 p95 小于 100 毫秒。
- 分开报告延迟提升 100 倍和代码减半两个挑战目标的实测差距。100 条通知合并成 1 次读取只证明请求数变化。完整功能、授权、输入和回退优先。
- 仅一个共享 Panel。保留模拟标识、审批、回执、只读、无会话画布及本机 Desktop IPC 限制。代码注释英文，文档中文，界面中英文走已有翻译生成器。
- 每个任务在前一项通过后执行。下面的提交命令只加入该任务 Files 列出的变更及相关生成物。先用 `git diff --cached --check` 核对，不能夹带无关改动。

## Review Focus

1. 翻译回调取代双语字面量后，基线仍应识别八个旧键，缺项必须报错（1）。
2. 同名资源换了会话实例或授权代次，旧响应不得恢复草稿或泄露旧内容（3、4）。
3. 首次读取尚未完成时收到无关表格通知，不能导致额外重读或漏掉真正的来源变化（3）。
4. 用户用输入法或键盘阅读时，即使新阶段到达也要保留选区和焦点（4、5）。
5. 旧消息引用的对象已删除，不能把另一个同名对象或新的测试结果当成原证据（6）。

---

## 文件分工和交接

`qa/workbench/` 保存观测器与离线判定，`shared/ui_logic/src/panel/workbench.rs` 负责切换规则，`interfaces/panel/src/workbench.rs` 保留跨语言适配。`interfaces/panel/modules/chat/Workbench.tsx` 负责驱动，新增同目录的 `workspaceReads.ts`、`WorkspacePicker.tsx` 和 `workspaceReferences.ts` 分别处理读取合并、按需选择和引用。`Chat.tsx` 只传入会话、结果和已有编辑器，`shell/WorkspacePane.tsx` 持有唯一外框。以下 Files 中目录别名 `C/`、`Q/` 分别展开为 `interfaces/panel/modules/chat/`、`qa/workbench/`，命令使用真实路径。

### Task 1: 恢复跨版本基线识别

**Files:** 修改 `qa/workbench/baseline.py`、`qa/test_workbench_dual.py`、`qa/test_workbench_docs.py`。读取 `shared/protocol/src/workbench.rs`、`locales/en/workbench.json`、`locales/zh-Hans/workbench.json`。

**Interfaces:** 保留 `source_scope(source: Path) -> dict` 的 `path` 与 `declarations`，后者为有序 `(key, zh, en)` 列表。新增 `legacy_labels(source: Path) -> dict[str, tuple[str, str]]` 解析当前翻译键，保留两条历史源码分支。

- [ ] **1. 写回归测试**　在已有 `test_baseline_discover_legacy_views_after_split` 外加入翻译回调、缺少 `activity`、重复 `canvas`、未知翻译键的临时目录用例。

```python
# test_current_labels_retain_order
rows = source_scope(Path(__file__).resolve().parents[1])['declarations']
self.assertEqual([r[0] for r in rows], 'files canvas research browser design tray activity approvals'.split())
self.assertTrue(all(zh and en and zh != en for _, zh, en in rows))
```

- [ ] **2. 复现**　`python -m unittest discover -s qa -p 'test_workbench*.py'` 应出现 `Expected eight legacy workspace declarations`。确认 `4efbc2b496^` 是字面量，`4efbc2b496` 已使用翻译函数。
- [ ] **3. 修复**　在 `Q/baseline.py` 从基线自身的标签映射取首个标题键并查两份 locale。按源码出现顺序过滤 `LEGACY`，先查重再转换，缺翻译明确报出键。当前界面导航验收独立于历史顺序。文档检查断言 13 个声明各有一个已知呈现入口，另有且仅有一个本地 `context`。
- [ ] **4. 验证**　重跑步骤 2，当前和历史样本通过，故意损坏的样本抛出预期异常。`python -m unittest discover -s qa/workbench -p 'test_*.py' -v` 记录缺的浏览器环境，后续实测前补齐。
- [ ] **5. 提交**　`git add -- qa/workbench/baseline.py qa/test_workbench_dual.py qa/test_workbench_docs.py && git commit -m 'fix(qa): 兼容工作台国际化前后的基线声明'`

### Task 2: 固定可复测的真实操作和统计口径

**Files:** 新建 `Q/adaptive.py`、`Q/test_adaptive.py`、`Q/host_scope.json`。复用 `Q/baseline.py`、`Q/metrics.py`、`Q/screen_probe.py`、`Q/windows.ps1`、`Q/macos.swift`、`Q/linux.py`、`Q/production_clients.py`、`Q/production_client.mjs`、`Q/remote.py`。按需扩充这些适配器。

**Interfaces:** `summarize_run(rows: list[dict], expected: int) -> dict` 返回 `p50_ms,p95_ms,wrong,missing,passed`。统一入口 `python qa/workbench/adaptive.py <capture|compare> --out DIR`。`capture` 另接 `--revision REF --host windows|macos|linux|remote|web|mobile --stage 1|2|3`，`compare` 接 `--before DIR --after DIR`。在 `Q/adaptive.py` 定义 `capture(revision: str, host: str, stage: int, out: Path) -> int` 和 `compare(before: Path, after: Path, out: Path) -> int`。`remote` 固定并记录两端版本与链路，`mobile` 在阶段三记录能力和回退，不套用桌面拖拽指标。

- [ ] **1. 写测试**　`test_missing_or_wrong_frame_fails` 用带时间戳的 100 条人工样本检查最近秩，注入丢失、错误位置、重复事件号、仅有 RPC 返回和不同设备记录。

```python
rows = [dict(seq=i, start_ms=0, visible_ms=i, correct=True) for i in range(1, 101)]
self.assertEqual(summarize_run(rows, 100)['p95_ms'], 95)
self.assertFalse(summarize_run(rows[:-1], 100)['passed'])
rows[0]['correct'] = False
self.assertFalse(summarize_run(rows, 100)['passed'])
```

- [ ] **2. 看失败**　`python -m unittest discover -s qa/workbench -p test_adaptive.py` 应缺少观测模块。
- [ ] **3. 实现观测**　在 `Q/adaptive.py` 将输入、首次正确截图、元素位置、运行号与修订绑定。用 `git rev-parse --verify` 固定提交，以 `git archive` 分别取旧版和候选。观测脚本来自同一检出。只用相同构建级别、未插桩的真实产品计时。`production_clients.build_client` 追加测试代码后执行 `cargo test --no-run`，其产物仅用于兼容性检查。分别测首次正确画面、事件到正确数据、直接操作到反馈三段延迟的 p50 和 p95。拖拽调用 `metrics.summarize`，仅拖拽用 100 毫秒门槛。缺帧、错帧、重复序号或缺实际画面都不能通过。冷启重启客户端，暖态只收起重开。使用固定数据重放编辑、突发更新、拖拽和切会话。分别输出机器、平台、版本、构建、窗口、连接、原始样本、截图索引、读取次数、传输量、句柄、内存与隐藏后活动。相同负载才比较，分母为零报告不可比。`compare` 对未完成或错误样本返回非零。
- [ ] **4. 固定代码范围**　`Q/host_scope.json` 登记设计 §6 四个文件以及 `Chat.tsx` 中提议、恢复、分派片段的起止符号。以旧提交归档为输入，复现 417、168、44、530 行，再单报完整范围。记录替代文件和迁移片段，去重，排除测试与生成物。报告旧职责、新功能和总净变化三列。
- [ ] **5. 实测旧版**　重跑步骤 2 应全过。在对应主机执行 `python qa/workbench/adaptive.py capture --revision ad00fcba94 --host windows --stage 1 --out target/qa/before/windows`，其余主机替换两处主机名。先确认每个关键动作都有真实观测、样本数达标，保存基线后再改生产路径。旧版不具备的新增场景标为新增，不生成虚假比值。
- [ ] **6. 提交**　`git add -- qa/workbench && git commit -m 'test(workbench): 记录工作空间真实操作与同职责基线'`

旧版和候选都使用独立测试配置。三阶段共用的比较规则为按平台和场景报告旧延迟除以新延迟、距 100 倍的差额、同职责行数变化及距减半的差额。错误数据不参与比值。

### Task 3: 合并失效通知并消除加载空窗

**Files:** 新建 `C/workspaceReads.ts`、`C/workspaceReads.test.ts`。修改 `C/CatalogView.tsx`、`C/CatalogView.test.tsx`、`C/Workbench.tsx` 和 `interfaces/panel/modules/Chat.tsx`。

**Interfaces:** 定义 `Change = {session_key:string; kind:string; id:string; revision?:string; run_id?:string}`。`createReadQueue(flush: (changes: readonly Change[]) => Promise<readonly Change[]>): { push(event: Change): void; dispose(): void }`。`flush` 返回实际读到的对象及来源修订，队列仅丢弃已覆盖通知。每个已验证连接代次、主体、项目、会话实例、对象及读取投影拥有独立队列。`CatalogView.tsx` 将本地 `Read` 以 `CatalogRead` 导出，提供 `readCatalog(sdk: PanelSdk, key: CatalogKey): Promise<CatalogRead>`，`CatalogKey` 来自 `workbenchDraft.ts`。给 `Workbench.tsx` 的 `ViewData` 和 `CatalogPanel` 的 `PanelProps` 增加 `catalog?: CatalogRead`，只在作用域与修订仍匹配时复用。

- [ ] **1. 写测试**　用现有 `survey` fixture 对 `workbench.get` 计数，增加 `catalog refresh batch` 和 `catalog pending dependency`。以下断言中的 `reads` 是宿主记录的该方法调用数组，`before` 是初次稳定后的长度，`change` 沿用测试夹具。

```ts
await Promise.all(Array.from({length: 100}, () => change()));
await app.waitFor("survey");
expect(reads.length - before).toBe(1);
expect(app.shows("survey")).toBe(true);
```

同时断言 100 条无关事件为 0 次、1 条命中后 99 条无关表格事件仍为 1 次。另在队列测试中控制 `flush` 的完成时机，同步推送 100 条再释放首读，加入相邻的 `9007199254740992` 和 `9007199254740993`，验证最终修订、不同来源、未知依赖、旧实例和先失效后返回。`catalog lost event recovers` 在断线期间改变修订且不发事件，重连授权后须重读一次并看到新值。
- [ ] **2. 复现**　`nsh test interfaces/panel/modules/chat/CatalogView.test.tsx --filter 'catalog'` 应观察到多余读取或空白。分散在不同事件循环的宿主消息另测在途上界，不把它们算作同一批。
- [ ] **3. 实现**　同步到达的通知按来源键保留最高规范十进制修订，用位数和字典序比较。同批延后一次处理，在途只积累未覆盖的更新。完成后按返回版本过滤，仍落后则补读一次。无进展时转入可重试状态，重连重新授权并核对当前修订。初读前登记来源，取得引用后再比对。新通知立即使受影响的复核失效，撤权与换实例直接释放队列。`load()` 不再先清除已获准的画面，撤权、不可用来源和过期投影仍立即隐藏。检查 `sequence`、实例及草稿所有权后再原位更新。
- [ ] **4. 接线**　让 `Workbench` 的 `surface` 读取直接取得 `presentation: "editor"` 并传入 `CatalogPanel`。已挂载对象只收刷新，`Chat.tsx` 只提议新对象。移除第二次挂载读取，保留手动选择、冲突、回执未知和重试路径。
- [ ] **5. 验证**　`nsh test interfaces/panel/modules/chat/workspaceReads.test.ts interfaces/panel/modules/chat/CatalogView.test.tsx` 应全过。连续多批必须看到中间进展和最终值，关闭后没有再读。
- [ ] **6. 提交**　`git add -- interfaces/panel/modules/Chat.tsx interfaces/panel/modules/chat/{workspaceReads.ts,workspaceReads.test.ts,CatalogView.tsx,CatalogView.test.tsx,Workbench.tsx} && git commit -m 'fix(workbench): 合并刷新并保持已授权画面'`

### Task 4: 集中自动展开、用户接管和恢复规则

**Files:** 修改 `shared/ui_logic/src/panel/workbench.rs`、`interfaces/panel/src/workbench.rs`、`C/Workbench.tsx`、`C/Workbench.test.tsx`、`interfaces/panel/modules/Chat.tsx`。检查 `C/workspaceReveal.ts` 与 `C/workspaceReveal.test.ts` 调用方。

**Interfaces:** 保留 `WorkbenchModel::reduce(&mut self, event: WorkspaceEvent) -> WorkspaceEffect`。新增 `Interact { scope: Scope }`、`Pin { scope: Scope, value: bool }`、`Follow { scope: Scope }`，给 `Activity` 增加默认 `false` 的 `compact`。TS 控制器增加 `interact(): void`、`pin(value: boolean): void`、`follow(): void`、`pinned(): boolean` 和 `proposals(): readonly Resource[]`。沿用 `Offer/Resolve` 的来源和请求校验。

- [ ] **1. 写状态转移测试**　在现有测试模块用 `scope/key/activate/read` 构造自动打开 A 后到达 B 的序列。`workspace_pin_survives_reconnect_not_revoke`、`workspace_ime_and_compact_never_steal`、`workspace_manual_beats_pending` 覆盖固定、输入、恢复、延迟响应和代次切换。`workspace_offer_priority` 表驱动覆盖设计 §3 六行，含同任务接替、跨任务提示、团队、后台、全屏、窄屏、重放、无运行号、手动关闭再开和多对象提示合并。

```rust
m.reduce(WorkspaceEvent::Pin { scope: s.clone(), value: true });
assert!(matches!(read(&mut m, &s, &b, true, 2), WorkspaceEffect::Hint { .. }));
assert_eq!(m.active.as_ref().map(|r| &r.key), Some(&a));
```

- [ ] **2. 看失败**　`cargo test --locked -p shared-ui-logic --lib --no-default-features --features panel panel::workbench` 应缺少事件或把用户正在读的对象替换掉。
- [ ] **3. 实现**　按设计 §3 的优先级裁决。只允许未被操作的系统视图被同一任务的新阶段接替，默认以当前有效运行关联，跨轮同键原位更新。固定和阅读保护属于当前会话的客户端状态。固定和最近位置按端点、主体、项目及会话实例恢复，明确撤权或实例变化立即清除。离开前先保存可恢复草稿，失败时提供保存、放弃、取消。`workspace_dirty_cancel` 断言取消保留草稿、选区和主对象。版本冲突提供比较、复制或按新版本重做。手动选择使待处理自动请求过期，关闭抑制本轮。保留原有 `Dismiss/Invalidate/Revoke` 区别，先确认新代次权限再恢复。提示按对象归并，显示最新及其余数量，历史结果仍可从消息找回。
- [ ] **4. 接线与清理**　复用现有 `model.dispatch`。TS 采集焦点、滚动、键盘、缩放、输入和草稿信号，禁止定时猜测。删除重复自动切换判断，保留传输与可用性校验。编辑器离开时终止帧、计时器、订阅和查看租约，重连不重放副作用。`git grep -n decideReveal -- interfaces/panel` 若只剩独立测试，先把其有效断言迁到 Rust 再删除两份旧文件。禁止把修订转成不安全的 JS 数字。
- [ ] **5. 验证**　重跑步骤 2 及 `nsh test interfaces/panel/modules/chat/Workbench.test.tsx`，旧测试与新序列均通过，断线和撤权结果可区分。
- [ ] **6. 提交**　`git add -- shared/ui_logic/src/panel/workbench.rs interfaces/panel/src/workbench.rs interfaces/panel/modules/Chat.tsx interfaces/panel/modules/chat && git commit -m 'refactor(workbench): 集中用户接管与恢复规则'`

### Task 5: 用一个主对象和按需选择器替代标签行

**Files:** 新建 `C/WorkspacePicker.tsx`、`C/WorkspacePicker.test.tsx`。修改 `C/Workbench.tsx`、`C/Workbench.test.tsx`、`C/ContextSheet.tsx`、`C/CatalogView.tsx`、`interfaces/panel/shell/WorkspacePane.tsx`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/App.test.tsx`、`locales/en/workbench.json`、`locales/zh-Hans/workbench.json`。使用 `node tools/i18n/generate.mjs` 更新受影响生成物。

**Interfaces:** 导出 `WorkspaceTab = ViewId | "context"`，`PickerItem = {id: WorkspaceTab; label: string; key?: ResourceKey}`。`pickerItems(items: readonly PickerItem[], query: string): PickerItem[]` 仅接收获准投影和已核验最近项。`WorkspacePicker(props: {items: readonly PickerItem[]; choose(item: PickerItem): void; cancel(): void; t: Translator}): JSX.Element`。调用任务 4 控制器和既有 `openResource`、`directory`。

- [ ] **1. 写测试**　`workspace opens without permanent tabs` 在现有 `App.test.tsx` 中按完整投影和受限投影运行。断言标题与关闭各一个、无常驻目录、手动打开无对象时可搜索、选完收起、14 条路径逐项可达。以下断言位于已打开文档且选择器关闭的中文样本。

```ts
expect(app.shows("模拟交易")).toBe(false);
expect(app.shows("表单与仪表盘")).toBe(false);
expect(app.shows("label:关闭工作区")).toBe(true);
```

另测 `context` 缺完整记录或缺 `files` 时不可见，搜索中撤权立即移除，键盘 Escape 先退出选择器，再关闭宿主。窄屏进入和返回保留输入法、草稿及消息锚点。`workspace focus and announcements` 检查宽屏自动打开不抢焦点、手动关闭回发起控件或输入框、读屏能得知错误和合并更新且不逐帧播报、固定和收起均不隐藏审批提醒。
- [ ] **2. 看失败**　`nsh test interfaces/panel/App.test.tsx --filter 'workspace opens without permanent tabs'` 应仍显示分类行。
- [ ] **3. 实现**　`WorkspacePane` 保持拖宽及键盘调整，把重置放到更多菜单。`Workbench` 去掉 `PanelTabs` 和重复标题，展示主对象名、固定、跟随、选择器与关闭。一个 `context` 入口，刷新留在内容区。优先恢复最近获准对象，无对象时进入选择器。标题和更多菜单也能打开选择器。按已确认最近项、当前可用操作排序，重复名称显示来源，空结果显示原因和返回入口。窄屏自动通知放在对话内。待审批仍可从可信入口到达。保留主题、焦点回退及读屏状态提示。
- [ ] **4. 迁移旧用例**　按设计 §3 表逐项把依赖点击常驻标签的用例改成结果引用或选择器操作。保留具体内容、归属、恢复、只读和错误断言。重生成翻译，检查无多余生成差异。
- [ ] **5. 验证**　`nsh test interfaces/panel/modules/chat/WorkspacePicker.test.tsx`、`nsh test interfaces/panel/App.test.tsx --filter workspace`、`just i18n-check` 全过。实看宽窄屏、中英文与窗口控制区，没有重复关闭和三行标签。
- [ ] **6. 提交**　`git add -- interfaces/panel locales && git commit -m 'feat(panel): 通过工作对象和选择器进入右栏'`

### Task 6: 从对话进入成果并携带选区返回

**Files:** 新建 `C/workspaceReferences.ts`、`C/workspaceReferences.test.ts`。修改 `C/Workbench.tsx`、`C/TradePanel.tsx`、`C/TradePanel.test.tsx`、`interfaces/panel/src/workbench.rs`、`C/MessageBody.tsx`、`C/ToolCard.tsx`、`C/SheetEditor.tsx`、`C/CanvasLibrary.tsx`、`C/DesignPreview.tsx`、`C/draftAttachments.ts`、`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/App.test.tsx` 及同任务 5 的翻译源和生成物。复用 `C/Diff.tsx` 和现有画布发送路径。

**Interfaces:** 扩展 `Workbench.tsx` 的 `ResourceKey.kind` 支持 `simulation`，`TradePanel` 新增 `recordId?: string`。`ResultRef = {type:"object"; key:ResourceKey; revision?:string} | {type:"evidence"; session:string; run:string; message:string; call?:string}`。`referenceState(ref: ResultRef, current: string | null): "missing" | "evidence" | "current" | "changed"`。`appendFeedback(draft: string, note: string): string` 只合并草稿，发送沿用当前会话逻辑。

- [ ] **1. 写测试**　`historical result keeps provenance` 用当前会话的 `key` 构造旧引用。删除原对象再新建同名对象不得按标题打开。`workspace simulation opens exact record` 让同一会话有 A、B 两条记录，点 B 后看到 B，删 B 后只能提示缺失，重连不能恢复订单确认。`workspace selection keeps composer` 覆盖单元格、画布、网页和原型，检查取消时零发送、确认时仅一次、草稿和接收会话正确。

```ts
expect(referenceState({type:"object", key, revision:"3"}, "5")).toBe("changed");
expect(referenceState({type:"object", key}, null)).toBe("missing");
expect(appendFeedback("未发", "A1")).toBe("未发\nA1");
```

- [ ] **2. 看失败**　`nsh test interfaces/panel/modules/chat/workspaceReferences.test.ts` 应缺少引用解析逻辑。
- [ ] **3. 实现**　只从已验证工具结果、已有附件和运行记录生成引用。对象按原键重读，有原修订时显示版本差异，缺修订不猜。`simulation` 映射 `trade`，将其加入 Rust 桥的十进制修订集合，沿用 `TradePanel` 的授权目录按 `recordId` 校验会话实例后打开。目录手动选择仍可用。证据按会话、运行、消息和可用调用键定位，多个候选无法区分时返回原消息。诊断、代码差异、测试记录由 `activity` 呈现，缺结构化证据时返回原工具记录，严禁由消息文字推定测试通过。选区携带对象、修订和用户说明进入原会话草稿。
- [ ] **4. 验证**　重跑步骤 2、`nsh test interfaces/panel/App.test.tsx --filter workspace` 和 `just panel-tsx-test`。实际切换对象、回看旧结果、编辑草稿时接收新结果，主对象和焦点应稳定。
- [ ] **5. 校对并实测**　更新 `docs/reference/FEATURE_LOCATOR.md`、`SUBSYSTEM_ROUTING.md`、`DESKTOP_SHELL.md`、`CAPABILITY_SETTINGS.md`、`MODE_SYSTEM.md`、`CANVAS.md`、`DESIGN_WORKFLOW.md` 中对应入口与限制。运行任务 1 两组检查、任务 4 Rust 测试和 `just i18n-check`。确认 `git grep -n workspaceReveal -- interfaces/panel` 不再有已替代调用。用下方候选提交重跑任务 2，核实所有 14 项权限组合、重试和资源回收。
- [ ] **6. 提交候选**　`git add -- interfaces/panel locales docs/reference && git commit -m 'feat(workbench): 关联任务证据、历史成果和追问草稿'`
- [ ] **7. 验收交接**　`python qa/workbench/adaptive.py capture --revision HEAD --host windows --stage 1 --out target/qa/after/windows` 后执行 `python qa/workbench/adaptive.py compare --before target/qa/before/windows --after target/qa/after/windows --out target/qa/delta/windows`。按设计逐端重复，核对截图、请求次数、峰值与回收、代码差额。失败就保留样本、补回归、修复并以新提交复测。记录合格提交供[阶段二](2026-12-26-adaptive-workspace-02-composition.md)使用。回退时恢复上一稳定 Panel 和匹配的状态机，不回滚用户数据。
