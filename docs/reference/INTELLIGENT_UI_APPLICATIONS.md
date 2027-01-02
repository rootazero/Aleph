# 模拟应用的发布与只读查看

截至 `45182de6b1`，M0 至 M5 均未整体验收。当前实现可发布版本和查看获准摘要。**本机和远程都不能在产品中运行应用。** 没有应用删除、草稿、配置另存或确认执行入口。以下操作按当前源码和分项测试说明，正式双端验收仍按[路线图](../superpowers/plans/2026-12-29-intelligent-ui-roadmap.md)与[隔离应用计划](../superpowers/plans/2026-12-26-adaptive-workspace-03-apps.md)执行。

## 查看已发布的版本

以下以标识为 `loan` 的应用和第 1 版为例。

1. 在原会话点“打开” → “表单”，在“表单与仪表盘”目录点“模拟应用”。[目录](../../interfaces/panel/modules/chat/CatalogView.tsx)在你选择后才读取摘要。点“查看 loan”选中应用，用“更多应用”翻页。“暂无可用应用”表示本次没有可显示的应用。
2. [只读摘要](../../interfaces/panel/modules/chat/ApplicationView.tsx)显示版本和说明。本机提示“只读 · 运行环境不可用”，远程提示“远程连接只读”。在“版本历史”点“查看版本 1”，用“更早版本”翻页。选旧版不会改写最新版。正文点“返回应用列表”继续选应用，点“返回目录”切回表单。窄屏标题栏的“返回”回到对话。
3. 再点“打开”，[菜单前部](../../interfaces/panel/modules/chat/Workbench.tsx)的最近项按“loan · 版本 1”列出。选择后复核原会话实例和该版权限。固定只影响布局。若提示“此版本已失效或不可访问”，失效的版本从最近项移除，其他有效版本仍可选。要看当前版，请回目录重新选择。读取出错时可重试，切到别处后迟到的响应不会把你带回去。
4. 发布成功后点“查看模拟应用 · 原版本 1”。回看旧消息时点“查看成果”，Panel 按轮次和调用标识重新读取完整成功回执。回执必须能绑定原实例和确切版本。同名会话重建、输出缺失或截断、冲突、撤权时可能没有入口或无法打开，不会自动改看最新版。

[历史回执](../../interfaces/panel/modules/chat/workspaceReferences.ts)的冲突保护适用于工作台历史成果。已到达的冲突地址拒绝到当前历史窗口重置，即使实时缓存已淘汰该项也不解除。对先发现冲突、历史消息还没到的地址，[聊天窗口](../../interfaces/panel/modules/Chat.tsx)最多暂存 200 对轮次和调用标识。再溢出时，将最早待处理地址所属的整轮列入拒绝集合，连同轮其他调用也可能不可用。已拒绝 200 轮后若再次需要腾出地址，则拒绝当前窗口全部历史成果恢复，直到窗口请求重置并清空记录。这不会删除版本，也不封锁独立的目录查询。

## 发布与查询

- 请助手在获准的实时主轮次发布。模型通过 [workspace_document](../../src/builtin_tools/workbench.rs) 使用 `publish_application`，提交 `key`（`session`、`kind: "application"`、`id`）、`request_id`、十进制字符串 `base_revision` 和 [bundle](../../shared/protocol/src/workbench/application.rs)。入口为 `index.html`，只收声明的 HTML、CSS、JavaScript 文本，最多 64 个文件，解码后合计至多 2 MiB。摘要至多 2048 字节，输入至多 32 项，来源至多 8 个，限显式选列的 `simulation` 只读快照。
- [Core](../../src/gateway/handlers/workbench.rs) 从原轮次取得项目、会话实例和有效连接的目录授权，核对会话控制权和来源，在提交事务内复核。切换模式无法授予权限。[存储](../../src/workbench/store/application.rs)按项目、会话、实例、应用分开追加不可变版本。新建以 `"0"` 为基版，更新必须匹配实际头版本，过期则冲突。相同请求重放仍要授权，只返回原 `key`、`revision`、`request_id` 和 `session_instance`。
- 新写入才发 `workbench.changed`，仅带 `kind: "application"`、`session_key`、`session_instance`。入队和写出复核资格，收到提示后重新查询。通知不带应用标识、版本、摘要或包，也不能为新实例授权。
- 调用 `workbench.list` 时传入 `{"session":"s-1","presentation":"editor"}`，其中 `s-1` 替换为当前会话标识。普通列表只返回键数组。请从编辑器目录响应中读取 `session_instance`，将其作为 [workbench.application](../../src/gateway/handlers/workbench/application.rs) 的 `instance` 传入，并沿用同一 `session`。
- `workbench.application` 每次按 `session` 和 `instance` 重新核权，只有两个读取动作。`summary` 不带键时按标识升序列实际头，续页传 `after`。带 `key` 和 `revision` 时精确读一版。`versions` 带 `key` 按修订倒序读取，续页传 `before`。每页最多 16 条可见摘要。若实际头的来源失效，目录不把仍可访问的旧版提升为头。

