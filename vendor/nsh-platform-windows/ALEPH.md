# Aleph 的 NSH Windows 平台补丁

基于 crates.io 的 [`nsh-platform-windows` 0.11.0](https://github.com/longbridge/nsh/tree/02c8f4fbae450c705340178e1ce34e49a44961c8/crates/nsh-platform-windows)，发布包 SHA-256 为 `1aee8da78da814e4e4c302709c1fa8004aff486861c35dc3ef38de46c1298855`。

- `src/native.rs` 提供初始父窗口句柄和 UI 线程调度，供 `desktop/nsh-shell/src/panel_surface/windows.rs` 创建子窗口和调整字体缩放。
- `src/chrome.rs`、`src/render.rs`、`src/shell.rs`、`src/window.rs` 处理嵌入视图内的标题栏按钮绘制、命中测试和属性变化后的重绘。
- `src/text_input.rs` 在单行输入框转发无修饰下方向键，保留输入法选词行为。

升级时对照发布包复核上述文件，并同步根清单和 `desktop/nsh-shell/.cargo/config.toml` 的平台覆盖设置。
