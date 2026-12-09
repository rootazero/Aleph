# 终端标签页布局 / Terminal tab layout

用户希望从左栏进入终端后，在同一标签下管理终端会话，并让主区完整显示终端。历史锚点 `4cc118298` 的 `interfaces/webchat/src/app.rs` 直接把 `TerminalView` 挂在主区。当前 NSH 的 `Shell` 为终端额外挂载了通用右工作区。

The user wants terminal sessions under the active Terminal tab and the terminal surface across the main pane. At `4cc118298`, `interfaces/webchat/src/app.rs` mounted `TerminalView` directly in the main pane. The current NSH `Shell` wraps Terminal in the generic right workspace.

## 方案 / Approaches

- 采用共享 NSH 导航和活动模块的侧栏挂载机制。在宽屏左栏的终端标签下显示会话操作，主区直接挂载当前 `Terminal`。紧凑布局在终端主区保留会话操作。此方案获用户确认。 / Reuse shared NSH navigation and active-module sidebar mounting. Put session controls under Terminal in wide layouts and mount the current `Terminal` directly in the main pane. Keep session controls inline in compact layouts. The user approved this approach.
- 复用历史 Webchat 的视图需要额外适配 Leptos 渲染与当前 NSH 的宿主、输入和状态生命周期。 / Reusing the historical Webchat view would require adapting Leptos rendering to the current NSH host, input, and lifecycle.

`PanelSdk`、`TerminalModel`、Gateway `pty.*`、Capability 生命周期与授权继续支撑当前终端。验证覆盖会话选择、原尺寸与输入路径、紧凑窗口可用性和切换路由后的返回。 / The current terminal continues to use `PanelSdk`, `TerminalModel`, Gateway `pty.*`, and Capability lifecycle and authorization. Verification covers session selection, the existing sizing and input paths, compact controls, and returning after navigation.
