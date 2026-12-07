# NSH Panel Terminal Implementation Plan / NSH Panel 终端实施计划

> **For agentic workers:** Use superpowers:subagent-driven-development for independent deliverables, or superpowers:executing-plans for work owned by the integration agent. Each checkbox has its own verification.

**Goal / 目标** — Recover the Terminal layout and interactions from `4cc118298a232ae0f442c85806f3aec70f9b0106` in the current shared NSH Panel. 在现役共享 NSH Panel 恢复基准提交的终端布局和交互。

**Architecture / 架构** — `Shell` keeps navigation, preferences and the remembered Chat intent. The workspace projects existing Core state. `TerminalModel` retains connection and PTY state while TSX measures and paints the Provider's screen. `Shell` 持有导航、偏好和上次 Chat intent。右栏读取现役 Core 状态，终端模型继续管理连接与 PTY 状态，TSX 测量并绘制 Provider 屏幕。

**Tech stack / 技术栈** — Rust, `aleph-panel-ui`, NSH TSX, `PanelSdk`, Playwright and Win32 NSH AppView.

**Spec / 设计** — [NSH Panel 终端恢复](../specs/2026-12-07-nsh-panel-terminal-restoration-design.md)

## Global constraints / 全局约束

- Work in `.worktrees/nsh-terminal-panel-restore` on `work/nsh-terminal-panel-restore`. `main` and reference repos remain read-only. 在隔离分支提交，参考仓库只读。
- Terminal is the only new right-pane consumer. Keep explicit New/Close, provider-owned VT, Core authorization and existing RPC ownership. 本批只迁移 Terminal，保留显式新建与关闭，以及现役能力边界。
- Keep the checked-in `PanelSdk` interface and UI components as the integration seam. Use English comments and bilingual reference text. 接线优先复用现有 SDK 与组件。代码注释用英语，参考文档双语。
- Capture environment and raw counts with the baseline. Compare the same source paths, host, build profile, viewport and replay. 以相同源码范围、宿主、构建配置、窗口与回放比较实测结果。

## Review focus / 审阅重点

| Failure / 故障 | Owning check / 归属验证 |
|---|---|
| Old attach, resize or output arrives after reconnection or session selection / 重连或切换会话后旧请求迟到 | Task 2, `terminal drops old session I/O` / 终端拒绝旧会话请求 |
| A compact workbench loses keyboard focus or preserves a vanished slot / 紧凑布局丢焦点或保留失效槽位 | Task 3, `Terminal workspace falls back and restores focus` / 右栏正确回退并还原焦点 |
| The connection changes while artifacts, Canvas or approvals are active / 活跃右栏查询遇到连接更换 | Task 3, `Terminal workspace drops previous connection content` / 右栏清除上一连接内容 |
| A terminal settings write races with an unrelated config update / 终端与其他配置并发更新 | Task 4, `Terminal settings patches terminal fields only` / 保存只写终端字段 |
| PTY survives route exit, then ends while hidden / 切换页面后 PTY 保持运行，隐藏期间退出 | Task 2, `Terminal route remount reconciles sessions without spawning` / 重新挂载刷新会话，无隐式启动 |

## Task 1 — Baseline / 现役基线

**Files / 文件** — `justfile`, `qa/terminal/nsh_terminal.py`, `qa/terminal/nsh_terminal.cjs`, `interfaces/panel/web/host.test.mjs`. Any disposable logs and baseline artifacts belong under the worktree's ignored output. 临时制品和日志置于工作树忽略目录。

- [ ] Run `just panel-tsx-test` against unmodified product source. Provision its Rust bridge using the recipe. Record process exit and exact pass/fail counts, and distinguish provisioning errors from assertions. / 用未修改源码运行现役 NSH 测试，区分环境问题和断言失败。
- [ ] Reuse `python qa/terminal/nsh_terminal.py <server> <web> <provider> <out>`. Record fixture inputs, pre-change browser/native launch commands and content viewport. Capture samples for initial screen, session switch, input to paint and sustained output. Use a fixed harmless workload, separate cold and warm results and preserve request/frame counts. / 复用现役 fixture，记录制品、运行参数、视口和实时采样。
- [ ] Count tracked terminal and shared workspace sources before modification. Use the same paths at delivery, counting new paths as zero in the baseline. / 固定统计范围，新文件在基线按零计。

