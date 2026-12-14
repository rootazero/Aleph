# Panel sidebar update implementation plan / 侧栏更新实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在桌面侧栏显示随语言变化的更新按钮，经确认再安装。 / Show a localized desktop sidebar action and confirm before installation.

**Architecture:** 原生更新器拥有候选包，Panel 仅消费快照和事件。 / The host owns the offer. The shell shares a single subscription across both sidebars.

**Tech Stack:** Rust, NSH 0.8.0, TSX, Tokio, Node, Python.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-14-panel-sidebar-update-design.md)

## Global constraints / 全局约束

- 仅改 `.worktrees/` 内的任务分支，基线 `73d303f437`。 / Commit by path in task worktrees only.
- 复用宿主检查周期、签名校验和 `install_plan`。只更新本机桌面，Web 不提供安装入口。 / Keep scheduling, verification, service ownership, and native notifications. No Web installer.
- 只确认一次，显示版本和草稿提醒，不清空草稿。 / Confirm once with version and draft warning. Preserve edits.
- 保留 Desktop IPC 独立启动和并发 Gateway。 / Desktop IPC starts offline and remains usable alongside Gateway.

## Review focus / 审阅重点

1. 相同版本不同包使旧确认失效。 / A replaced package invalidates a prior confirmation even with the same version.
2. 撤回后点击旧通知不启动安装。 / A stale notification cannot install after withdrawal.
3. 新事件优先于晚到的初始读取。 / A late snapshot cannot overwrite a newer event.
4. 窄栏或断开连接仍可触达更新。 / The action stays reachable in compact and disconnected layouts.
5. 切换语言和下载失败仍保留编辑内容。 / Language changes and download failure preserve edits.

---

### Task 1. 宿主状态与桥接 / Host state and bridge

**Files:** `desktop/nsh-shell/src/{app.rs,update.rs,panel_surface.rs,panel_host.rs}`, `desktop/nsh-shell/src/update/offer.rs` and `desktop/nsh-shell/src/panel_surface/{linux,macos,windows}.rs` if needed for binding.

**Interfaces:** 在原生桥提供 `aleph.updateStatus(null)`、`aleph.updateInstall({revision})` 和 `aleph.update.changed`。 / All return or publish `UpdateStatus = {state:'idle',revision:number} | {state:'available'|'installing'|'failed',revision:number,version:string}`. Use an unsigned 32-bit revision and no package fields in Panel requests.

- [ ] 在 `update/offer.rs` 及 `panel_host.rs` 加状态转换和桥测试。 / Add state and bridge tests including same-version replacement, empty results, and stale notifications.

```rust
assert!(offers.begin_install(old_revision).is_none());
assert!(offers.begin_install(current_revision).is_some());
assert!(offers.begin_install(current_revision).is_none());
```

- [ ] `cargo test -p aleph-nsh-shell --features tsx-panel --lib update` 先确认缺少状态实现。 / Verify the test fails before implementing.
- [ ] 用 `Offers::begin_install(&mut self, revision: u32) -> Option<Available>` 取代分散的候选和安装标志。 / Keep the package on the window thread. Coalesce checks, clear empty results, distinguish actionable notifications, and publish failed or busy states. Keep `Updater::prepare` and `install_staged`.
- [ ] 复用 `bind_local_restart` 的注册位置绑定更新快照、订阅和确认请求。 / Route requests back to the window thread. Reject stale, invalid, or closed requests. Test no updater and local and remote targets. Keep browser RPC unchanged.
- [ ] `cargo test -p aleph-nsh-shell --features tsx-panel --lib` 和 `cargo check -p aleph-nsh-shell` 均通过。 / Verify both feature sets.
- [ ] `git commit -m 'desktop: bind installation to the offered update' -- desktop/nsh-shell/src` after staging only the named files. / 仅提交本任务文件。

### Task 2. 共享侧栏 / Shared sidebar

**Files:** `interfaces/panel/shell/{desktopUpdate.tsx,Shell.tsx,Sidebar.tsx,ChatSidebar.tsx}`, `interfaces/panel/App.test.tsx`, `interfaces/panel/web/host.test.mjs`.

**Interfaces:** Consume Task 1. `createDesktopUpdate()` owns the shell subscription. `DesktopUpdateAction` renders the current label and `PanelDialog` using `chinese: () => boolean` and the shared controller. / 在 Shell 创建一次控制器，两种侧栏仅渲染当前状态。

- [ ] 在 `App.test.tsx` 编写原生测试，用宿主替身发出更新并检查取消、确认和失败。 / Test the offer using host events. Cover stale reads, language change, retained drafts, compact mode, disconnection, remounts, unsupported hosts, and Web absence.

```ts
await app.host.send("aleph.update.changed", {state: "available", revision: 7, version: "2.0.0"});
await app.press("Update");
await app.press("Cancel");
expect(app.host.calls().filter(c => c.name === "aleph.updateInstall").length).toBe(0);
```

- [ ] `nsh test interfaces/panel` 确认缺少按钮导致失败。 / Verify the missing action fails the test.
- [ ] 在原生端先监听再读取，清理监听并拒绝过期状态。 / Validate snapshots and bind confirmation to the revision shown. Reuse `PanelAction` and `PanelDialog` with the exact approved copy. No settings navigation on update.
- [ ] 两种侧栏在连接状态上方放按钮。 / Render **更新** or **Update** above the connection state. Use the accessible icon fallback if necessary. Leave no gap while hidden.
- [ ] `nsh test interfaces/panel`, `nsh check interfaces/panel`, `node --test interfaces/panel/web/host.test.mjs` 全部通过。 / All must pass.
- [ ] `git commit -m 'panel: confirm desktop updates from the sidebar' -- interfaces/panel` after staging the affected files. / 仅提交相关界面和测试。

### Task 3. 实测与校对 / Measurements and references

**Files:** `qa/nsh_s2_shell/` for repeatable checks, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`, `docs/superpowers/runs/2026-12-14-panel-sidebar-update.md` for results. / 测试脚本、相关索引和验证报告。

- [ ] `uvx --offline --from 'websockets>=15' python qa/auto_mode_dual.py "$SERVER" .superpowers/sidebar-update/dual` 在同一 Core 上核验 IPC、Gateway 并发和关闭网络后的 IPC。 / Require a successful paired Web client and continued local operation. Record the server revision.
- [ ] 在隔离的原生测试宿主验证两个语言、窗口宽度、键盘和主内容区域。 / Inspect actual UI bounds. Require `main_after == main_before`, zero installs after cancel and one after confirmation. Use a fake package action. Never replace the user's install.
- [ ] 同机交替运行五对基线与新版，记录同一动作的中位数、范围、错误、检查次数和生产行数。 / Compare five paired trials and unchanged production file scopes including new files. Separate new interaction costs. Report unsupported targets honestly.
- [ ] 更新双语索引和桌面文档，校验相对链接并运行 `git diff --check`。 / Record measurements and verified limits. Check links and whitespace.
- [ ] `git commit -m 'docs: locate and verify desktop sidebar updates' -- docs/reference docs/superpowers/runs qa/nsh_s2_shell` with task paths only. / 独立复核后提交，不合并到 main，不推送。
