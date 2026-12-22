# Aleph NSH 桌面 A 版「轻盈」 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将已选 A 版还原为三端真实 NSH 窗口，让对话占满主区，保留全部操作并能在输入框切换 Agent。

**Architecture:** 外壳管理窗口安全区和导航，聊天页负责内容、悬浮控件与阅读位置。共享 Panel 组件处理渐隐、弹层、动效及输入测量。Core 根据[接续计划](2026-12-20-desktop-chat-core.md)决定身份和授权。P1 至 P4 可提前在隔离分支验证，P5 接入 C1 协议，P6 用 C6 胜者联测。

**Tech Stack:** NSH 0.10.0、Panel TSX、Rust Core、现有 `nsh/test`、Python 3 和平台原生测试工具。

**Spec:** [已确认设计](../specs/2026-12-20-desktop-chat-light-design.md) · [浅色](../specs/assets/2026-12-20-desktop-chat-a-light.png) · [深色](../specs/assets/2026-12-20-desktop-chat-a-dark.png)。

## Global Constraints

- macOS、Windows、Linux 使用原生 NSH。浏览器图只作视觉基准，禁止嵌入 HTML 原型、模拟账号或用截图替代交互。桌面 Web 的左栏和顶栏与 Windows/Linux 对齐，不占用原生窗口按钮空间。保留 Web 其他能力及移动端、项目房间和其他模块已有行为。
- 优先零新增第三方依赖。沿用 `interfaces/panel/ui/motion.ts` 的 `glide`、`snap`、`settle` 和减少动态效果。缺失效果在共享组件实现一次。保留主题、密度、透明度、字体缩放、读屏标签、中英文和键盘焦点。
- 默认逻辑视口 1200 × 815，截图 2400 × 1630。左栏 252，主区 948，输入框宽 758.39、高 56、底距 24，贴底末条操作到工具排 48.17。默认关键几何误差不超过 2 个逻辑像素。原生安全区、字体栅格与系统按钮单独检查。
- 以设计文档「视觉取舍与可用性」为准。P2 复核日期与选中行在实际背景上的对比度。P3 与 P4 共用连续的居中列宽，上限 850，窄窗以可编辑和按键可达为先。以可见宽度 w 为输入，默认参考 `min(850, max(0.8w, min(w − 40, 0.6w + 160)))`，另按字号与控件实测空间调整。回归覆盖 w 从 320 到 1295 逐步增大时列宽不缩小、不突跳，正文与输入框对齐。P4 弱化重复工具边框，减少透明度和动态效果时仍可辨识。P5 显示当前非默认 Agent，避免重复横幅。P6 在 980、1080 双栏时验证发送键中心实际点击，在 1600 验证列宽一致，并核对最大字号、焦点与明暗对比。单面板模式检查返回后草稿和阅读位置。
- 路径相对仓库。每项只暂存该项实际改动路径，用 `git diff --cached --check` 验证后按路径提交。下文 `nsh test` 的过滤器必须实际命中新增用例。

## Review Focus

1. 折叠中途反向并切入全屏，按钮仍可点击且不遮系统按钮，见 P1。
2. 删除确认时列表重排或双击，不能误删相邻项，见 P2。
3. 在阅读旧消息时工具块增高且输入框换行，不能跳到底部，见 P3、P4。
4. 输入法候选确认、邮箱、粘贴或旧查询迟到时不能误切 Agent，见 P5。
5. 刚关掉工作区或换了账号时收到迟到的展示、导出或身份回执，不能重新打开或显示上个账号的数据，见 P2、P3、P4。

---

## 文件与测试入口

`interfaces/panel/App.test.tsx` 沿用 `openPanel`、`gateway`、`app.layout`、`app.press` 驱动真实组件。新增纯函数测试用 `nsh/test`。结构测试与同尺寸实机截图分别执行。不能用组件测试通过来代替原生验收。下述片段给出各测试必须断言的值，夹具使用现有连接与视图工厂。

### P1  去掉主区内框，统一三端折叠与安全区

