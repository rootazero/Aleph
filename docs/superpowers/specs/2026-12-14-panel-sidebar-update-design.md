# Panel 侧栏更新入口 / Panel sidebar updates

## 目标与依据 / Goal and evidence

让用户在左栏底部发现桌面新版，确认后再下载并重启。更新提示不覆盖主内容。关闭系统通知后，用户仍能安装更新。

Users can find a desktop update at the bottom of the sidebar and confirm before download and restart. The main pane stays clear. Installation remains available with system notifications off.

| 证据 / Evidence | 对设计的影响 / Implication |
| --- | --- |
| `v26.9.1` 的 `desktop/shell/src/update.rs` 注入固定横栏。Chrome 159 在空白页运行原模板，示例目标 `26.9.2`。实际视口宽 500、800、1280 CSS px，每档重复插入五次，均覆盖全宽、高 41 px，顶部命中横栏。 / In Chrome 159 the original script covered the top 41 CSS pixels across all three viewport widths in five runs each. | `f84dffa264` 已删除 Tauri 壳。这个测量只说明旧版遮挡。 / The Tauri host is gone. This measures the historical overlay only. |
| Aleph `73d303f437` 的 [Updates](../../../desktop/nsh-shell/src/app.rs) 检查后发通知，点击通知安装。[更新器](../../../desktop/nsh-shell/src/update.rs) 负责包校验。 / The host checks for releases and installs on notification activation. | 复用现有签名校验与安装流程。保留 [Gateway 重启提示](../../../interfaces/panel/shell/localRestart.tsx)。 / Reuse verification and installation. Keep Gateway restart feedback independent. |
| magpie `1cc1b40abb` 的 `internal/gui/assets/app.js` 中，`renderUpdateBadge` 按状态显示顶栏按钮，`confirmUpdate` 显示更新详情。 / magpie uses a conditional header action and an update dialog. | 借鉴按需显示、忙态与重试。Aleph 使用现有原生宿主事件。 / Adopt conditional visibility, busy feedback, and retry. Use Aleph host events. |

## 方案 / Approaches

用户选择点击后先确认，在同一确认框提醒未保存的修改，并选择用文字示意布局。其余交互与技术细节是设计建议。

The user chose confirmation before download, an unsaved changes warning in that dialog, and text sketches. The remaining choices are proposals.

| 方案 / Option | 取舍 / Trade-off |
| --- | --- |
| 先确认再更新，已选 / Confirm first, selected | 用户看到目标版本与重启影响，取消不下载。多一次点击可避免误触中断工作。 / One extra click lets users review the version and restart before any download. |
| 点击即安装 / Install immediately | 操作短，短标签无法说明自动重启。 / Fewer clicks, but the short label does not convey the restart. |
| 下载后确认 / Confirm after download | 用户可推迟重启，需要维护暂存包的有效期和清理。 / Users can defer restart. The host must manage staged files and expiry. |

## 用户体验 / Interaction

```text
宽栏 · Wide                窄栏 · Compact         确认 · Confirmation
[ 更新 ]  [Update]         [ ↑ ]                  更新到 Aleph {version}？
● 已连接   2 个会话运行中    [ ● ]                  校验通过后将安装并重启 Aleph。
[ 对话                ⌄ ]   [ ⚙ ]                  未保存的更改可能会丢失。
                                                 [取消]  [更新并重启]
```

示意中的中英文代表同一按钮。宽栏仅在有新版时，在连接状态上方左对齐显示 **更新** 或 **Update**，使用 [Shell](../../../interfaces/panel/shell/Shell.tsx) 的 `chinese()`。不拼接版本，不挤占会话计数。窄栏优先保留文字，只有放不下时使用带同语言可访问名称的更新图标。侧栏收起和阅读模式不强制展开，展开恢复最新状态。没有新版时不留空行。

The sketch shows alternate labels for one action. Place it above connection status in [ChatSidebar](../../../interfaces/panel/shell/ChatSidebar.tsx) and [Sidebar](../../../interfaces/panel/shell/Sidebar.tsx). Use the current Panel language. Keep the session count separate. In compact mode use a labelled icon only when the text cannot fit. Preserve the collapsed and reader layouts. Reserve no space when hidden.

点击打开共享 `PanelDialog`。显示目标版本、重启影响和未保存更改提醒。更新不触发设置页的离开保护，不主动清空草稿。取消、下载失败或安装失败时保持当前编辑状态。取消或关闭不执行安装，焦点回到仍存在的入口。确认后显示 **更新中…**，禁止重复提交。安装失败时显示本地化的失败提示和重试入口，重试仍需确认。语言切换即时更新按钮、对话框和无障碍名称。按旧约保留托盘检查与系统通知的原生安装动作，确认要求适用于新 Panel 入口。

Open a shared dialog with **Update to Aleph {version}?**, **Aleph will install the verified update and restart. You may lose unsaved changes.**, **Cancel**, and **Update and restart**. Keep edits intact on cancellation or failure. Do not run the settings navigation guard. Return focus on dismissal when possible. Disable repeat submission while **Updating…**. Show a localized failure and offer **Retry** with confirmation. Reflect language changes immediately. Preserve the existing tray check and native notification action. Confirmation applies to the new Panel action.

