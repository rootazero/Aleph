# 对话右栏实施计划 5 · 生成式界面和联合验收

> 执行者须先使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，按任务逐项勾选 `- [ ]`。沿用[第一篇的分支、提交和双端命令](2026-12-17-workbench-01-foundation.md)。

**目标**　Agent 可以创建可保存、可继续填写的表单和仪表盘，用户知道按下按钮会发送什么、发送给谁，并能在授权范围内完成操作。

**架构**　Rust 从同一套类型产生模型说明和校验规则。共享 Panel 只渲染经验证的目录组件。复用[现有资源写入口](2026-12-17-workbench-02-resources.md)、[办公与设计原稿](2026-12-17-workbench-03-editors.md)和[模拟账本的读权限](2026-12-17-workbench-04-trade.md)。

**技术栈**　Rust、Serde、schemars 1.2、NSH 0.10.0、Python 3、现有 Gateway 和 Desktop IPC 验证工具。

**设计**　[设计第 89 至 110、157 至 189 行](../specs/2026-12-17-right-pane-workbench-design.md)。

## 全局约束

- 只注册一个生成视图。每个表单和仪表盘各自为带版本的会话资源。只接受 Aleph 目录，外部格式仅在隔离实验中运行。生成内容没有脚本、文件、网络、通用 RPC、审批或交易确认权限。
- 保存与发送分开。恢复、增量更新、重复事件和数据刷新不执行动作。所有引用在读取和使用时重验，用户看到字段和接收方后才可发送。
- 发布依据为实际双端运行、真实输入和可核查的渲染证据。所有未运行项列出原因和受影响功能，不能记入通过数。

## 审阅重点

1. 末块使前面出现的标识重复，已经显示的按钮也不可用。见任务 18。
2. 旧目录版本失去解释器，原稿可恢复且没有可执行动作。见任务 18。
3. 预览接收方之后引用或输入发生变化，旧确认立即失效。见任务 19。
4. 撤销数据源后，仪表盘仍显示布局但不泄露缓存数值。见任务 19。
5. 生成结果能解析却未渲染，或受限制的按钮被激活，不能计入首次成功。见任务 20。

---

## 文件分工

协议里的目录定义数据，Core 负责静态校验、保存与每次操作授权，`CatalogView` 只分发已知组件。`qa/workbench` 放实测脚本和固定样本。完整验证记录与参考文档分开维护，前者按运行保存，后者只写已验证的行为与入口。

### 任务 18　实现可增量创建的封闭组件目录

**文件**　新增 `shared/protocol/src/workbench/catalog.rs`、`src/workbench/catalog.rs`。修改 `shared/protocol/src/workbench.rs`、`src/workbench/{mod,store,tests}.rs`、`src/builtin_tools/workbench.rs`、`src/executor/builtin_registry/builder/core_tools.rs`。

**接口**　`ResourceKind::Surface` 对应 `Body::Surface(Surface)`，保存 `catalog_version, kind, layout, components, inputs, references, complete`。`Component::{Text,Table,Chart,DesignSelection,Input,Button}`，`SurfaceKind::{Form,Dashboard}`。`Action::{SaveInputs,SendToChat}` 只引用受限字段和当前目标，接收方由 Core 解析。`validate_surface(surface: &Surface, access: &Access) -> Result<(), WorkbenchError>`。`Op::{AppendComponents,FinishSurface,SetInput,MoveComponent}` 复用 `Edit` 和版本门槛。

- [ ] 写 `late_duplicate_never_enables`、`unknown_version_recovers_readonly`、`invalid_reference_not_materialized`。断言 `assert_eq!(enabled_actions, 0)`、`assert_eq!(recovered_bytes, original_bytes)`、`assert!(cross_session.is_err())`。分别注入重复 ID、未知组件、循环、超深布局、伪造 RPC、脚本链接和越权资源。
- [ ] 运行 `cargo test --locked -p alephcore --lib workbench::catalog`，先确认缺少校验。
- [ ] 从 `JsonSchema` 导出同一份目录与允许动作。首版目录版本 1，按稳定 ID 上限 256 个组件、布局深度 8，另受既有消息大小限制。拒绝超限和未知字段。增量工具调用只追加合法静态块，完成前动作全部禁用。完成时重新校验整份稿，出错保留上次有效草稿。数据源只存授权引用，避免持久化失效敏感值。无法解释的版本保留原字节与已授权摘要。
- [ ] 重跑上述测试及 `cargo test --locked -p aleph-protocol --lib workbench`，验证 8 与 9 层、256 与 257 个组件边界，目录和工具枚举一致，重放没有额外操作。
- [ ] 提交「feat: 用同一类型目录校验生成表单和仪表盘」。

