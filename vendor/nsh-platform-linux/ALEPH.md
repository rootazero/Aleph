# Aleph 的 NSH Linux 平台补丁

基于 crates.io 的 [`nsh-platform-linux` 0.11.0](https://github.com/longbridge/nsh/tree/02c8f4fbae450c705340178e1ce34e49a44961c8/crates/nsh-platform-linux)，发布包 SHA-256 为 `6dab20d8031ca495521818935f4657e7b1c5e681332c4c363a30a866a0880a9c`。

- `src/window.rs` 固定 GTK 窗口控件的排列方向，并测试隐藏标题栏时系统按钮布局的变化。
- `src/text_input.rs` 将单行输入框的无修饰下方向键传给结果列表。输入法选词期间由输入法处理。

升级时对照发布包复核这两个文件，并同步根清单和 `desktop/nsh-shell/.cargo/config.toml` 的平台覆盖设置。
