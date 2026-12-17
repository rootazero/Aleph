# 对话右栏实施计划 3 · Design 改稿与 Work 办公

> 执行者须先使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，按任务逐项勾选 `- [ ]`，沿用[第一篇的提交和双端验证约定](2026-12-17-workbench-01-foundation.md)。

**目标**　设计稿能继续修改和导出，办公文档能在同一版本中保存正文、内嵌表格和计算结果。

**架构**　Design 复用 Canvas 的对象、权限和命令。Work 扩展[第二篇的原稿、回执、表格和编辑队列](2026-12-17-workbench-02-resources.md)。两者都从原稿重开，预览不拥有状态。

**技术栈**　Rust、`CanvasDoc`、`CanvasOp`、`pulldown-cmark`、NSH 0.10.0、现有导出与交付物存储。

**设计**　[设计第 101 至 139、175 至 189 行](../specs/2026-12-17-right-pane-workbench-design.md)。

## 全局约束

- Design 只写有对象标识的稿件。普通网页和孤立 HTML 保留已有获授权的截图及反馈，不写项目源码。旧 Canvas 文档和项目可见性保持兼容。
- 文档、表格都是结构化原稿。复制现有表格时只读指定版本，并给副本分配全套新标识。周报只有一个修订号、一个编辑队列和一条撤销历史。
- Work 限办公用途。HTML 仅用于预览和导出。DOCX、XLSX 沿用插件分工，不宣称无损往返。

## 审阅重点

1. 设计稿保存结果未知时不重复提交，合作者的新版不被旧撤销覆盖。见任务 10。
2. 插行后公式仍指向原单元格，删除再补同位置也不恢复旧引用。见任务 11。
3. 跨行粘贴末格越界时，之前的单元格不变。见任务 11。
4. 在选择源表后、插入前失去复制权限，文档不产生空表或孤立段落。见任务 12。
5. CSV 中带空白前缀的公式状文本、引号、换行须安全往返。见任务 13。

---

## 文件分工

Canvas 原有 Rust 模型和编辑器处理对象。`src/workbench/office.rs` 负责文档结构，独立的 `formula.rs` 只处理表达式。Panel 的表格组件在文档内外复用。转换与导出放在 Core，文件入口只提交资源引用和目标格式。每次新增类型同步更新 `shared/protocol/src/workbench.rs` 和 `src/builtin_tools/workbench.rs` 的工具 schema。

### 任务 10　用 Canvas 编辑设计稿，保留网页反馈

**文件**　`shared/{protocol/src/workbench,ui_logic/src/canvas_ops}.rs`、`interfaces/panel/src/canvas.rs`、`interfaces/panel/modules/chat/{CanvasEditor,CanvasEditor.test,DesignPreview,Workbench}.tsx`、`src/{gateway/handlers/panel_capabilities,workbench/store,builtin_tools/canvas}.rs`、`qa/workbench_dual.py`。

**接口**　`ResourceKind::DesignDraft` 在协议中写作 `design_draft`，`id` 为已有 `canvas_id`。`CanvasEditor` 增加 `intent?: 'canvas' | 'design'`，默认 `canvas`。设计稿将 `CanvasOp::UpsertShape { shape }` 交给 `canvas.apply`，原始 `CanvasApplyParams` 和数值修订号保持不变。关联仅用于发现，读写均重验 Canvas 权限。

- [ ] 在 `CanvasEditor.test.tsx` 写 `design keeps stable identity`、`design unknown acknowledgement rereads` 和 `feedback cannot write`。断言 `expect(after.id).toBe(before.id)`、`expect(applyCountAfterLostReply).toBe(1)`、`expect(writesFromStaleUndo).toBe(0)`、`expect(pageWrites).toEqual([])`。
- [ ] 运行 `nsh test interfaces/panel/modules/chat/CanvasEditor.test.tsx` 确认具体新行为缺失。
- [ ] 接通 Canvas 创建或打开后与当前会话的关联，添加设计稿声明。选中后可改文字、颜色、位置、尺寸，键盘微调，拖拽只在结束时提交。复用原反向操作、PNG 和 SVG 导出。设计稿路径遇冲突先显示新版和草稿，未知结果先 `canvas.get`，禁止自动覆盖。保留普通 Canvas 原有行为。普通网页显示反馈入口，设计稿无需本机浏览授权。
- [ ] 重跑控件测试、`cargo test --locked -p alephcore --lib canvas`、`cargo test --locked -p aleph-panel-ui --lib canvas`。核验双端 `design`，用同一对象执行人改、Agent 改、陈旧撤销、重开、导出，比较实际像素和 SVG 内容。网页只生成反馈，项目文件哈希不变。
- [ ] 提交「feat: 在共享画布中编辑设计稿并隔离网页反馈」。

### 任务 11　为独立表格实现稳定引用和原子粘贴

**文件**　新增 `src/workbench/formula.rs`。修改 `src/workbench/{mod,office,tests}.rs`、`src/workbench/office/tests.rs`（新增，放置公式与粘贴测试）、`interfaces/panel/modules/chat/{SheetEditor,WorkbenchEditing.test}.tsx`、`qa/workbench_dual.py`。

**接口**　`CellValue::{Text,Number,Formula}`，`CellRef { row: String, column: String }`。`parse_formula(text: &str, grid: &Grid) -> Result<Expr, FormulaError>` 将 A1 坐标绑定到 ID。`recalculate(grid: &mut Grid) -> Result<(), WorkbenchError>` 以依赖顺序更新结果。`Op::Paste`、`InsertRow`、`InsertColumn`、`DeleteRow`、`DeleteColumn` 走 `Store::apply`。

