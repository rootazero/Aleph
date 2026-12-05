# Work Mode and session mode commands / 工作模式与会话模式命令

## Intent / 目标

Work Mode gives a user a project-centered flow from choosing a mode in Chat to opening a session deliverable. Panel and TUI expose the same session modes and apply a choice before the first work message. Existing sessions keep their stored mode across navigation and reconnects. Design joins this flow through the Core catalog when its integration lands.

Work Mode 让用户在聊天中选好模式，在项目工作区完成任务，并从会话回看交付物。Panel 和 TUI 使用同一份模式目录，首次发送前即可选模。已有会话在切换或重连后按 Core 的存储值恢复。Design 由并行任务完成模式注册后接入同一流程。

## Approach / 方案

| Approach / 方案 | Trade-off / 取舍 |
| --- | --- |
| **Project workflow / 接通项目工作流（已选）** | Reuse the project binding, execution policy, artifact publication and artifact pane. Fix the missing connections as part of the mode work. 复用项目目录绑定、执行策略、产物发布和产物面板，把工作流缺失的接线与模式入口一并修好。 |
| Entry points only / 仅统一入口 | Smaller cross-layer change. The folder and deliverable journey would remain a separate project. 改动集中在入口，项目文件到交付物的流程需另行处理。 |
| Personal workspace registry / 新增个人工作区 | Supports independent local folders, with a new ownership and sharing model. 可独立管理本地目录，需要另行设计归属、权限和共享。 |

OpenWork's folder-centric sessions and server validation inform the existing Project and authorization mapping. Cowart's revision checks and atomic saves inform the checks for repeated publication and project isolation. Aleph's existing stores govern lifecycle and storage behavior.

参考 OpenWork 的目录与会话关系、服务端授权检查，以及 Cowart 对重复写入和项目隔离的处理。Aleph 的生命周期和存储行为由现有项目、会话与产物模块负责。

## Mode state and commands / 模式状态与命令

- The Core `SessionMode` catalog defines the IDs, order, display metadata and selectable modes. Panel and TUI consume that catalog. The executable commands and their completion entries derive from the same definitions. 客户端从 Core 的 `SessionMode` 目录读取 ID、顺序、展示信息与可选项。命令执行和补全条目共用定义。
- `/mode` displays the current selection and valid choices. `/mode <id>` and exact standalone `/chat`, `/work`, and `/code` select a mode. `/mode default` clears the override. Future selectable modes can acquire the same short form subject to command-name collision checks. A recognized command with invalid syntax produces feedback. Unrelated slash commands keep normal routing. `/mode` 显示当前选择和可用模式。`/mode <id>` 与独立输入的 `/chat`、`/work`、`/code` 切换模式。`/mode default` 清除覆盖。新增模式通过命令名冲突检查后可获得相同的短命令。已识别命令的用法错误直接提示，其他斜杠命令沿现有路径处理。
- Panel and TUI handle these user commands at the composer boundary before sending a message. `/mode` is reserved already in TUI. Reserve the confirmed built-in short names for exact standalone commands and check the shared discovery list for collisions. Other slash commands stay with the Gateway's existing tool dispatch. A slash command and a click enter the same selection handler. Panel 和 TUI 在发送消息前处理用户的模式命令。沿用 TUI 已预留的 `/mode`，为已确认的内置模式预留独立输入的短命令，并检查共享补全目录的冲突。其他命令按现有 Gateway 工具链分发。命令与点击走同一选择处理器。
- Mode selection makes zero provider calls. For a persisted session, the selector and commands use `sessions.patch.metadata.session_mode` and acknowledge only a successful write. A draft is scoped to the selected conversation or project target, including a room that has a key but no session row. The first run carries the draft choice under the existing `session_dials_for_send` rule. A queue receipt is insufficient confirmation. Keep the pending choice through rejected or failed first sends. Drop it from subsequent sends once a Core snapshot confirms the row; a mismatch is shown using the authoritative stored value and an actionable error. 模式切换产生零次 Provider 调用。已有会话的选择器和命令都走 `sessions.patch.metadata.session_mode`，写入成功后再确认。草稿绑定当前会话或项目目标，覆盖已有 key 但无记录的房间。首次运行按 `session_dials_for_send` 规则携带选值。入队回执不足以确认，首发被拒绝或失败时保留待提交选择。Core 快照确认会话已存在后，从后续发送移除草稿值。读回不一致时展示权威存储值和可操作的错误。
- For a persisted shared project conversation, an existing authorized writer changes the next turn's mode for the whole conversation. Keep the current write authorization. Core rejects explicit switches for team runs with a fixed Work mode, through whichever user surface initiated them. The fixed mode does not reuse the regular draft override. 团队运行由 Core 固定为 Work，各用户入口的显式切换都会被 Core 拒绝，并且团队运行不消费普通草稿的覆盖值。已有共享项目会话继续沿用当前写入授权，获授权者的切换作用于整个会话的下一轮。
- The chooser and `/mode` distinguish a stored override, the current global default and fixed Work in team runs. Refresh the selected session from Core on mode updates, attach and reconnect. Scope the refresh and its result to the active session so a late response cannot relabel a newly opened one. An invalid ID or rejected write cannot change the displayed acknowledged value. 选择器和 `/mode` 区分会话覆盖值、当前全局默认值和团队固定 Work。模式更新、进入会话和重连时从 Core 刷新，按当前会话约束请求和返回，防止延迟回包改错会话。非法 ID 或拒绝写入不能改变已确认的显示值。
- The Panel offers the same choice on wide and narrow layouts. Reuse `session_set_mode` for model-initiated switches and have its successful writes drive the same mode readback. Panel 宽屏与窄屏都提供相同选项。模型发起的切换沿用 `session_set_mode`，该工具写入成功后触发同一读回流程。