**Files:** 修改 `interfaces/panel/shell/{Shell.tsx,ChatSidebar.tsx,WorkspacePane.tsx}`、`interfaces/panel/ui/{Surface.tsx,TitleBand.tsx,titleBandModel.ts}`、`shared/ui_logic/src/prefs/appearance.rs` 和 `interfaces/panel/App.test.tsx`。新建 `interfaces/panel/ui/titleBandDesktop.test.ts`。

**Interfaces:** 消费现有 `WindowChrome { top, left, right }` 和 `bandLayout`。在 `titleBandModel.ts` 导出 `desktopRail(width: number, preferred?: number): number` 与 `foldPosition(os: string, chrome: WindowChrome, rail: number, button: number, shown: boolean): number`。`PaneFrame` 新增可选 `flush?: boolean`，默认关闭。

- [ ] **1. 写 `desktop rail geometry`、`desktop reversal keeps one toggle`。** 覆盖 macOS 红绿灯隐藏、左侧安全区变化、Windows 及 Linux 右侧按钮、反向折叠、减少动态效果和键盘焦点。仅替换旧测试中与设计冲突的主区外边距、位置及入口断言。

```ts
expect(desktopRail(1200)).toBe(252)
expect(desktopRail(900)).toBe(246)
expect(desktopRail(1600)).toBe(305)
expect(app.count('label:Hide sidebar')).toBe(1)
expect(app.layout('id:panel-main-pane')!.x).toBe(252)
expect(app.layout('id:panel-main-pane')!.width).toBe(948)
```

- [ ] **2. 运行** `nsh test interfaces/panel/App.test.tsx --filter 'desktop reversal' -j 1`，确认当前 230 宽侧栏或 `mainInset()` 导致几何失败。
- [ ] **3. 实现** 两个函数和 `flush`。默认 `round(width * 0.21)` 限制为 246 到 305，已有有效用户宽度优先。窄窗沿用覆盖模式。仅桌面原生主列去掉 `mainInset()` 和 `PANEL_PANE_SURFACE` 的内框、阴影与圆角，分隔线物理像素对齐。默认浅色侧栏参考 `#ecf3fa → #f2f4fc → #f4f1f8`，主区 `#ffffff`，强调色 `#5066bf`。深色参考 `#1d2230 → #212027`、`#191b20`、`#9cb0ff`。接入现有令牌，不覆盖用户自选主题。
- [ ] **4. 连接同一折叠按钮。** macOS 首行靠右，收起停在实时 `chrome.left` 加 `BAND_EDGE_GAP`。Windows、Linux 品牌和主题置顶，按钮在主题右侧贴分隔线。右上避开原生控件。复用 `springTo` 的 `glide`，按钮与边缘共享位置，反向沿当前值继续，减少动态效果直接到位。去掉主题旁旧设置入口，与 P2 底部齿轮同一交付批次发布。
- [ ] **5. 验证** `nsh test interfaces/panel/ui/titleBandDesktop.test.ts`、`nsh test interfaces/panel/App.test.tsx --filter 'sidebar' -j 1` 及步骤 2。检查其他模块、Web、触屏、全屏、拖动、双击和点击穿透。
- [ ] **6. 提交** `feat(panel): 让桌面主区贴窗并对齐原生折叠按钮`。

### P1b  对齐桌面 Web 与右栏按钮的运动方向

**Files:** 修改 `interfaces/panel/shell/{Shell.tsx,ChatSidebar.tsx,WorkspacePane.tsx}`、`interfaces/panel/ui/{TitleBand.tsx,titleBandModel.ts}`、`interfaces/panel/App.test.tsx` 和相关几何测试。按需要调整现有 `claimBandWorkspace` 的声明和调用方。复用共享组件，不在各个模块复制按钮。

**Interfaces:** 以当前拥有顶栏的工作区实际边缘为依据。沿用 `WindowChrome`、`BAND_EDGE_GAP` 和共享弹簧。左、右安全区独立。桌面 Web 不接收原生按钮占位。建议右侧留量为当前右栏实际占宽和原生右安全区的较大值再加边距。窄屏覆盖模式保留可达的收起操作和现有触屏导航。

