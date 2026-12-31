# 专业工作空间的操作和验证

截至 `d7fd2870cf`，M0 至 M4 均未验收，上游没有合格交接，M5 未启动。以下为分项结果。切换[模式](../../src/config/types/policies/session_mode.rs)保存后续轮次偏好。实际入口取决于当前会话、项目、连接授权和已有来源。

## 切换与恢复

- **返回表格**　在[工作台](../../interfaces/panel/modules/chat/Workbench.tsx)从最近列表切回原表。同一实例和修订保留范围及已确认的说明。换代、外部更新、端点消失或权限改变后重新选择。跨版 Web 1320 英文从仅剩 B2 焦点改为恢复 A1:B2 四格和说明，390 中文另验单格斜体和说明。
- **查看模拟风险**　在组合中选标的和闭区间，输入正数量。[Core](../../src/workbench/composition.rs)仅取模拟账本游标已覆盖的行情，按区间首个收盘价减最低价再乘数量计算模拟损失，不含费用。来源待确认时撤下旧值，核对来源后重试。服务 `6930dc3899` 双通道交叉读取有 8 次有效查询和 28 次拒绝。配 `8d3d3d1a7b` Web，数量 3 → 2 → 3，损失 6 → 4 → 6，账本未改，未下单。
- **核对周报**　在原表选同一数值列，趋势按源行序取值。普通预览最多 50 行、8 列。跨列不查询，旧服务拒绝时不能用预览补算。跨版实测 I51 为 999。另一次原表 I51 改为 1001，周报内副本仍为 999。打开引用的段落原稿保存到 v3 后，返回组合仍引用 v2，显式采用新版才更新组合。遇到外部修改先核对差异再确认。
- **回看研究依据**　从结论点开证据，按所引记录定位。两次读取同版 `scores.txt`，1320 英文和 390 中文只显示目标段 `April value 8`，未混入 `March value 10`。另两次实验抽样均被沙箱拒绝，有效样本为零。
- **核对代码**　从原回答打开[代码评审](../../interfaces/panel/modules/chat/codeReview.ts)，展开“显示完整差异”，选择修改前或修改后的行，带回草稿再决定是否发送。差异、诊断和验证按原会话、轮次、请求行、工具调用及交付记录归属。缺失或归属不明时不从当前磁盘补齐。撤权后等历史重新获准，证据变化须重新确认。真实编译诊断指向第 42 行，失败测试退出 101，正常测试与筛选命中 0 项都退出 0。工具成功或退出码 0 均不足以证明测试通过。
- **反馈设计稿**　见[三稿切换](CANVAS.md#设计稿选区与评审边界)。当前走旧画布文本。

## 目录与发送边界

[目录](../../shared/protocol/src/workbench/catalog.rs)限定 256 个组件、8 层布局。[组合视图](../../interfaces/panel/modules/chat/CatalogView.tsx)按引用呈现行情 `price_chart`、风险 `risk_table`、表格 `grid`、趋势 `trend`、段落 `paragraph`、诊断 `diagnostic`、差异 `diff`、验证 `verification` 和设计 `design`。角色声明本身不授予读取、编辑或发送权限。

[握手](../../shared/protocol/src/system_hello.rs)取双方支持的特性交集。[Core](../../src/gateway/panel_project_context.rs)要求 v2 目录同时具备 `workspace_v1`、`workspace_catalog_v1`、`workspace_catalog_v2`。[查询](../../src/gateway/handlers/workbench.rs)另按来源要求 `workspace_sheet_v1` 或 `workspace_trade_v1`。`cells` 完整响应含请求编号须在 1 MiB 内。

[选区反馈](../../interfaces/panel/modules/chat/workspaceSelection.ts)在 v2 目录上还需 `live_events` 和 `chat_transcript`。`chat.send.message` 使用 `workspace_feedback`，`text` 与 `selection` 分字段传输，正文非空且不能是斜杠命令。同批同主体、同会话实例，只选一种版本。

- v1 表格另需 `workspace_sheet_v1`，按稳定行列标识定位，见[发送与恢复](INTELLIGENT_UI_ANSWERS.md#发送失败与未知回执)。
- v2 差异另需 `workspace_selection_v2`。面板还要求组合可编辑、具备 `workbench.apply` 与 `workbench.review`，且无待保存修改或冲突。[定位](../../shared/protocol/src/workbench/selection.rs)含资源键、修订、实例、组件、引用、会话与调用归属、路径、前后侧、文件版本及起止行。模型收到的选区数据限侧、路径、版本、行号区间和对应行值。发送不会执行检查命令。

[存储层](../../src/workbench/store/selection.rs)限制每批 8 项、合计 256 格或 256 行，转义后选区数据最多 32 KiB。一项过期或超限即整批拒绝。发送前复核主体、项目、会话实例、租约与修订。[历史读取](../../src/gateway/handlers/workbench/selection.rs)按当前授权和版本筛选定位，不重放当时给模型的值。明确拒发后先核对原实例再移除或重选，结果不明先查回执。

M4 已有[协议](../../shared/protocol/src/workbench/design_review.rs)、[评审存储](../../src/workbench/store/design_review.rs)、[Core 处理](../../src/gateway/handlers/workbench/design_review.rs)、[桌面 IPC](../../desktop/nsh-shell/src/panel_host.rs)与[受管 Web](../../interfaces/panel/web/host.js)协商、发送前复核和 [Rust 只读预览桥](../../interfaces/panel/src/design_review.rs)。`workspace_design_review_v1` 依赖 v2 目录、`live_events` 和 `workspace_design_v1`。[设备认证连接](../../shared/client/src/connection.rs)不请求评审授权。尚无正式评审入口，同版双端和正式界面均待验。

## 验证与缺口

- `m3/code183` 服务 `87713ebe4a13` 首次 IPC 收到回执，20 秒后历史仍只有用户消息，原因未明。随后带观测和原脚本各重放一轮，每轮 IPC 与 Web 各拒绝 20 个请求，各向模型交付一段第 42 行，幂等重试未重复执行。两种取消路径各两轮后原会话与对照会话均恢复可读。
- 同服务配 `f944d93e6f` Web，1320 英文选修改后，390 中文选修改前。磁盘现值 300，界面显示历史 41 和 42，仅带回草稿，未发送。另测 Work、Design、Code、Research、Trade、Chat、Auto 两种宽度共 14 次切换，表格选区和正文保留，旧服务拒绝主动发送。仍缺诊断正向定位、完整新服务同版实测和跨模式任务接力。
- 从仓库根目录复核下列用例（NSH 0.12.0）。实机按 [macOS 流程](../../qa/workbench/MACOS.md)另测桌面 IPC 和 Web，保留首次失败。按[路线图](../superpowers/plans/2026-12-29-intelligent-ui-roadmap.md)同条件冷启动至少 10 次，暖展开、连续更新各至少 100 次，每种可运行拖拽组合 100 次，正确拖拽上屏 p95 须小于 100 ms。尚无整体性能或规模达标结论。

```sh
python3 -B -m unittest discover -s qa/workbench -p test_sheet_feedback.py
nsh test interfaces/panel/modules/chat/WorkbenchEditing.test.tsx
nsh test interfaces/panel/modules/chat/CatalogView.test.tsx
```
