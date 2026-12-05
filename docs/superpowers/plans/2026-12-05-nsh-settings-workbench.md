# NSH Settings and shared appearance implementation plan / NSH 设置与统一外观实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore the desktop Settings workbench and four shared theme modes, including live appearance inheritance for community tabs. / 恢复桌面设置工作台和四档统一主题，让社区 Tab 实时继承 Panel 外观。

**Architecture:** The NSH shell owns navigation and appearance. Core retains tab discovery, module asset verification inputs and authorization. Built-in and community renderers consume the same appearance, with the DOM ABI bridged across its existing isolated renderer. / NSH 外壳持有导航和外观，Core 负责 Tab 发现、模块资产验证所需数据和授权。内置与社区渲染器共享外观，DOM ABI 通过现有隔离渲染器桥接。

**Tech Stack:** Rust `shared-ui-logic`, NSH TSX, scoped Panel SDK, browser DOM ABI, macOS NSH host.

**Spec:** [Settings workbench / 设置工作台](../specs/2026-12-05-nsh-settings-workbench-design.md)

## Global constraints / 全局约束

- Work in the main checkout and preserve existing user changes. The retired Leptos source is the layout and appearance reference. / 在 `main` 主工作区实施，保留已有修改。退役 Leptos 源码作为布局和外观参照。
- Keep the Core capability/project checks, module integrity checks, network permissions and lifecycle in their current owners. / 保持现有 Core 能力、项目权限、模块完整性、网络权限和生命周期边界。
- Preserve existing Settings links, compact presentation, stored preferences, and DOM ABI consumers. / 兼容现有设置链接、窄屏、历史偏好与 DOM ABI 消费方。

## Review focus / 审核重点

- `#/settings/channels/<platform>` selects Channels and opens the deep-linked form. / 频道深链接选中左栏频道并直接打开子页面。
- Escaping Settings back to Chat preserves the outer tab switcher and does not leave stale settings subscriptions running. / 回到聊天时外壳保持，设置订阅随页面卸载。
- Unknown stored theme values retain the existing System default; old `translucent` restores Glass. / 未知主题值沿用跟随系统默认，旧 `translucent` 恢复玻璃。
- An extension enabled after boot receives the current theme on its first mount; a live theme update changes appearance without another fetch or mount. / 启动后才启用的插件首次挂载即获得当前主题，实时改色不会重新取模块或挂载。
- Disable or revoke an extension while it is active and its renderer releases subscriptions and falls back to an enabled tab. / 停用或撤销正在显示的插件时，释放订阅并切换到可用 Tab。

### Task 1: Settings workbench / 设置工作台

**Files:** `interfaces/panel/shell/{Shell,ChatSidebar,Settings}.tsx`, new `interfaces/panel/shell/settingsSections.ts` and `interfaces/panel/shell/SettingsSidebar.tsx`, directly affected `Gateway*.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces:** Move `SettingsSection` and `isSettingsSection(value: unknown): value is SettingsSection` to the catalog; store `settingsSection` in Shell. `SettingsSidebar` consumes section, locale, and `select(section: SettingsSection): void`. Desktop Settings defaults to `general`; `/settings/all` and compact settings remain compatible. / 迁移分类类型和校验至目录，由 Shell 管理选中项，桌面默认常规，兼容外部路由和窄屏。

- [ ] Add `desktop Settings routes within its own sidebar` covering Settings → Appearance → Security → Chat, a filtered navigation hit, selection and only active form requests. Add a `channels/<platform>` deep-link assertion. / 覆盖设置往返、搜索、选中态、按需请求和频道深链接。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'desktop Settings routes within'`. Expect missing settings page navigation on the current implementation. / 验证当前缺失设置分栏。
- [ ] Render grouped navigation in the persistent sidebar, dispatch existing routes and selected forms, render a per-section heading and start each section at the top. Repair unsupported spacing classes in affected forms and keep loading, authorization errors and saves visible. / 复用持久侧栏、路由和表单，修复具体间距问题和反馈。
- [ ] Run the focused tests plus Settings-related existing cases. / 运行新增和已有设置用例。

### Task 2: Four theme modes / 四档主题

**Files:** `shared/ui_logic/src/prefs/{appearance,mod}.rs`, `interfaces/panel/shell/{prefs.ts,Shell.tsx,ChatSidebar.tsx,Settings.tsx}`, `interfaces/panel/App.test.tsx`.

**Interfaces:** Extend `ThemeMode` and TS `Appearance["mode"]` with `glass`. `applyPrefs(prefs: Prefs)` still sets the shared tokens and host scale, and maps Glass to the NSH dark scheme. Shell’s existing appearance setter serves both pickers. / 扩展主题枚举与类型，用同一外壳设置入口和存储，玻璃映射 NSH 深色方案。

- [ ] Add Rust assertions for four stored values, `translucent` → Glass and unknown → System. Add `theme picker and Appearance apply one Panel theme` to select each mode and check selection on reopening the other picker and persisted Glass after restart. / 验证四档、旧值、未知值与两个入口一致。
- [ ] Run `cargo test --locked -p shared-ui-logic prefs` plus the focused NSH test and capture the missing Glass failure. / 记录玻璃档缺失。
- [ ] Add the shared header popover beside the existing settings action, reuse the mode options on Appearance, and use glass palette overrides plus NSH `glassEffect`/`backdropFilter` for common shell chrome. / 恢复顶部按钮和外观卡片，把玻璃材质配置放在共享外壳。
- [ ] Run the same tests and capture native and browser Settings, Chat and another tab in at least Light and Glass. / 回归检查并保存多个 Tab 实屏。