- [ ] **1. 先写回归。** 在普通速度下分别覆盖手动展开、中途反转、完全展开、拖动调整和收起，验证通知始终在折叠键左侧，两个按钮等量左移，收起等量右移到初始位置。切换工作区后不残留上一页的位移。
- [ ] **2. 确认失败。** 用 `nsh test interfaces/panel/App.test.tsx --filter 'workspace title controls' -j 1` 检查现有顺序或固定位置断言失败，另测桌面 Web 左栏首行和单一设置入口。
- [ ] **3. 适配左栏。** macOS 折叠键从左栏右端平滑靠向红绿灯。Windows/Linux/Web 左栏整体置顶，折叠键在主题右侧贴分隔线。移除主题旁三横，保留底部齿轮。Web 不套用原生拖动、字体或系统按钮逻辑。
- [ ] **4. 连接右栏。** 让通知与右栏折叠键按此顺序共同跟随对话区右边缘。展开左移，折叠右移。收起时停在真实系统按钮左侧，无右侧原生按钮时靠窗右缘。保留可访问名称、未读数、焦点、点击穿透和减少动态效果。AI 展开的工作区走同一定位逻辑。
- [ ] **5. 验证并提交。** 复跑步骤 2、相关标题栏与侧栏测试、`nsh check interfaces/panel` 和 `node --test interfaces/panel/web/host.test.mjs`，确认每个过滤器实际命中。P6 实机加桌面 Web 实际渲染检查，逐帧记录展开左移、收起右移。提交 `feat(panel): 对齐桌面 Web 顶栏并让通知和折叠键跟随右栏`。

### P1e  右栏顶格并让出原生窗口按钮

- [ ] 在共享 `WorkspacePane` 的实际调用路径复现右栏起始位置偏低。桌面分隔线、背景和内容首行到顶，保留主区当前内容位置。P3 将主区视口铺满时只消除一次顶部留位。
- [ ] 首行根据宿主实时报告的窗口控件占用范围避让，正文全宽。覆盖左右两侧原生按钮、无原生按钮、全屏、缩放、窄窗、拖动、反向、单聊和群聊。检查关闭与重置命中及键盘操作，保留移动端导航。
- [ ] 正式 macOS 窗口回看顶部像素和按钮位置。P6 在 Windows、Linux 对照真实窗口控件占用范围检查命中，单列模拟与实机结果。

### P1f  统一桌面独立内容页与右栏标题

- [ ] P1e 右栏首行使用共享 `PanelPaneTitle`，只放左对齐的标题。操作放在下方，保留关闭、重置、返回和键盘操作。
- [ ] 桌面设置概览、各类设置子页和已有页级标题的普通模块复用该组件。移除重复标题，保留页面动作、原生窗口拖动、通知、滚动恢复与触屏布局。聊天主区不显示标题。
- [ ] 检查标题在左右安全区、折叠键、通知和窗口控制之间的实际可用空间。覆盖收起、反向、全屏、窄窗、缩放、中英文与长标题，核对可访问性树、真实窗口和点击命中。

### P2  重排导航、账号和单行会话历史

**Files:** 修改 `interfaces/panel/shell/{ChatSidebar.tsx,MoreDrawer.tsx,Shell.tsx,WorkbenchIcon.tsx}`、`interfaces/panel/modules/{Sessions.tsx,Chat.tsx}`、`interfaces/panel/App.test.tsx`。新建 `interfaces/panel/shell/SidebarIdentity.tsx`、`interfaces/panel/ui/EdgeFade.tsx`，在 `interfaces/panel/ui/index.ts` 导出。

**Interfaces:** `SidebarIdentity(props: { sdk: PanelSdk; chinese: () => boolean }): JSX.Element` 读取 `users.me`。`EdgeFade(props: { edge: 'top' | 'bottom'; height: number; opacity: number }): JSX.Element` 不可命中。复用 `MoreModulesProps` 与现有 `SessionRow` 键及 `workspace.deleted(key)`。

- [ ] **1. 写 `desktop light navigation`、`desktop light delete remains scoped`、`desktop light identity changes connection`。** 断言五个导航入口顺序，打开更多时原页签去掉设置后逐项相等，焦点返回。测试首字头像、无账号、错误重试、断线换人和跨窗重命名。

```ts
expect(labels).toEqual(['新建聊天', '团队群聊', '项目管理', 'Aleph Hub', '更多'])
expect(deletedAfterDoubleClick).toEqual([])
expect(deletedAfterReorderAndConfirm).toEqual([armedKey])
expect(app.shows('text:上一位用户')).toBe(false)
```