- [ ] 写 `formula_tracks_ids`、`bad_last_cell_rolls_back`。A1 为 2、A2 为 3，断言 `assert_eq!(value("=SUM(A1:A2)*2"), 10)`。引用目标前插行后值不变，删除再新建显示 `#REF!`。循环、除零分别显示 `#CYCLE!`、`#DIV/0!`，拒绝脚本、未知函数和超限表达式，越界批次版本不变。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench::office`，确认公式和整批操作尚未满足断言。
- [ ] 仅解析数值、单元格、括号、四则运算和 `SUM` 范围。限定表达式深度、依赖和网格大小，使用显式工作队列防深链递归。把计算错误保存在结果中，把非法输入在提交前整批拒绝。表格支持基础样式、区域选择、键盘导航、行列增删和一次粘贴一次撤销。只发送一次结束操作。
- [ ] 重跑 Rust 测试和 `nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx`，核验双端 `sheet`，粘贴、修改依赖、撤销、重开后结果一致，取消和预览不增加版本。
- [ ] 提交「feat: 加入稳定单元格引用和整批表格编辑」。

### 任务 12　把表格快照嵌入可编辑周报

**文件**　`src/workbench/{office,store,tests}.rs`、`src/gateway/handlers/{workbench,panel_capabilities}.rs`、`interfaces/panel/modules/chat/{SheetEditor,Workbench,WorkbenchEditing.test}.tsx`、`qa/workbench_dual.py`。新增 `interfaces/panel/modules/chat/OfficeEditor.tsx`。

**接口**　`ResourceKind::Document` 对应 `Body::Document(Vec<Block>)`，`Block` 以稳定 ID 标记标题、段落、列表和 `Grid`。`Op::CopyGrid { source: ResourceKey, revision: Revision, block_id: String }` 只携带来源和目标位置。`copy_grid(source: &Grid) -> Result<Grid, WorkbenchError>` 复制内容、样式和公式并重映射全部内部引用。后续表格操作指定目标块 ID。

- [ ] 写 `report_snapshot_is_independent`、`revoked_copy_rolls_back_text`、`mixed_undo_is_one_revision`。断言 `assert_ne!(copy_row_id, source_row_id)`、`assert_eq!(report_after_source_edit, snapshot)`、`assert_eq!(after_undo.revision.0, before_undo.revision.0 + 1)`。
- [ ] 先跑 `cargo test --locked -p alephcore --lib workbench`，确认无法创建混合文档。
- [ ] 在同一事务读取获准复制的指定源版本，过期、不可读、禁止复制或外部引用皆拒绝整批。新建与复制的内嵌表使用相同控件和父文档 `Draft`。段落和表格共享一次 `flush`，联合撤销时比对最新版本，展示复制的是当时版本。保留不同块的焦点和未提交输入。
- [ ] 运行上述测试与 `nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx`。核验双端 `report`，本机插表、Web 改源表、Web 同批改周报文字与副本。桌面只见一个新版本。反向修改不影响源表，撤权失败无局部写入。
- [ ] 提交「feat: 周报正文与表格副本统一保存和撤销」。

### 任务 13　导入 Markdown 和 CSV，按同版原稿导出

**文件**　新增 `src/workbench/formats.rs`。修改 `src/workbench/{mod,tests}.rs`、`src/{export/document,builtin_tools/artifact_publish,gateway/handlers/workbench}.rs`、`src/gateway/server/connection/rpc.rs`、`interfaces/panel/modules/chat/{ConversationFiles,OfficeEditor,SheetEditor}.tsx`、`qa/workbench_dual.py`。

**接口**　`import_office(format: OfficeFormat, bytes: &[u8]) -> Result<Body, WorkbenchError>`、`export_office(doc: &Document, format: OfficeFormat) -> Result<Vec<u8>, WorkbenchError>`。`OfficeFormat::{Markdown,Csv,Html}`，HTML 只导出。按任务 7 的方法注册清单接通 `workspace.import` 和 `workspace.export`。`Command::Import` 以已获授权的会话文件为来源，复用 `create` 和新建回执。`Command::Export` 使用 `key, revision, request_id, format`，复用已授权的交付物发布路径，回执绑定产物 ID、源键和导出版本。

- [ ] 写 `csv_quotes_and_formula_text`、`export_pins_single_revision`、`markdown_supported_blocks`。断言 `assert_eq!(csv_number, "-2")`、`assert!(escaped_text.starts_with('\''))`、`assert_eq!(exported_revision, requested_revision)`。加入带空白的 `=,+,-,@` 文本、双引号、嵌入换行、中文和 HTML 特殊字符。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench::formats` 验证失败。
- [ ] 用已锁定的 `pulldown-cmark` 读取支持的块。CSV 处理引号、双引号转义、CRLF、UTF-8 BOM 和不等宽错误，普通文本按首个有效字符防公式注入，数值按值输出，公式只导出计算结果。HTML 从一次已授权的不可变快照生成，使用原离线导出和大小限制，按请求号固定导出产物 ID。发布中断时先核对该 ID 的内容与源版本再补回执，防止重复产物。发布失败不写成功回执。文件入口可从导出记录找回获准访问的原稿。
- [ ] 重跑转换测试、`cargo test --locked -p alephcore --lib artifact_publish`，核验双端 `export`。解析实际导出文件并对照同版标题、正文、表格和公式结果，重开编辑仍保留公式。验证权限变化、重复导出及大文件拒绝。
- [ ] 提交「feat: 支持办公导入和带源版本的离线导出」。