### Task 3: Community tab inheritance / 社区 Tab 继承

**Files:** `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/modules/{CommunityModule.tsx,communityDocument.ts}`, `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/community_module.{py,cjs}` and `docs/reference/DESKTOP_SHELL.md`.

**Interfaces:** `ModuleSlot` continues to receive a Core-published tab. Replace the appearance-only start data with a live `CommunityTheme` payload derived from shell preferences and effective NSH scheme. The bridge sends `kind: "theme"` after start; DOM `sdk.theme()` returns current mode/accent plus scheme, font scale, and palette. Document body applies semantic CSS variables on start and update. / 插槽继续消费 Core 描述符，主题通过已有桥实时发给模块，旧字段保留，文档根统一应用变量。

- [ ] Extend the installed community fixture to read document scheme, font scale and semantic foreground/background. In packaged browser, start on another tab, switch appearance, open the fixture, then switch appearance again without reconnecting. Assert only one mount and one module fetch, equal current appearance in the shell and module, and cleanup on Core disable. / 用实际安装夹具验证晚挂载、实时继承和停用。
- [ ] Run `python3 qa/nsh_s2_shell/community_module.py "$ALEPH_QA_SERVER" "$ALEPH_QA_PANEL_WEB" "$ALEPH_QA_EVIDENCE" loopback 1100 --lifecycle` with a new evidence directory, the built Core and packaged Web assets. Expect the theme variables and live updates to be missing. / 使用当前 Core、Web 构建产物与新的证据目录复现缺失。
- [ ] Implement a one-way, bounded theme update alongside the existing scoped renderer bridge. Keep module source, digest, permissions, project checks and cleanup unchanged. / 保持现有权限和卸载路径，通过现有桥发送有界单向主题数据。
- [ ] Probe signed macOS NSH WebView with synthetic published modules for isolated origin, denied direct native access and navigation, unchanged scoped API permissions, and focus/cleanup within the shell slot. Enable in-window rendering only when the host demonstrates the same isolation and lifecycle. Keep the existing paired browser route for unsupported hosts. / 实测签名桌面宿主的隔离、导航、权限、焦点和卸载；能力不满足时沿用现有配对浏览器路径。
- [ ] Repeat the browser lifecycle fixture and host probe. Update desktop reference with supported render paths and theme variables. / 复测并更新桌面参考文档。

### Task 4: Review build / 审核构建

- [x] Run `CARGO_TARGET_DIR="$PWD/target" just panel-tsx-test`, `cargo test --locked -p shared-ui-logic prefs`, and `cargo test --locked -p aleph-nsh-shell --features tsx-panel`. / 运行 Panel、偏好和原生宿主测试。
- [x] Package current `main`, run the preference QA in `qa/nsh_prefs/README.md`, and verify local Core readiness. Capture Settings before/after from the active display and record any host-specific limitations. / 从当前主分支打包，验证服务及偏好、截取实屏并记录实际限制。

## Verification / 验证结果

- Panel and bridge tests 243 passed, Web Host tests 50 passed, shared preference tests 25 passed, and native shell tests 109 passed. / Panel 与桥接测试通过 243 项，Web Host 通过 50 项，共享偏好通过 25 项，原生宿主通过 109 项。
- The desktop and Chrome preference receipt passed appearance edits and reload, shortcut changes, and access to Settings while offline. The desktop driver selects settings by accessibility label. / 桌面与 Chrome 偏好实测通过外观编辑及恢复、快捷键变更与离线设置。桌面测试按无障碍标签选择控件。
- The macOS review App reproduced an empty pane after switching from Dark to Glass. With the NSH blur backdrop, the same live switch keeps the Settings controls and footer tab menu available. The native preference receipt exercises that switch and verifies the saved mode. / macOS 审核 App 复现了深色切换到玻璃时的内容丢失。改用 NSH 模糊背景后，同样的实时切换保留设置控件和底部页签菜单。原生偏好实测涵盖切换及保存值。
- The signed macOS review App reached `/ready` with HTTP 200. Settings, Chat, and Teams rendered in Light and Glass. The Security form remained available when the window changed from 1180 × 832 to 1040 × 720. The smoke run restored the prior theme. / 签名的 macOS 审核 App 的 `/ready` 返回 HTTP 200。设置、聊天和团队都通过浅色和玻璃的实屏检查。窗口从 1180 × 832 缩到 1040 × 720 后，安全页表单仍可操作。实测结束时恢复原主题。
- The published community fixture in Chrome retained its input and mount while switching from Light to Glass and following live system scheme changes. The TLS run verified member-scoped API access and Core-driven disable/re-enable lifecycle. The macOS WebView probe observed an opaque origin and a native message bridge whose documented callback receives the body without source frame and origin. DOM tabs therefore use the paired browser on macOS. / Chrome 中发布的社区夹具在浅色切换到玻璃、跟随系统实时变色时，保留输入及挂载。TLS 验证了成员权限和 Core 驱动的停用及再启用。macOS WebView 实测有不透明源及原生消息桥，现有回调接收消息正文，未提供来源帧和源，因此 macOS 上的 DOM 型社区 Tab 使用配对浏览器。