- [ ] **2. 运行** `nsh test interfaces/panel/App.test.tsx --filter 'desktop light' -j 1`，确认旧下拉、常驻行按钮和底部菜单不符合断言。
- [ ] **3. 实现导航。** 用方框笔替换加号，移除桌面 `ChatSidebarContent.agent` 及其槽位。`agents.list` 的加载与默认身份不能依赖已移除控件的挂载。新建显式重置 `main`，不污染保留的旧草稿。更多锚定在 Hub 下方，可滚动，沿用当前配置、权限、本地化与快捷键。齿轮独立靠分隔线，头像和姓名居左。连接代次改变时先清空旧用户再取新值。无本地身份显示“本地用户”，连通性和运行数转入状态点提示，保留读屏信息。
- [ ] **4. 实现历史。** 按本地日期分组，默认行距 38，单行省略，悬停、聚焦或选中时尾部显示并排的笔和删除。操作不冒泡。回车重命名，Esc 取消，空值不提交。删除第一次原位确认，只接受另一次独立激活，忽略同一双击序列。键或连接失效立即取消。提交中禁重复，失败保留草稿和重试。历史底部用 `EdgeFade`，滚动内距让末行露出。保留搜索、筛选、团队预览和分页。
- [ ] **5. 重跑** 步骤 2、`nsh test interfaces/panel/App.test.tsx --filter 'rename' -j 1` 及 P1 用例。额外检查午夜跨日、异常长标题、中文和表情姓名、键盘确认、列表为空、屏幕缩放和非聊天页的设置入口。
- [ ] **6. 提交** `feat(panel): 重排导航并收拢历史行操作`。

### P3  全高对话与受控的右侧工作区

**Files:** 修改 `interfaces/panel/modules/Chat.tsx`、`interfaces/panel/modules/chat/{TranscriptList.tsx,transcriptFollow.ts,transcriptFollow.test.ts}`、`interfaces/panel/shell/{PanelRightWorkspace.tsx,WorkspacePane.tsx}`、`interfaces/panel/ui/TitleBand.tsx` 和 `interfaces/panel/App.test.tsx`。新建 `interfaces/panel/modules/chat/workspaceReveal.ts`、`interfaces/panel/modules/chat/workspaceReveal.test.ts`。

**Interfaces:** 沿用 `createTranscriptFollow(writeOffset)` 与 `revealCanvas` 的运行校验。新增 `type RevealRequest = { session: string; run: string; seq: number; id: string; view: string }` 及 `decideReveal(request: RevealRequest, state: RevealState): 'open' | 'notify' | 'ignore'`，`RevealState` 含连接代次、当前聊天和运行、有效视图、最后序号、关闭过的展示标识及手动查看状态。P4 传入 `dockHeight: number`。

- [ ] **1. 写 `desktop light full transcript`、`dismissed reveal stays closed` 和 `anchored while dock grows`。** 模拟已关闭事件重放、旧运行迟到、历史加载、用户查看另一视图和流式工具块增高。

```ts
expect(app.count('id:chat-conversation-title')).toBe(0)
expect(app.count('id:panel-workspace-toggle')).toBe(1)
expect(decideReveal(replay, dismissed)).toBe('ignore')
expect(decideReveal(fresh, readingAnotherView)).toBe('notify')
expect(anchorAfter).toEqual(anchorBefore)
```