## Project workflow / 项目工作流

1. A Work session in a project uses the directory authorized and bound to that project through existing run-context resolution. On reopen, read the project association from Core after the session visibility check. The Panel labels the folder as the project's current bound directory and opens the existing project file surface for that directory. A separately authorized `project_root` for one run stays scoped to that run. A Work session outside a project uses the agent's usual workspace and session artifacts. 项目内的 Work 会话使用项目已授权并绑定的目录。重开会话时，Core 校验会话可见性后返回项目关联。Panel 将路径标明为项目当前绑定目录，并从该路径进入现有项目文件入口。单轮单独授权的 `project_root` 仅对该轮有效。项目外使用代理默认工作区和会话产物。
2. Work mode exposes the existing operations for the flow, including discoverable project files and `artifact_publish`. Visibility and directory authorization use the applicable Core policy and tool scope. A missing bound directory produces the existing actionable error. Work 通过现有能力提供项目文件和 `artifact_publish`。可见性和目录授权走适用的 Core 策略及工具作用域。绑定目录不可用时返回现有的可操作错误。
3. A published deliverable appears in the current session's artifact surface. Its open action uses the existing authorized artifact URL and the host's external browser action when that Gateway origin is reachable. Preserve the authorized save/download path where it is unavailable. Repeated events refresh the authoritative list by session. Explicit repeated publications keep the store's current behavior. 发布的交付物进入当前会话的产物面板。在 Gateway 地址可由浏览器访问时，通过现有授权 URL 和宿主浏览器动作打开。否则沿用授权保存或下载。重复事件按会话刷新权威列表。用户显式重复发布时沿用产物存储的现有语义。

## Implementation order / 实施顺序

1. Map and connect the mode catalog, selector, command dispatch and session write/readback. Put validation in the Core boundary and reuse typed IDs in shared logic. 接通模式目录、选择器、命令分发与会话写入和读回。在 Core 边界校验，复用类型化的模式 ID。
2. Exercise the existing project and artifact flow with real project and artifact storage. Repair failures at their owning seam. 用真实项目和产物存储走查完整链路，按所属模块修复断点。
3. Remove superseded mode lists, parsing branches, write paths or selectors once their callers converge. Review `FEATURE_LOCATOR.md`, `MODE_SYSTEM.md` and affected reference sections against the actual diff. 在调用方收敛后清理被替代的目录、解析分支、写入路径或选择器，按最终实现校对 `FEATURE_LOCATOR.md`、`MODE_SYSTEM.md` 和相关参考文档。

## Acceptance and measurements / 验收与测量

| Scenario / 场景 | Evidence / 证据 |
| --- | --- |
| New and existing sessions / 新旧会话 | Use the Panel selector and Panel/TUI commands against the running Gateway. Verify first-turn effective mode, next-turn switching, reset, reload/reconnect and durable writeback. Drive requests with a local controlled provider and assert selection causes zero provider invocations. 使用各生产入口验证首轮生效、下一轮切换、重置、重连与持久化。通过本地受控 Provider 断言切换本身产生零次模型调用。 |
| Invalid input, retry and scope / 输入、重试与作用域 | Cover unknown mode, trailing arguments, command collision, failed writes, draft switching, existing project/room rules and a project whose bound directory is missing. Use regression tests where the previous behavior fails. 覆盖无效模式、多余参数、命令冲突、写入失败、草稿切换、现有项目或房间限制，以及绑定目录缺失。对旧行为可复现的断点增加回归验证。 |
| Work deliverable / Work 交付物 | Use a temporary project folder with a real input file. Verify working-directory selection, artifact publication, opening and reopening the deliverable, and session/project isolation. 建立临时项目和真实输入文件，验证目录解析、交付物发布、打开、重进会话回看及会话与项目隔离。 |
| Performance and maintenance / 性能与可维护性 | Benchmark equivalent production operations on the baseline and candidate with the same fixture and machine. Report latency statistics, sample counts and variation, provider calls, changed source lines and net lines in the touched paths. Report a formerly missing path as functional coverage instead of assigning it a numeric speedup. 在同机用同一数据分别测基线和候选版的等价操作，记录延迟、样本数、波动、模型调用次数、改动行数和涉及路径的净行数。基线缺失的入口按功能覆盖报告。 |

## References / 依据

- Aleph `605a0d10d` · [Mode system](../../reference/MODE_SYSTEM.md) · [Feature locator](../../reference/FEATURE_LOCATOR.md#516-会话模式-session-mode-chat--work--code) · [Architecture redlines](../../reference/REDLINES.md)
- OpenWork `8f914eee64` · `apps/desktop/electron/workspace-store.mjs` · `apps/server/src/server.ts`
- Cowart `38bdafe` · `mcp/lib/canvas-storage.mjs`