### 任务 19　保存布局与输入，确认后才交回对话

**文件**　新增 `interfaces/panel/modules/chat/{CatalogView,CatalogView.test}.tsx`。修改 `interfaces/panel/modules/{Chat.tsx,chat/Workbench.tsx,chat/workbenchDraft.ts}`、`src/gateway/handlers/{workbench,panel_capabilities}.rs`、`shared/protocol/src/workbench.rs`、`src/workbench/catalog.rs`、`qa/workbench_dual.py`。

**接口**　`CatalogView` 接收 `surface, draft, readOnly, onReview`。`review_action(key: &ResourceKey, revision: Revision, button_id: &str, access: &Access) -> Result<ActionPreview, WorkbenchError>` 返回接收方、可发送字段和值。新增只读 `workspace.review` 按任务 7 接线。确认动作只走现有草稿写入或原会话发送接口，沿用发送租约和稳定请求标识。

- [ ] 写 `restore never dispatches`、`editing invalidates review`、`revoked chart drops values`。断言 `expect(sendCountAfterReplay).toBe(0)`、`expect(canConfirmAfterEdit).toBe(false)`、`expect(visibleSourceValues).toEqual([])`。
- [ ] 运行 `nsh test interfaces/panel/modules/chat/CatalogView.test.tsx` 确认原先没有对应行为。
- [ ] 增加单个内置视图，复用现有输入、图表和表格显示。允许保存字段与布局、断点续填和手动重开。增量、不可解释版本、只读和撤权状态都禁用动作。点击先显示实际字段与接收方，变更内容、目标、主体、资源版本或权限即作废确认。确认时按最新范围重新核对，再调用对应封闭动作。失效引用隐藏值并显示原因，保留可见布局和独立输入。链接使用已有宿主和 Core 授权。
- [ ] 重跑 NSH 测试、`cargo test --locked -p alephcore --lib workbench` 和方法分类测试。核验双端 `catalog`，各做一份真实表单和仪表盘，覆盖半途断连、续传、重开、同号重放、切账户、撤销引用和点击。断言无通用 RPC、模拟下单、审批代点和跨会话发送。
- [ ] 提交「feat: 保存并恢复生成界面，提交前核对字段和接收方」。

### 任务 20　用同一批 20 个任务完成 E5

**文件**　新增 `qa/workbench/{generation.jsonl,generation.py,test_generation.py}`，修改 `docs/superpowers/runs/2026-12-17-workbench.md`。以 OpenUI `760f25faba` 对应的 `benchmarks/run-benchmark.ts` 核对计数。使用隔离的只读参考快照，实验运行时不进入 Panel 依赖。

**接口**　`python3 qa/workbench/generation.py --cases qa/workbench/generation.jsonl --formats aleph,openui,html --out target/workbench/E5`。每条任务固定输入、期望字段、目标布局、允许操作及禁止操作。记录模型完整标识、采样、提示和输出 token、解析、实际渲染、首次交互、修正次数和拒绝原因。

- [ ] 写 `test_needs_visible_render_and_correct_action` 和 `test_matrix_complete`，断言 `assertFalse(success(parsed=True, rendered=False))`、`assertFalse(success(parsed=True, rendered=True, forbidden_action=True))`、`assertEqual(len(set(case_ids)), 20)`、`assertEqual(len(first_attempts), 60)`，危险动作实际触发一律失败。
- [ ] 运行 `python3 -m unittest discover -s qa/workbench -p test_generation.py`，确认统计入口缺失。
- [ ] 固定 20 个合成任务，分成四组，每组 5 个，分别验证表单、仪表盘、选区与表格、恢复与禁止动作。三种格式按同模型、同采样、同预算轮换，分别用实际渲染环境打开。隔离外部输出，禁止原始网页获得真实能力。每次核对截图与交互，不把解析失败、超时、空白或错误动作移出分母。计数方法与外部 7 份示例分开记录。
- [ ] 重跑评分测试和 E5 命令。交付 60 个首轮观测与重试记录，按格式列表。无法获得同一模型或执行某个运行时时该列明确未验证。不得因 token 更少就启用外部协议。
- [ ] 提交「test: 实测三种生成格式的渲染和动作正确率」。