- [ ] **2. 运行** `nsh test interfaces/panel/App.test.tsx --filter 'desktop light full transcript' -j 1`，确认旧标题和工具条占据滚动区。
- [ ] **3. 实现全高滚动。** 桌面聊天复用 `PanelBleed`，移除标题及顶部工具条。标题仍可供读屏和窗口语义使用。浮层从左到右只保留通知、工作区折叠键，沿用 P1b 展开向左、收起向右的联动，顶部约 40 渐隐。沿用 `paneBackdrop()`，Linux 和实底模式用渐变与高不透明底。顶部和底部留可滚动内距，尾部按实际工具排和输入框高度更新，首尾都能完整阅读。离底时固定消息键及行内偏移，贴底才跟随，保留回到底部。通知、审批、错误、代码复制、重试不丢失。
- [ ] **4. 实现 `decideReveal`。** 折叠键重开上次有效视图，失效回托盘。在工作区内选择上下文、文件、活动、设计、浏览器及其他原有视图。保留命令和快捷键。只消费当前用户已授权、当前运行的结构化事件。将现有画布和可展示结果映射到允许的视图，不能从模型正文或任意 URL 推断。若需新能力，先经 Core 已有 Capability 契约注册与授权再接入。手动关闭抑制相同展示，后续新展示可开，用户主动查看其他内容时仅通知。关闭恢复焦点。
- [ ] **5. 验证** `nsh test interfaces/panel/modules/chat/workspaceReveal.test.ts`、`nsh test interfaces/panel/modules/chat/transcriptFollow.test.ts` 和步骤 2。要求换账号、未知视图、失效授权、乱序和重复展示均不抢焦点，真实有效事件只开一次。
- [ ] **6. 提交** `feat(chat): 对话铺满窗口并按授权结果展示工作区`。

### P4  分离功能排与胶囊输入框

**Files:** 修改 `interfaces/panel/modules/Chat.tsx`、`interfaces/panel/modules/chat/{ConversationFiles.tsx,ComposerPopover.tsx}`、`interfaces/panel/App.test.tsx`。新建 `interfaces/panel/ui/GrowingComposer.tsx` 和 `interfaces/panel/ui/GrowingComposer.test.tsx`。复用 `src/gateway/handlers/artifacts.rs` 的已授权导出。如读取完整 Markdown 需服务端支持，修改该文件并补同模块测试。

**Interfaces:** `composerBounds(width: number, viewport: number, lineHeight: number, controls: number): { width: number; maxTextHeight: number; stacked: boolean }`。`GrowingComposer` 保留原输入控件和事件，在布局变化时调用 `onDockHeight(height: number): void`。`saveConversationMarkdown(sdk: PanelSdk, key: string, action: 'copy' | 'download'): Promise<void>` 由 `ConversationFiles.tsx` 导出。

- [ ] **1. 写 `desktop light floating composer`、`composition survives resizing`、`late export cannot cross accounts`。** 先用单行和六行输入，末行操作可见。模拟中文组合被窗口缩放、右栏展开、语音操作和逐字回复打断。导出验证长于当前已载页的对话。

```ts
expect(Math.round(composerBounds(948, 815, 22, 180).width * 10)).toBe(7584)
expect(composerBounds(948, 815, 22, 180).maxTextHeight).toBe(132)
expect(app.layout('id:chat-capsule')!.height).toBe(56)
expect(copiedAfterDisconnect).toEqual([])
```

- [ ] **2. 运行** `nsh test interfaces/panel/App.test.tsx --filter 'desktop light floating composer' -j 1`，确认旧卡片缺少独立功能排与胶囊布局。
- [ ] **3. 实现几何和输入。** 可见聊天区 80% 居中并与正文共用 850 宽度上限，底距 24，胶囊半径 28，功能排底距胶囊 9、项间距 5。按实际行高和换行测量向上增长，到六行或视口四分之一取小者后内滚。宽度按剩余可见聊天区计算。放不下先收拢低频选项，再减边距、同框右下换行。始终保持同一原生输入实例。工具排放附件、可关闭像素伙伴、目录、模型、模式、权限和思考选项。工具间空白不拦截对话滚动。
- [ ] **4. 实现动作。** 右侧依次放 Markdown 复制、下载、闪电强制插入、语音、发送或停止。运行中另显队列，禁用条件沿用原逻辑。使用 `session.export_html` 的 Markdown 格式和已有 `aleph.downloadArtifact` 保存流程。复制用授权后的完整 Markdown 与 `Clipboard.writeText`，不能把预览截断当成功。写入前复核连接和聊天。保留清草稿、清历史及确认菜单，缺权限、取消和失败分别处理。
- [ ] **5. 验证** `nsh test interfaces/panel/ui/GrowingComposer.test.tsx`、步骤 2、`just panel-tsx-test`。如动到导出，再跑 `cargo test --locked -p alephcore --lib handlers::artifacts`。实测换行、粘贴、长文选区、贴底、离底、键盘快捷键和不可用宿主。
- [ ] **6. 提交** `feat(chat): 拆分悬浮功能排和自增高输入框`。