## 状态和边界 / State and boundaries

- [桌面宿主](../../../desktop/nsh-shell/src/app.rs) 继续持有 `Available`。用单一 Rust 枚举表达无可用包、可安装、安装中、安装失败。后三态持有同一目标包。首次检查和周期沿用 `next_check_delay`，手动和自动检查共享一个进行中的请求。安装时忽略新的检查及重复安装。成功检查为空时清除旧包，检查失败不生成新包。 / The host owns the package. Model idle, offered, installing, and failed in Rust. Share one active check across tray and timer. Clear the offer on a successful empty result. Keep the last verified offer on check errors. Skip checks during installation.
- 复用 [原生桥](../../../desktop/nsh-shell/src/panel_host.rs) 的初始快照、变更事件和请求模式。只传状态、版本和用于识别当前候选的编号。确认请求回传所见编号。宿主在同一次状态转换中匹配候选并开始安装。过期确认关闭并重新展示新候选。只允许当前可安装通知触发安装，避免最新、错误或进度通知误用旧候选。 / Use the native host bridge for a snapshot, change events, and confirmation. Bind confirmation to the offered revision. Reject stale requests and refresh the UI. Only an actionable offer notification can start installation.
- `Updates` 和 `Switch` 留在窗口线程。桥接层通过只读状态快照和命令通道连接窗口线程。Panel 不提供下载地址、文件路径或可执行命令。宿主为状态变化递增编号，同版本重复检查保留未变候选的编号。 / Keep `Updates` and `Switch` on the window thread. Pass read-only snapshots and commands across threads. The Panel supplies no URL, file path, or executable command. Increment the revision on change. Preserve it when the same offer is unchanged.
- 在 `Shell` 订阅一次，先订阅后读取，忽略迟到快照并在卸载时取消订阅。两种侧栏只渲染同一状态。宿主不可用、开发包、只读安装及浏览器隐藏入口。无此功能的旧宿主保持静默。 / Subscribe once in the shell before reading, discard stale responses, and dispose on unmount. Both sidebars share state. Hide the control on unsupported hosts, development builds, read-only installs, and the Web.
- 桌面连接 Remote 时仅更新本机应用。保留 `install_plan` 的服务归属和失败恢复。安装动作属于原生桌面包，使用本地宿主桥。Core 仍管理应用授权与独立的 `gateway:network` 能力。禁止通过 Gateway 或第三方页签请求桌面安装。 / Remote desktop sessions update the local app only. Preserve service ownership and recovery. Keep installation local to the host. Core retains authorization and network capability ownership. Expose no desktop installation RPC to Gateway or extension tabs.

## 验收与范围 / Acceptance and scope

1. 用可控更新源验证无新版、换版、撤回、检查失败、重复确认、安装失败后重试、迟到事件和重挂载。取消与过期确认触发零次下载，连续确认只启动一次安装。验证设置草稿在取消和下载失败后仍存在。 / Verify that settings drafts survive cancellation and failed downloads. Test empty, replaced, and withdrawn offers, errors, stale replies, remounts, and retries. Cancelled or stale requests cause zero downloads. Repeated confirmation starts one install.
2. 运行 `nsh test interfaces/panel`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs` 及宿主相关测试。检查原生中英文、窄宽布局、键盘焦点、切换设置和运行会话计数。以隔离测试包或替身验证安装，不替换用户应用。 / Run Panel and host tests. Inspect both languages, layout widths, keyboard focus, settings, and session counts. Exercise installation with an isolated package or test double. Leave the user's app intact.
3. 同一 Core 先在网络关闭时从 Desktop IPC 启动，再启用独立 Gateway 并发接入 Web，关闭网络后 IPC 仍可操作。核对浏览器无本机安装入口。 / Start with Desktop IPC and networking off. Add a concurrent Gateway Web client, then disable networking. Verify continued IPC operation and no browser installer.
4. 以 `73d303f437` 为基线比较相同负载下主内容尺寸、空闲检查次数、交互耗时与同范围生产代码行数。新入口单列耗时。记录样本、范围、错误及局限。100 倍提速和减半为待验证目标。同步校对 [功能定位](../../reference/FEATURE_LOCATOR.md) 与 [桌面文档](../../reference/DESKTOP_SHELL.md)。 / Compare main pane bounds, idle checks, interaction times, and production lines against the same scope and workload. Measure the new action separately. Report samples, ranges, errors, and limitations. Treat 100× speed and half the code as unverified targets. Refresh both references.

实现者决定桥消息命名、布局阈值和测试替身。范围不含旧 Tauri 包回移、远程 Core 升级、更新源变更或新增后台下载。

The builder chooses bridge names, layout thresholds, and test doubles. Backports, remote Core upgrades, feed changes, and automatic downloads are out of scope.
