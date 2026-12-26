# Aleph 的 NSH Linux 本地补丁

本目录基于 crates.io 发布的 [`nsh-platform-linux` 0.11.0](https://crates.io/crates/nsh-platform-linux/0.11.0)，对应[上游源码](https://github.com/longbridge/nsh/tree/02c8f4fbae450c705340178e1ce34e49a44961c8/crates/nsh-platform-linux)。发布包的 SHA-256 为 `6dab20d8031ca495521818935f4657e7b1c5e681332c4c363a30a866a0880a9c`。`Cargo.toml`、`Cargo.toml.orig` 和 `Cargo.lock` 均来自发布包，未复制 Cargo 缓存标记 `.cargo-ok`。

根工作区通过 `[patch.crates-io]` 使用此目录，保留以下改动。

- `src/text_input.rs` 在单行输入框中将单独按下的向下方向键上报为 `ArrowDown`，供结果列表接收焦点。输入法预编辑期间保留候选词导航。
- `src/window.rs` 在隐藏标题栏时将 GTK 系统窗口按钮的文字方向固定为从左到右。保留 `hidden_header_follows_system_layout` 测试，检查窗口打开时和运行中更改 `gtk-decoration-layout` 后按钮所在的一侧，测试结束后将该设置交还 GTK。
- 保留本地的 `LICENSE-APACHE`，以及 `README.md` 中对 Discord 邀请和 Scoop、mise 安装说明的删减。

上游已包含嵌入式 `AppView` 在当前视图内挂载普通 JS 根节点的修复和 `src/app.rs` 中的 `an_embedded_view_mounts_a_plain_js_root_inline` 测试。升级时应复验嵌入行为、方向键与输入法交互以及窗口按钮布局，确认上游覆盖本地行为后再移除工作区覆盖和本目录。