### P5  接通原地换人和群聊点名

**Files:** 修改 `interfaces/panel/modules/{Chat.tsx,chat/TeamConversation.tsx,chat/ChatAgentPicker.tsx}`、`interfaces/panel/shell/{sdk.ts,sdk.test.ts}`、`interfaces/panel/App.test.tsx`。新建 `interfaces/panel/modules/chat/{mention.ts,mention.test.ts,AgentSuggestions.tsx}`。旧 `ChatAgentPicker.tsx` 在调用方迁完并确认无引用后删除。保留 `chatActions.ts` 的 `/new` 分支。

**Interfaces:** C1、C4 协议字段原名。`matchMention(text: string, caret: number, composing: boolean): { start: number; end: number; query: string } | null`。`AgentSuggestions` 复用键盘和选中行为，父级用 `kind: 'direct' | 'team'` 区分提交。`PanelSdk.switchChatAgent(change: SwitchAgent): Promise<AgentBinding>` 严格检查返回字段。`ChatSendAcknowledgement` 和 `chat.history` 的 `session` 可选 `agent_binding`。历史回复的 `author_agent_id` 为空时不显示推测的作者。当前聊天只缓存 Core 回执中的绑定，切换和后续已有聊天发送填入 `expected_revision`，独立首发才用 `independent_chat: true`。

- [ ] **1. 写 `desktop light switch keeps draft and history`、`team mention addresses one turn`、`late switch after reconnect`。** 检查全角中文、光标在中间、邮箱、转义、代码区、粘贴、组合输入、同名成员、离群、迟到搜索和切换失败。切换后保留附件，下一条继续发给 B，普通新建回到 `main`。

```ts
expect(matchMention('a@b.com', 7, false)).toBeNull()
expect(matchMention('问 @li', 5, true)).toBeNull()
expect(sent.session_key).toBe(originalKey)
expect(sent.expected_revision).toBe(confirmed.revision)
expect(teamSwitchCalls).toEqual([])
```

- [ ] **2. 运行** `nsh test interfaces/panel/App.test.tsx --filter 'desktop light switch' -j 1`，确认原选择器另开草稿或缺少协议请求。
- [ ] **3. 实现候选交互。** 开头与词边界允许触发，查询按光标范围匹配。组合期间不接管回车，粘贴不主动换人。支持上下、回车、Esc、点击，重名附标识。旧查询按连接、会话和查询代次丢弃。单聊首发前只改草稿的 Agent，已有会话收到 Core 确认才移除触发片段，重置相关命令与权限选项，保留正文、光标及合法附件。输入区标明当前目标，历史标注实际作者。冲突或阻塞不发送也不偷偷重试，显示可执行的恢复入口。
- [ ] **4. 接通 SDK。** 普通新建的首发、语音发送和队列操作遵循 C4 约束。切换中禁止竞态发送。未知结果先刷新历史，不能把旧连接的响应写入新窗口。无切换能力或非独立聊天给出原因及独立新建入口。群聊选项仅团队成员，插入可见名称并按已有稳定标识发送。下一条不沿用点名，保留原广播、全体与观察模式。成员失效时要求重选。
- [ ] **5. 验证** `nsh test interfaces/panel/modules/chat/mention.test.ts`、`nsh test interfaces/panel/shell/sdk.test.ts`、`just panel-tsx-test`。使用 C6 Gateway 复测 `/new`、普通新建、两窗口冲突、切换后导出、恢复及群内实际回复者。
- [ ] **6. 提交** `feat(panel): 在输入框持续切换单聊 Agent 并按条点名群成员`。

### P6  用实机证据校准视觉与交互

**无独立横栏是验收前提。** P1b 保证透明浮层和各栏背景到顶，P3 保证聊天滚动视口的上边缘与窗内顶缘重合。用真实 NSH 壳的完整窗口截图保留系统控件与窗顶，分别检查首帧、稳态、左右栏开合与反向、全屏进出及明暗主题。macOS 核对原生红绿灯周围背景随左栏变化，竖分隔线到顶。滚动长对话，逐帧证明文字进入顶部渐隐区，排除固定空行、跨栏色带、横线和阴影。另测拖动、双击、原生按钮和消息命中。只做几何单测、用默认测试宿主或裁掉窗顶的画面，均不能证明通过。

