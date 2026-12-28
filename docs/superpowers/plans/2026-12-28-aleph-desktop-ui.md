# Aleph 桌面界面实施计划

> 执行者按选定方式使用 superpowers:executing-plans 或 superpowers:subagent-driven-development，逐项勾选。

**目标**　让桌面新对话的输入上下文一眼可见，输入区从启动到首发后始终靠底。统一侧栏、项目、设置和工作区的层级。

**架构**　沿用 Panel 的共享 TSX、主题和本地化。新对话与已有对话共用 GrowingComposer 和一份草稿，沿用现有首发和工作区事件。

**技术栈**　NSH 0.11、TypeScript、nsh/test、Node 测试、macOS Desktop IPC 和本机 Web Gateway。

**设计**　[已选定的设计](../specs/2026-12-28-aleph-desktop-ui-design.md)

## Global Constraints  ·  全局约束

默认使用系统原生组件。保留系统跟随、用户选择的明暗主题和标准、磨砂、通透材质。保留现有功能、导航顺序、身份和权限边界、字号、密度、窗口安全区、原生偏好和触屏目标。无新增依赖，不修改 Core。按间距、配色、图标、文案、排版、布局、细节、视觉、动效逐层调整。每项完成后仅提交相关路径。

## Review Focus  ·  复核重点

- 明暗主题高对比设置、焦点与选中状态清晰，保留用户覆盖值。
- 非英文浏览器和切换面板语言时，文案与文档语言一致。
- 快捷填入、输入法组合与右栏开合保留草稿和底部输入位置。
- 窄窗及大字号工具能收拢，权限可识别，发送区可用。
- 空项目能触发原有创建动作，已有项目和无权限状态保持原规则。

## Task 1 — 共享样式与文案

- [x] 在 `interfaces/panel/web/i18n.test.mjs` 或 `host.test.mjs` 增加中文页面语言断言，`assert.equal(document.documentElement.lang, 'zh-Hans')`。复用 `interfaces/panel/App.test.tsx` 中 `chat glass material follows appearance without replacing input`、`system scheme follows the system appearance` 和 `navigation glass keeps selection`，核对主题、材质和焦点。先运行 `node --test interfaces/panel/web/*.test.mjs` 和 `nsh test interfaces/panel/ui/Surface.test.tsx`，确认新增检查可捕获旧行为。
- [x] 修改 `interfaces/panel/ui/{Button,Layout,Surface,Text}.tsx`、`interfaces/panel/shell/ChatSidebar.tsx`、`interfaces/panel/web/host.js`，复用 `prefs.ts`、`Glass.tsx` 和现有主题令牌，对齐间距、控件与标题。不改预设及材质开关。沿用现有语言解析。调整 `locales/{zh-Hans,en}/chat.json`、`projects.json` 及对应测试选择器，运行 `node tools/i18n/generate.mjs`。
- [x] 复跑上述测试与 `just i18n-check`。全库审计未通过，基准与改版后的输出逐字节相同。

## Task 2 — 新对话和工具栏

- [x] 在 `interfaces/panel/App.test.tsx` 与 `interfaces/panel/ui/chatColumn.test.ts` 增加断言。在 800 点高的桌面窗口中验证 `expect(dock.y + dock.height).toBe(776)`。启动、快捷填入、开合右栏和首发保持下边距，开合右栏保留草稿。`expect(chatToolDisplay("tier", 430, 1)).toBe("label")`，校验大字号递减次序。用 `nsh test interfaces/panel/ui/chatColumn.test.ts interfaces/panel/App.test.tsx --filter 'desktop composer'` 复现旧行为。
- [x] 在 `interfaces/panel/ui/chatColumn.ts` 提供 `chatToolDisplay(tool: "directory" | "model" | "mode" | "tier" | "reasoning", width: number, fontFactor: number): "label" | "icon"`。在 `interfaces/panel/modules/Chat.tsx` 接入，复用 `interfaces/panel/ui/GrowingComposer.tsx` 与 `interfaces/panel/modules/chat/ChatHero.tsx`。输入区沿用原来的底部定位。快捷入口和正文共用顶部安全区和输入区实际占高。
- [x] 在 `interfaces/panel/modules/chat/ComposerIcons.tsx` 恢复原来的语音对话圆球，验证录音、处理、减少动态效果与发送切换。复跑前述测试及 `nsh test interfaces/panel/ui/GrowingComposer.test.tsx`，确认通过并提交。

## Task 3 — 项目、设置、画布与整体验收

- [x] 在 `interfaces/panel/App.test.tsx` 验证 `await app.press('id:projects-empty-create')` 后出现同一创建表单，取消后回到空态，非空列表无该入口。运行 `nsh test interfaces/panel/App.test.tsx --filter 'empty project'` 确认旧实现缺少入口。
- [x] 在 `interfaces/panel/modules/Projects.tsx` 共用原有创建事件和禁用条件，梳理 `interfaces/panel/shell/SettingsOverview.tsx` 和 `interfaces/panel/modules/chat/{Workbench,CanvasLibrary}.tsx` 的标题与操作。保持键盘焦点、长列表和工作区开合。
- [x] 运行 `just panel-tsx-test`、`just i18n-check`、`git diff --check`。用 `just panel-tsx-bundle` 与 `cargo build --locked --offline -p aleph-nsh-shell --features tsx-panel`、`just panel-tsx-web` 构建两端。复用 `qa/nsh_s2_shell` 与 `qa/nsh_s3_chat` 隔离实例核对实屏、首发、草稿、可见标签和窗口变化，修正偏差，提交并复核分支。