## 连接与内容边界

Desktop IPC、设备远程与 Gateway Web 使用[握手](../../shared/protocol/src/system_hello.rs)。服务须挂载列表和应用方法，本机所有者或已认证设备需与服务端协商 `workspace_v1`、`workspace_catalog_v1`、`workspace_catalog_v2`、`live_events` 和 `workspace_apps_v1`。仍需当前连接、会话实例及来源有效。旧端缺扩展、断连或授权失效时不提供应用入口，原有表单和文档按各自权限工作。

普通工具的列表和读写、普通工作台列表及广播不提供应用包，专用查询也只给摘要。[工具追踪](../../src/gateway/trace_protocol.rs)对 `workspace_document` 的发布参数只显示动作，带包却无法确认动作时隐藏参数。范围包括实时开始、完成和旧记录读取投影，不清除原始执行参数或历史数据库。旧服务 `e179e846e83f` 曾在发布被拒后仍向四条连接的追踪发送包，后续 `4c554efe5322` 的四连接发布冒烟已复查追踪过滤。当前回执检查另见下文。

## 样本与执行资格

[提供程序](../../crates/aleph-browser-provider/src/application.rs)的正式启动返回 `Unsupported`。[运行契约](../../crates/aleph-browser-provider-ipc/src/application.rs)要求同时保证隔离、禁网、限额和可终止。初始预算为单实例 256 MiB、启动 5 秒、无响应 2 秒。摘要协商、受控 RPC、浏览器画面和编译成功都无法证明这些保证。

- `342092575d` 在 macOS Chrome 159 与 Windows-test Chromium 145 独立无头加载[均线样本](../../qa/workbench/fixtures/strategy/index.html)。两端分别核对中英文两种尺寸共 12 个键盘、切图及拖动状态，另测 12 次非法输入和 6 次边界值。Mac 进程树 `phys_footprint` 为 272.74、282.74 MiB，Windows 独占驻留量（USS）为 123.99、146.03 MiB。
- 早期[受管 Chromium 探针](../../crates/aleph-browser-provider/src/application/tests/managed_strategy.rs) `754270e001` 使用 500 毫秒卡顿和 100 毫秒响应门槛。`19c3033439` 监督的 `mac271f/g` 物理占用下界为 356.72、352.53 MiB。Windows-test 两次读取 USS 遭拒，`82bff67504` 监督的 `win271f/g` 改测私有提交量，下界为 175.76、185.79 MiB。Mac 首次有进程全程缺样，Windows 两次均在退出时枚举缺样。隐藏时计数恢复不能证明可见帧恢复。

### 两秒卡顿与进程回收

`2ba9703b02` 用固定三秒卡顿检查两秒无响应门槛。[外部监督](../../qa/workbench/app_runtime.py)记录的五次运行都回收了直接子进程。从收到页面信号到开始停止，macOS 两次为 2003.090、2004.989 毫秒，Windows-test 三次为 2017.912、2007.386、2004.630 毫秒。无 Job 的 `win302b` 等待两秒后仍有两个浏览器后代，监督器清理后归零，该次仍失败。

五次采样均有缺口。macOS 的 `phys_footprint` 峰值下界为 354.25、352.76 MiB，均超过 256 MiB。Windows 私有提交量下界为 187.54、187.40、191.26 MiB，含未驻留内存，不能替代 USS、与 Mac 横比或证明限额生效。

`f78f3901a1` 的 [Windows Job 监督器](../../qa/workbench/app_windows_job.py)在组外运行，将等待进程、同版 Rust 探针和浏览器树纳入 256 MiB 提交量限制。`tree303f/j` 正常退出后两秒内自然清空，系统记录的组峰值为 210.21、202.42 MiB。`tree303g/h/i` 首帧强停时分别有 12、11、11 个活动进程，5.56、4.19、4.76 毫秒后均归零。