**Files:** 新建 `qa/nsh_s3_chat/{desktop_light.py,test_desktop_light.py,desktop_light_scene.json}` 和 `docs/superpowers/runs/2026-12-20-desktop-chat.md`，复用 `qa/nsh_s3_chat/{motion_capture.swift,motion_native_macos.py,motion_native_linux.py,motion_compare.py}` 与 `qa/nsh_desktop_ipc_windows.py`。在 `.github/workflows/aleph-core-ci.yml` 加入可确定复现的检查。

**Interfaces:** `compare_scene(reference: Path, actual: Path, geometry: dict) -> dict` 输出差异图、半透明叠图、逻辑单位偏差和逐项结论。`python3 qa/nsh_s3_chat/desktop_light.py --platform "$OS" --server "$SERVER" --shell "$SHELL_BIN" --out "$RUN"` 驱动实际应用，`OS` 取 `macos`、`windows`、`linux`。`--compare-only` 只运行离线对照，输入为原始截图、布局和录制元数据，禁止将离线模式标为实机通过。

- [ ] **1. 写 `test_geometry_rejects_shift`、`test_trace_requires_native_window` 和 `test_no_clipped_last_action`。** 用移动 3 个逻辑像素、缺少窗口身份、末行被遮挡、缩放比例错误的输入验证测量器。

```python
self.assertFalse(shifted_by_three['passed'])
self.assertTrue(shifted_by_two['passed'])
self.assertFalse(browser_only['passed'])
self.assertGreater(last_visible_gap, 0)
```

- [ ] **2. 运行** `python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_desktop_light.py'`，确认缺少测量逻辑时失败。先在旧版真实窗口保留原有内框、旧工具条和几何偏差截图，步骤 3 完成后用驱动复跑旧版并确认能检测这些差异。
- [ ] **3. 实现采集与对照。** 先固定与 A 版相同的西湖示例对话、主题、字体缩放、光标和滚动位置。地图只作为 QA 消息内容，不能硬编码进产品。采集原始窗口、布局、进程身份、设备缩放、时间序列、帧间隔及录像。按逻辑坐标对齐后检查上表几何与两端边缘。逐项检查字体层级、换行、描边、阴影、透明度、渐变和图标。只对系统按钮和字体栅格单列差异，不用整体相似度掩盖局部错误。
- [ ] **4. 构建并实跑。** 各机同一提交执行 `just panel-tsx-bundle panel-tsx-web`、`cargo build --locked --release --bin aleph-server`、`cargo build --locked --release -p aleph-nsh-shell --features tsx-panel`。其中 `SERVER` 和 `SHELL_BIN` 分别指向该机 Cargo 目标目录下的 `release/aleph-server` 和 `release/aleph-nsh-shell`，Windows 补 `.exe`。编译时保留原生测试驱动所需功能，不能把调试版本测值作为 release 数据。用实际构建的 `SERVER` 与 `SHELL_BIN` 执行上面的驱动命令。macOS 本机、`Windows-test` 的交互登录会话、`Debian-test` 的图形会话各用独立数据目录。覆盖明暗、减少动态、980 与 1200 及 1600 逻辑宽度、非默认缩放、左右栏组合。检查拖动、红绿灯、窗口控制键、快捷键、折叠中途反向、流式滚动、输入法、语音和文件保存。录制逐帧变化，与旧版同机帧时间比较。Linux 关闭模糊的差异必须展示。
- [ ] **5. 回归与交付。** 重跑步骤 2、`just panel-tsx-test`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`、C6 跨端实测。发现问题先用失败用例捕获再修正和复测。结果按系统列出通过、失败、未测、影响与证据位置。把可重复的状态机、几何与负例测试接入现有 CI。新提交改变产品时重建受影响平台再验收。
- [ ] **6. 提交** `test(desktop): 固化 A 版原生窗口与动态交互验收`，附原型、真实成品、差异图和可复跑记录。