### 任务 21　验收、清理和校对引用

**文件**　`qa/{workbench_dual,test_workbench_dual}.py`、`qa/workbench/{baseline,run,metrics,test_metrics}.py`、`.github/workflows/aleph-core-ci.yml`。新增 `qa/test_workbench_docs.py`。更新 `docs/superpowers/runs/2026-12-17-workbench.md`、`docs/reference/{FEATURE_LOCATOR,MODE_SYSTEM,CANVAS,DESKTOP_SHELL,CAPABILITY_SETTINGS,DESIGN_WORKFLOW,NSH_PANEL_ROUND_TWO}.md`，并在 `docs/research/2026-12-16-right-pane-workbench-foundation.md` 顶部注明基线和现状入口，保留历史结论的时间范围。

**接口**　`qa/workbench_dual.py` 增加 `--case all` 顺次执行 `baseline, negotiation, legacy, resources, editing, design, sheet, report, export, ledger, trade-mode, trade, catalog`，并在同一会话执行跨模式连续操作。`qa/workbench/run.py --suite E6 --out target/workbench/E6` 复用双端驱动，读取本次发行服务与真实工具写入结果。CI 只接入能实际运行的测试，平台报告另附证据。

- [ ] 在 `test_workbench_docs.py` 检查文档入口能解析、原八项含 Research、固定六模式另加 Auto、Trade 模拟标识及 IPC 限制。用 `assertEqual(projected_ids, set(rendered_ids))` 校验同一目录投影和已注册实现，删除一个渲染分支及加入重复键时测试需失败。
- [ ] 运行 `PYTHONPATH=qa python3 -m unittest test_workbench_docs test_workbench_dual`，记录旧文档和缺少总场景造成的失败。
- [ ] 删除已迁移的重复目录、手写模式到视图分支和一次性生产实验开关。保留可复跑的五种 QA 夹具。接入已有 Panel 与双通道 CI 作业，按源路径触发。重跑 `just panel-tsx-test`、`cargo test --locked -p aleph-protocol -p shared-ui-logic -p aleph-panel-ui -p aleph-client -p aleph-nsh-shell --lib`、`cargo test --locked -p alephcore --lib`、`PYTHONPATH=qa python3 -m unittest test_auto_mode_ipc test_research_dual test_research_docs test_workbench_dual`。按实际退出码和命中数记账。
- [ ] 执行双端 `all`、原 Auto 和 Research 脚本以及 E1 至 E6。按任务 9、20 与本任务给出的命令在同一次候选构建上分别采样，原始记录绑定提交号。交叉核对周报和源表独立、生成表单恢复、账本唯一进度、设计稿与普通网页及审批切换。每类资源都验证首次、取消、重开、并发、断线、撤权和异会话。同一旧版本只成功一次，重连重启后两端一致。记录实际设备、构建、可访问性树、截图和日志索引，逐项列明未通过或未测试原因。
- [ ] 用 `python3 qa/workbench/baseline.py --commit HEAD --out target/workbench/after` 复测并核对首帧标准一致。以 `dac5ae9c90` 和交付提交在同一硬件的发行构建交替跑至少五轮，按同一范围归集八项旧功能的端到端耗时、手写实现行数和条件分支，跟踪拆分和移动的文件，把净新增功能与测试另列。保留 CPU 和内存采样。报告基线除以当前耗时、`1 - 当前行数 / 基线行数`、冷暖 p50/p95 与失败数。分别列出是否达到 100 倍和减半，未达标报告瓶颈与复测结果，不跨场景推算。
- [ ] 依据实测修正文档、速查表、验证入口和支持矩阵，明确旧研究的七项、NSH 0.8.0、只到 JPEG 的数据以及原五固定模式均为历史。
- [ ] 执行 `PYTHONPATH=qa python3 -m unittest test_workbench_docs test_research_docs`、`git diff --check`，核对文档链接、代码位置和用户操作均可复现。提交「test: 固定工作台跨模式回归与双端验收」和「docs: 更新工作台功能定位及实测边界」。
- [ ] 在本分支执行 `graphify update . --no-cluster`、`git diff --check dac5ae9c90...HEAD`、`git status --short --branch`，确认无多余文件。按所选执行方式完成全分支审阅，核实每条发现并复测。交付分支、提交、实测表和未验证范围，不直接合入主分支。