## Task 2 — Terminal surface / 终端视图

**Files / 文件** — `interfaces/panel/modules/Terminal.tsx`, `interfaces/panel/src/terminal.rs`, `interfaces/panel/App.test.tsx`; a co-located presentation module only if extraction makes testing or ownership clearer. / 仅在职责或可测性有收益时提取相邻文件。

**Interfaces / 接口** — Keep `Terminal(props: { sdk: PanelSdk })`, `TerminalModel::key(&self, key: String, ctrl: bool, alt: bool, shift: bool, meta: bool) -> JsonValue` and `TerminalModel::view(&self) -> JsonValue` entry points. `PanelSdk` remains the RPC and event interface. / 保留现有入口，SDK 负责 RPC 和事件。

- [ ] Extend `interfaces/panel/App.test.tsx` with `Terminal route remount reconciles sessions without spawning` and `terminal drops old session I/O`. Assert zero `pty.spawn` before New, then list/attach of the live session after remount, confirmed close and neighboring selection, and no stale input, resize or paint after session/connection replacement. Before changes identify assertions absent or failing on baseline. / 添加路由回归与竞态断言，记录基线结果。
- [ ] Make the header's action buttons and scrollable sessions use shared chrome, with OSC → shell → session ID, accessible close, selected state, New, History, errors and a full-height remaining view. Size the grid from measured content and font. Stable session key plus connection epoch scopes pending input and resize. / 恢复标签、标题、控件、填满视图和实测 resize。
- [ ] Render full foreground/background, inverse, decorations and cursor from the existing screen model. Route F1–F12, navigation and control combinations through `TerminalModel::key`. Preserve OS paste gestures, IME and bracketed paste. Reuse renderer helpers across live screen and history where they share the same frame attributes. / 恢复颜色、光标与输入，复用兼容的渲染逻辑。
- [ ] Run `cargo test -p aleph-panel-ui --lib` and `just panel-tsx-test`. Check the live fixture's actual rows, cols, attach generation and input byte assertions. / 运行 Rust 与 NSH 验证，并核对实际 PTY 请求。

## Task 3 — Shared right workspace / 共享右栏

**Files / 文件** — `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/shell/panelLook.tsx`, `interfaces/panel/shell/prefs.ts`, `interfaces/panel/App.test.tsx`. Implement `interfaces/panel/shell/PanelRightWorkspace.tsx` as the shared pane. Use `interfaces/panel/modules/Subagents.tsx` and the existing components under `interfaces/panel/modules/chat/`. / 共享 Pane 局部实现，复用现役内容。

**Interfaces / 接口** — `PanelRightWorkspace` receives `sdk: PanelSdk`, `chinese: () => boolean`, `compact: () => boolean`, `conversationKey: () => string | null`, `width: () => number | null`, `changeWidth: (width: number | null) => void`, `children: JSX.Element`. `children` remains mounted in both layouts. The Shell route supplies the current connection's `rememberChat` intent and preferences. / Shell 提供当前连接会话和偏好，布局变化保留终端主体。

- [ ] Add `Terminal workspace falls back and restores focus` and `Terminal workspace drops previous connection content` to `interfaces/panel/App.test.tsx`. Verify six slot eligibility rules from the spec, browser owner uniqueness, narrow overlay and focus, Canvas state across slot switching, and immediate invalidation after revocation, deletion or reconnect. Assert another Tab preserves its own workspace and route. / 固定槽位、焦点、状态保留和其他 Tab 的回归点。
- [ ] Use shared `PaneFrame`, `PanelTabs`, `PanelOverlaySurface` and `changeWorkspaceWidth`. Implement selection derived from visible slot IDs. Show Subagent tree by default, Artifacts, Tray, Capability after lookup, Browser with a live native binding, and Approvals with authorized pending items. Save the selection with existing prefs only where it remains valid. / 先接公共控件和可见性，再连接实际内容。
- [ ] Connect `Subagents`, `ConversationFiles`, Canvas and team deliverable/task routes from remembered conversation context; connect `WorkspaceTray`, Capability state projection, `BrowserWorkspace` and `createExecutionApprovals`. Scope conversation reads to the current authorized connection. The two Browser entries share a single ownership path. Keep Canvas draft and undo state in the existing workspace owner across view changes. / 复用当前状态和入口，避免重复会话、浏览器或审批所有者。
- [ ] Run `just panel-tsx-test`. Remove redundant pane styling only after checking existing callers. / 验证后清理同一职责的重复布局。

