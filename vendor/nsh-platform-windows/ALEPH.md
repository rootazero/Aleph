# Aleph 的 NSH Windows 补丁

基于 [nsh-platform-windows 0.11.0](https://crates.io/crates/nsh-platform-windows/0.11.0)，发布包 SHA-256 为 `1aee8da78da814e4e4c302709c1fa8004aff486861c35dc3ef38de46c1298855`。嵌入式 AppView 的 `src/app.rs` 已使用官方实现。

- [组件上下文](src/native.rs)向 [Panel 宿主](../../desktop/nsh-shell/src/panel_surface/windows.rs)提供 `initial_parent_window` 和 `dispatch_to_ui`，分别用于创建子窗口和在界面线程更新字体缩放。
- [标题栏](src/chrome.rs)与 [窗口](src/window.rs)、[渲染](src/render.rs)、[宿主属性](src/shell.rs)共同处理嵌入区域内的拖动、按钮命中和重绘。回归测试为 `embedded_hit_code_respects_host_title_bar_and_actions` 和 `caption_button_damage_covers_old_and_new_bounds`。
- [会话可见性](src/presence.rs)按[当前会话的显示通知](https://learn.microsoft.com/en-us/windows/win32/power/power-setting-guids) `GUID_SESSION_DISPLAY_STATUS` 注册并过滤事件。远程桌面亮屏时，本机控制台熄屏不会把工作区切到后台。上游按会话处理显示状态后，在 Windows 复核控制台与远程会话显示状态不一致、锁定和断开重连，再移除这项补丁。
- [单行输入](src/text_input.rs)仅在没有修饰键和输入法预编辑时上报 `ArrowDown`，供[列表过滤框](../../interfaces/panel/shell/ListFilter.tsx)将焦点移至首条结果。

升级时与官方发布包的 `src` 逐文件比较。在 Windows 上验证嵌入窗口、字体缩放、窗口拖动和按钮、搜索框方向键与中文选词。上游覆盖后移除对应差异。全部通过后，同步删除根清单和 [桌面配置](../../desktop/nsh-shell/.cargo/config.toml) 的 Windows 覆盖及此目录。
