# Aleph 的 NSH Linux 补丁

基于 [nsh-platform-linux 0.12.0](https://crates.io/crates/nsh-platform-linux/0.12.0)，发布包 SHA-256 为 `c7c4597de1a01a82991e56091ae757d4009235ad15b0310bd797e7dee51a1934`。嵌入式 AppView 的 `src/app.rs` 已使用官方实现。

- [窗口按钮](src/window.rs)将隐藏标题栏中的 `ControlsBar` 内的 GTK `WindowControls` 设为从左至右，保证按钮位置跟随系统的 `gtk-decoration-layout`。回归测试为 `hidden_header_follows_system_layout`。
- [单行输入](src/text_input.rs)在没有修饰键和输入法预编辑时上报 `ArrowDown`。[列表过滤框](../../interfaces/panel/shell/ListFilter.tsx)由此将焦点交给首条结果。多行编辑和输入法选词保留原行为。

升级时与官方发布包的 `src` 逐文件比较。在 GTK 桌面验证系统按钮左右切换、搜索框方向键与中文选词。上游覆盖后移除对应差异。全部通过后，同步删除根清单和 [桌面配置](../../desktop/nsh-shell/.cargo/config.toml) 的 Linux 覆盖及此目录。