## Task 4 — Effective settings / 生效设置

**Files / 文件** — `interfaces/panel/shell/GatewayPolicies.tsx`, `interfaces/panel/shell/TerminalSettings.tsx`, `interfaces/panel/modules/Terminal.tsx`, `interfaces/panel/App.test.tsx`. If an operator cannot read effective appearance using existing authorization, also use `src/gateway/handlers/pty.rs`, `shared/protocol/src/pty.rs` and `interfaces/panel/src/terminal.rs`. / 先用现役授权路径，必要时才补协议字段。

**Interfaces / 接口** — Use existing Capability/policy config access and `config.patch` for supported fields. If a narrow projection is required, add an optional `appearance` property to `PtyListResponse` carrying `font_family` and `font_size_px`. Rust decoding must accept frames from previous servers. The settings UI uses Core's validation and write authorization. / 配置继续由 Core 授权与校验，可选投影兼容旧端。

- [ ] Add `Terminal settings patches terminal fields only`. Expect a change to one field to preserve unrelated settings and a failed write to retain the unsaved value with a visible error. Verify read-only operator appearance, admin authorization, field bounds and effective resize after changes. / 测试局部写入、权限、边界和真实布局效果。
- [ ] Wire current enabled, scrollback, maximum sessions, font family, font size and idle timeout from `TerminalConfig` via existing config patterns. Apply effective font in the screen and trigger measured resize. If adding the optional read projection, test legacy decode and denies for an unauthorized list. / 接通现役字段和字体，新增投影时验证授权及兼容。
- [ ] Run `cargo test -p alephcore --lib gateway::pty`, `cargo test -p alephcore --lib gateway::capability_terminal_tests`, `cargo test -p aleph-panel-ui --lib` and `just panel-tsx-test`. Check the protocol package's own tests if changing `PtyListResponse`. / 运行受影响 crate 和 Panel 测试。

## Task 5 — Live verification, references and delivery / 现场验证、参考文档与提交

**Files / 文件** — `qa/terminal/nsh_terminal.cjs`, `qa/terminal/nsh_terminal.py`, `qa/terminal/windows_nsh_terminal.py`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/TERMINAL_RUNTIME.md`, `docs/reference/SUBSYSTEM_ROUTING.md`. / 更新有效入口及可复现证据。

- [ ] Run `just panel-tsx-test` and the affected Rust tests again on the integrated tree. Run the fixture in wide and compact with actual new, switch, focus, PTY input, Chinese IME, paste, resize, alternate screen, History, reconnect, permission revocation, right-pane selection and cleanup. Independently exercise the Win32 NSH AppView through the supported Remote target and record its transport. / 做集成验证，分别记录 Web 与 Windows 原生宿主证据。
- [ ] Replay the baseline workload with identical settings. Publish counts, p50/p95 and actual ratios for measurable paths, and `git diff --numstat` plus scoped before/after source totals. Where a comparison cannot be made, give the concrete blocker and keep the other data. / 同条件实测并报告样本、实际变化及可复现命令。
- [ ] Correct the `FEATURE_LOCATOR` Terminal section, runtime and routing docs. Update stale verification paths to NSH. Explain how a future Tab consumes the shared pane. / 校对现役入口、测试方法和公共 Pane 使用方式。
- [ ] Review integrated changes independently while the integration agent verifies live paths. Fix review findings and verify regressions automatically where possible. Check `git diff --check` and the clean index/worktree after committing approved changes. / 独立审阅、修复并提交隔离分支。
