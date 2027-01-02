# 专业工作空间的操作和验证

截至 `45182de6b1`，M0 至 M5 均未整体验收。M5 已接入[模拟应用发布和只读查看](INTELLIGENT_UI_APPLICATIONS.md)，正式运行仍不可用。以下为专业工作空间的分项结果。切换[模式](../../src/config/types/policies/session_mode.rs)保存后续轮次偏好。实际入口取决于当前会话、项目、连接授权和已有来源。

## 切换与恢复

- **返回表格**　在[工作台](../../interfaces/panel/modules/chat/Workbench.tsx)从最近列表切回原表。同一实例和修订保留范围及已确认的说明。换代、外部更新、端点消失或权限改变后重新选择。跨版 Web 1320 英文从仅剩 B2 焦点改为恢复 A1:B2 四格和说明，390 中文另验单格斜体和说明。
- **查看模拟风险**　在组合中选标的和闭区间，输入正数量。[Core](../../src/workbench/composition.rs)仅取模拟账本游标已覆盖的行情，按区间首个收盘价减最低价再乘数量计算模拟损失，不含费用。来源待确认时撤下旧值，核对来源后重试。服务 `6930dc3899` 双通道交叉读取有 8 次有效查询和 28 次拒绝。配 `8d3d3d1a7b` Web，数量 3 → 2 → 3，损失 6 → 4 → 6，账本未改，未下单。
- **核对周报**　在原表选同一数值列，趋势按源行序取值。普通预览最多 50 行、8 列。跨列不查询，旧服务拒绝时不能用预览补算。跨版实测 I51 为 999。另一次原表 I51 改为 1001，周报内副本仍为 999。打开引用的段落原稿保存到 v3 后，返回组合仍引用 v2，显式采用新版才更新组合。遇到外部修改先核对差异再确认。
- **回看研究依据**　从结论点开证据，按所引记录定位。两次读取同版 `scores.txt`，1320 英文和 390 中文只显示目标段 `April value 8`，未混入 `March value 10`。另两次实验抽样均被沙箱拒绝，有效样本为零。
- **核对代码**　从原回答打开[代码评审](../../interfaces/panel/modules/chat/codeReview.ts)，展开“显示完整差异”，选择修改前或修改后的行，带回草稿再决定是否发送。差异、诊断和验证按原会话、轮次、请求行、工具调用及交付记录归属。缺失或归属不明时不从当前磁盘补齐。撤权后等历史重新获准，证据变化须重新确认。真实编译诊断指向第 42 行，失败测试退出 101，正常测试与筛选命中 0 项都退出 0。工具成功或退出码 0 均不足以证明测试通过。
- **反馈设计稿**　在“设计稿”点“比较方案”，按[三稿评审](#三稿评审)保存取舍、批注和合成稿。仅需把单个图元的说明加入聊天，或没有评审入口时，见[旧画布文本回退](CANVAS.md#设计稿选区与评审边界)。

## 目录与发送边界

[目录](../../shared/protocol/src/workbench/catalog.rs)限定 256 个组件、8 层布局。[组合视图](../../interfaces/panel/modules/chat/CatalogView.tsx)按引用呈现行情 `price_chart`、风险 `risk_table`、表格 `grid`、趋势 `trend`、段落 `paragraph`、诊断 `diagnostic`、差异 `diff`、验证 `verification` 和设计 `design`。角色声明本身不授予读取、编辑或发送权限。

[握手](../../shared/protocol/src/system_hello.rs)取双方支持的特性交集。[Core](../../src/gateway/panel_project_context.rs)要求 v2 目录同时具备 `workspace_v1`、`workspace_catalog_v1`、`workspace_catalog_v2`。[查询](../../src/gateway/handlers/workbench.rs)另按来源要求 `workspace_sheet_v1` 或 `workspace_trade_v1`。`cells` 完整响应含请求编号须在 1 MiB 内。

[选区反馈](../../interfaces/panel/modules/chat/workspaceSelection.ts)在 v2 目录上还需 `live_events` 和 `chat_transcript`。`chat.send.message` 使用 `workspace_feedback`，`text` 与 `selection` 分字段传输，正文非空且不能是斜杠命令。同批同主体、同会话实例，只选一种版本。

- v1 表格另需 `workspace_sheet_v1`，按稳定行列标识定位，见[发送与恢复](INTELLIGENT_UI_ANSWERS.md#发送失败与未知回执)。
- v2 差异另需 `workspace_selection_v2`。面板还要求组合可编辑、具备 `workbench.apply` 与 `workbench.review`，且无待保存修改或冲突。[定位](../../shared/protocol/src/workbench/selection.rs)含资源键、修订、实例、组件、引用、会话与调用归属、路径、前后侧、文件版本及起止行。模型收到的选区数据限侧、路径、版本、行号区间和对应行值。发送不会执行检查命令。
- v3 段落和行情另需 `workspace_selection_v3`，按来源分别协商。在[文档](../../interfaces/panel/modules/chat/OfficeEditor.tsx)中，`workspace_document_v1` 允许从已保存的原稿点“将第 2 段带回对话”。空段占序号，标题、列表、表格不计，按稳定块标识定位。两份周报段次、版本同名时按草稿内引用顺序区分，核对序号再移除，保留哪份由原定位决定。
- v3 [模拟行情](../../interfaces/panel/modules/chat/SimulationComposition.tsx)另需 `workspace_trade_v1` 和 `workspace_trade_time_v1`。选择标的与已揭示的起止时间，核对闭区间后点“将选区带回对话”。可选同一时点。只取该修订的区间行情，未来数据拒绝。段落、行情都先进入可移除的草稿，编辑说明后主动发送。
- v4 单项研究证据独立协商 `workspace_selection_v4`，不要求先取得 v3，不能混入其他引用。按[研究证据](#研究证据)核对资格。

[存储层](../../src/workbench/store/selection.rs)限制每批最多 8 项（v4 仅 1 项）、按类型合计最多 256 格、差异行或行情记录，转义后选区数据最多 32 KiB。一项过期或超限即整批拒绝。发送前复核主体、项目、会话实例、租约与修订。[历史读取](../../src/gateway/handlers/workbench/selection.rs)按当前授权和版本筛选定位，不重放当时给模型的值。明确拒发后先核对原实例再移除或重选，结果不明先查回执。

M4 已有[协议](../../shared/protocol/src/workbench/design_review.rs)、[评审存储](../../src/workbench/store/design_review.rs)、[Core 处理](../../src/gateway/handlers/workbench/design_review.rs)、[桌面 IPC](../../desktop/nsh-shell/src/panel_host.rs)与[受管 Web](../../interfaces/panel/web/host.js)协商、发送前复核和 [Rust 只读预览桥](../../interfaces/panel/src/design_review.rs)。`workspace_design_review_v1` 依赖 v2 目录、`live_events` 和 `workspace_design_v1`。[设备认证连接](../../shared/client/src/connection.rs)不请求评审授权。桌面 IPC、受管 Web 和已验证设备 Panel 可按本次握手分别取得 v3 各来源和 v4 支持，断开即清除。共享令牌本身不增加权限。[设计稿入口](../../interfaces/panel/modules/chat/CanvasEditor.tsx)和[评审界面](../../interfaces/panel/modules/chat/DesignReview.tsx)使用同一份评审记录。下文的 v6、v7 是记录修订号，评审协议仍为 v1。

## 三稿评审

1. 在同一会话关联并保存搜索框、布局和交互三份设计稿。使用可写角色，等画布加载、保存和上传结束，退出文本编辑与批注。点“比较方案”，按比较顺序选 2–8 份，点“创建评审”。也可从“已有评审”按编号和版本重开。在“方案 1”等按钮间切换，查看“设计预览”和“可见图形”，可用“下一页图形”和“下一组元素”继续核对。
2. 以下合成示例从新评审 v1 开始，不添加批注。为三个方案各选一次“采纳”或“保留”，逐次确认后到 v4。
3. 在第三稿点“设置交互”，选“切换显隐”或“按文本筛选”，指定一个输入和另外 1–32 个有文字的结果元素，点“保存交互”后到 v5。在预览切换结果或输入筛选文字，再恢复显示。设置过程中可“取消设置”。
4. 点“合成设计”，在第一稿的搜索框选“使用外观”，第二稿选“使用布局”，第三稿选“使用交互”，核对后点“保存合成设计”得到 v6。“取消合成”放弃这次选择。只读“合成稿”列出外观、位置和交互的出处，原稿不变，未向聊天发送。
5. 回执不明时点“重试原请求”。明确冲突先刷新核对再重新确认。若协作者在上述 v6 回执抵达前保存 v7，刷新应保留已确认的 v6，点“最新版本”才查看 v7。重开后在“评审版本”输入实际确认的修订号（本例为 6），点“查看版本”回看。历史版只读，切回最新版才可修改。

**弃用与改选**　点“弃用”后，合成时该稿的“使用外观”“使用布局”和“使用交互”都会隐藏。要使用已弃用的方案，先退出合成，重新选“采纳”或“保留”，也可改用其他有效来源。交互来源还须已保存交互。

**可选批注**　在对应元素点“批注”，填写非空内容，再点“添加批注”。每次成功添加都会单独增加一个修订。若在上述 v4 先添加一次批注，再保存交互和合成稿，合成稿就是 v7。回看时核对方案、原稿修订和元素，来源无法核验时刷新并重新定位。后台核验中可继续输入，等核验通过再提交。撤权或目录不再返回该评审时，重新获得权限后从列表打开并核对，不能依赖旧草稿。

## 研究证据

在[研究来源](../../interfaces/panel/modules/chat/ResearchPane.tsx)点“将证据带回对话”，核对列表原序号和修订，编辑说明后主动发送。筛选不重排原编号。列表或更新结果不授予资格，写后等待 [research.get](../../src/gateway/handlers/research.rs) 重读。入口缺失时先核对当前 Panel 连接、会话实例、研究所有者、读取授权和租约。只使用当次获准的 `selection_source_ids`。

[Core 资格检查](../../src/research/selection.rs)要求[同一会话无私密研究](../../src/research/store.rs)、目标研究未中断、唯一匹配的非私密可引用来源。核对研究、运行、修订、来源、全文摘要值和观测时间，调用编号须已在本研究登记。当前主体须为会话显式所有者，范围限本人个人空间或已授权项目。仅接受策略允许的规范网页地址，排除文件版本。[模型输入](../../src/gateway/handlers/workbench/selection.rs)仅包含所选非空摘录（最多 1024 字节），不能据此发送整个来源。登记集合只证明编号存在，无法发现换成另一个已登记编号的情形。

[历史和草稿](../../interfaces/panel/modules/Chat.tsx)按来源撤权清理计数，旧授权不能区分时整批清理。同会话任一研究变化都可能影响私密性，须清除研究计数并重读。重授后等待当前授权下的历史返回，迟到的旧页不得恢复或覆盖计数。研究引用失效时先移除失效提示，再重新读取和选择。失败草稿不会自动改成只发正文。

## 验证与缺口

以下 Web 界面均单列 Panel 和服务提交。桌面 IPC 的写入和回读验证协议，不能证明原生窗口完成相同操作。

| 场景 | 已核对的操作与边界 |
|---|---|
| 评审双通道 | 服务 `35cd7fc2006a` 经 IPC 和 Web 各发起一轮，三稿评审至 v8，覆盖批注、合成、冲突和 20 个无效请求。已协商连接各收 8 次通知，未协商连接各 0 次。原稿升至 v3 后仍可回看所引 v2。 |
| 独立取舍与批注 | Web `56101bb884` 配服务 `35cd7fc2006a` 跨版本诊断。1320 英文和 390 中文各采纳、保留、弃用一次，再给第二稿的 `banner` 添加一次批注，桌面 IPC 回读 v5。切到 v1 无该批注，重开 v5 仅第二稿显示批注。三份原稿均未变，未发送聊天消息。 |
| 390 中文、1320 英文评审 | Web `9ae2e10f82` 配 `35cd7fc2006a` 完成选三稿、创建、切换与重开。`dd7d420620` 配 `35cd7fc2006a` 在五次读取后续输批注，重开后 IPC 回读元素和文字。`930f107fcc` 配同服务保存 v6，IPC 回读一致，但并发时误显 v7，窄屏另有一次加载超时。`8131703e8b` 两宽均先显示 v6 再主动切到 v7，`5c3aebf872` 冲突与重叠读取另验四例。 |
| 交互与绘制 | Web `364d6baaf6` 配 `567044a5a2f4` 两宽复测取舍、配置与合成，390 图内着色像素 598→492→598，1320 为 950→763→950。仍需同版原生绘制、输入法与重开验证。 |
| v3 双通道 | 旧服务 `87713ebe4a13` 两端均拒绝段落、可见及未来区间。`567044a5a2f4` 上 IPC 送第 2 段，Gateway Web 送 AAA 200–200，核对四个历史读者、异端幂等与原稿。未协商返回 `-32008`，已授权但定位无效返回 `-32602`。 |
| v3 Web | `2dc8d261f0` 配 `567044a5a2f4`，390 中文和 1320 英文分别发送第 2 段和 AAA 200–200，四次均在受控模型请求和历史匹配，原稿与模拟记录未变。`ec514f81f8` 配同服务，两宽各带回两份周报的第 2 段 v1，移除第二份，仅发送第一份一次。两条摘要及移除名称可区分。原生同名操作、撤权后旧按钮仍待验。 |
| 撤权与重授 | `f79fe2e6f3` 在段落重授后加载早页，旧刷新迟到会抹掉消息 50 的有效计数。`2d0dd7bb59` 同脚本复验保留已核对的计数，当前授权返回的空值仍能清除。此项为 Panel 测试。 |
| v4 | `44e2267d73` 验协议，`35cdaf71ec` 复核调用登记，`102e14953e` 接入摘录读取，`bf2c0d4b52` 验历史分页，`16299ae50c` 验宿主协商，`6e367e057a` 验来源重读与筛选，`f023dfb3e1` 验资格投影。该批覆盖协议、源码切片、SQLite 和无头 Panel。 |
| v4 四连接 | `e179e846e83f` 服务上 Desktop IPC 和 Gateway Web 各发一次，四连接核对历史，缺登记、非所有者、来源排除、私密、修订失配和未授权重放均拒绝。`4c554efe5322` 另跑研究证据、段落和行情回归通过。 |
| v4 Web | `ec514f81f8` 配 `e179e846e83f`，390 中文、1320 英文各筛选 April，选择原序号 2 并发送一次。首次夹具把正文当作模式名，触发 Chat 回退。只将模式响应改为 `chat` 后，两宽均无路由警告，模型各收到一次第二条摘录，未含第一条，历史各显示一条，原研究未变。 |
| v4 macOS 原生 | [探针](../../qa/workbench/study_native.py) `00150c51e7` 配生产归档 `4c554efe5322`，1180×800，英文和简体中文各通过一次。两条同名来源中选第二条，带回草稿和编辑均未发送。主动发送一次后引用计数为 1，历史回执对应第二条，受控模型仅收到该摘录一次，原研究未变。 |
| Windows 工作树 | [Git 路径](../../src/projects/worktrees/git/worktree_path.rs) `d24c1779ee` 的 Windows 单独探针在直接目录、嵌套目录和同盘独立父目录创建退出码从 0/128/128 到 0/0/0。跨盘和特殊长路径未覆盖。`e813f7b21d` 调整[锁与扫描测试](../../src/projects/worktrees/tests.rs)，Windows 协议 18 项通过，Core 内存不足待重跑。 |

[研究证据四连接复测](../../qa/workbench/MACOS.md#研究证据四连接复测)首次在 `real305-study-wire.log` 记录 Web → IPC 历史只见 1/2 条，无在途运行和排队请求，原因未明。`45182de6b1` 配 `d55d86e5f14d` 服务两次双向通过，见 `target/qa/m5/live316b/result.json` 和 `target/qa/m5/live316c/result.json`。复跑未解释首次失败。

按[原生研究选区回传复测](../../qa/workbench/MACOS.md#原生研究选区回传复测)复跑。首次探针生成的输入标记多两位，`answer-input` 退出码 2。共用既有标记生成逻辑后通过。归档 `.superpowers/verification/intelligent-ui-macos/m4/research-live/native/308/` 保留 `native308a.log`、`native308b.log` 和英文 `yo5rgrfr`、中文 `a6euex2c` 的截图、辅助功能树（AX）与结果。AX 定位和自动输入未验证系统输入法逐键选词。此项使用预置研究，未截取原生 IPC 帧，仍需同版跨端验收。

[统计脚本](../../qa/workbench/adaptive.py) `1035c027dd` 修复研究草稿过期后三处条件的定位，冻结范围不变。起点 `e44d232b89` 的 2829 行至 `5f79d93386` 的 3498 行，增加 669 行。`5a8b1ed54c` 按同一[冻结清单](../../qa/workbench/host_scope.json)重算，原职责 2340 → 2901 行，新增栏 489 → 845 行，合计 2829 → 3746 行，净增 917 行，原职责未减半。后续[职责统计与复测](INTELLIGENT_UI_MACOS.md#滚动与职责复核)另列范围扩展和总变动。正式比较仍需同一观察器重采。表格反馈脚本与重开故障见[矩阵补记](INTELLIGENT_UI_ANSWERS.md#表格反馈矩阵补记)。

- `m3/code183` 服务 `87713ebe4a13` 首次 IPC 收到回执，20 秒后历史仍只有用户消息，原因未明。随后带观测和原脚本各重放一轮，每轮 IPC 与 Web 各拒绝 20 个请求，各向模型交付一段第 42 行，幂等重试未重复执行。两种取消路径各两轮后原会话与对照会话均恢复可读。
- 同服务配 `f944d93e6f` Web，1320 英文选修改后，390 中文选修改前。磁盘现值 300，界面显示历史 41 和 42，仅带回草稿，未发送。另测 Work、Design、Code、Research、Trade、Chat、Auto 两种宽度共 14 次切换，表格选区和正文保留，旧服务拒绝主动发送。仍缺诊断正向定位、完整新服务同版实测和跨模式任务接力。
- 从仓库根目录复核下列用例（NSH 0.12.0）。实机按 [macOS 流程](../../qa/workbench/MACOS.md)另测桌面 IPC 和 Web，保留首次失败。按[路线图](../superpowers/plans/2026-12-29-intelligent-ui-roadmap.md)同条件冷启动至少 10 次，暖展开、连续更新各至少 100 次，每种可运行拖拽组合 100 次，正确拖拽上屏 p95 须小于 100 ms。尚无整体性能或规模达标结论。

```sh
python3 -B -m unittest discover -s qa/workbench -p test_sheet_feedback.py
nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx
nsh test interfaces/panel/modules/chat/CatalogView.test.tsx
nsh test interfaces/panel/modules/chat/CanvasEditor.test.tsx
nsh test interfaces/panel/modules/chat/ResearchPane.test.tsx
nsh test interfaces/panel/modules/chat/workspaceSelection.test.ts
python3 -B -m unittest discover -s qa/workbench -p test_adaptive.py
```