进程清空后，`tree303d` 和 `tree303diagc` 仍因 `LOCK` 共享冲突清理失败。组外所有者现仅对 Windows 错误 32 每隔 50 毫秒重试，预算一秒，每次重核目录身份及链接、重解析点。上述五次新测均清理成功，`tree303i` 重试一次，清理耗时 98.99 毫秒。

[受管应用探针复测](../../qa/workbench/MACOS.md#受管应用探针复测)只验证固定样本。Windows Job 的组限额和回收结果不能证明正式运行具备完整隔离、系统禁网或任意负载下的终止保证。

### 摘要与协议复核

- **新旧协商。** 服务 `e179e846e83f`、`4c554efe5322` 分别配客户端 `e179e846e83f`、`ea4466e1bb`，各测 Desktop IPC 和 Gateway Web。八组中只有 `4c554efe5322` 配 `ea4466e1bb` 的两组取得应用能力，其余六组保留原目录。另测新 Web 配旧服务、旧 Web 配新服务，均未发应用请求。
- **发布。** `4c554efe5322` 的旧冒烟成功发布两版，两个已协商连接各收两次通知，两个未协商连接各零次。无权和错误实例请求被拒。该服务早于任务 290，成功回执缺 `session_instance`，无法据此恢复原实例。任务 306 的[双通道复测](../../qa/workbench/MACOS.md#模拟应用发布与只读降级复测)在该服务上按预期未通过。`d55d86e5f14d` 服务编译完成，Desktop IPC 与 Gateway Web 四连接六步通过，见 `target/qa/m5/green306/result.json`（脚本 `a5267f3525`），同一结果归档在 `.superpowers/verification/intelligent-ui-macos/m5/receipt-315/result.json`。同目录 `real305.log` 记录服务摘要和脚本退出码。
- **新版 Web 回执。** 同版 Web 英文宽 1320（`ld4r95p4/report.json`）、中文宽 390（`__h9k8vw/report.json`）各真实发布两版，报告均在上述归档目录。分别从英文回答、中文工具卡打开第一版，重开后再从历史打开第一版。两份报告的读取次数均为累计值，从 `live.reads=1` 到 `history.reads=2`，即实时和重开各精确读取一次，第二版未覆盖第一版。旧服务缺实例时无实时精确入口、无摘要请求，`oqsatr2y/report.json` 两次累计值均为 0。截图见 `proof315.jpg`。原生界面尚待验收。
- **Web 只读回看。** `364a51c213` 配 `4c554efe5322`，390 和 1320 宽各测中文、英文，四组均读到 18 个应用、目标应用 19 版历史。未发送聊天消息。`d55d86e5f1` Web 配同一服务复测四组，均能返回应用列表，从最近项重开第 1 版各增加一次精确读取。两个 390 窗口点标题栏均回到对话，未增加应用读取。核对了无障碍名称，未启用系统读屏，未测原生窗口。
- **Windows-test。** `2ba9703b02` 的 615 项 Core 筛选测试通过，覆盖发布前最后一次授权检查。`ac8ba5e034` 的协议 53 项、Core 筛选 621 项通过（`target/qa/m2/win313core.log`）。各批次独立统计。

目录先选真实头版本，再用同事务写入的来源提示排除失效项。旧行、损坏提示和精确版本仍完整读取，展示前仍由 Core 校验版本、真实来源和授权。256 个隐藏候选后仅尾项可见时，头页和历史完整解析分别从 258 和 257 次降至 1 次。仍需线性扫描。64 个可见大项的头页耗时两轮方向相反，写入分别慢 16.9% 和 14.0%。绕过存储接口破坏数据并回填旧提示时，目录可能延迟发现。详见本地 `.superpowers/verification/intelligent-ui-macos/m5/决策记录.md` §313 和 `scan-313/`。

`419f94eaf2` → `fd12e35dda` 用替身连接测 360 组摘要读取，偏差由 58 降至 0。`d4917d9d05` 在 Windows-test 通过 53 项协议和 648 项 Core 筛选测试，包含修正的模拟来源断言。以上均未完成正式产品双端实机执行验证。

[测试环境说明](../../qa/workbench/MACOS.md)列出依赖。在仓库根目录运行 `nsh test interfaces/panel/modules/chat/ApplicationView.test.tsx` 检查摘要交互。`981b547e21` 的 Web 源码和生成物各 4096 组、设备远程 2052 组协商检查中，各有 34 组获准查看应用。重放协商组合没有启动应用，旧端缺扩展也无需更改协议版本号。
