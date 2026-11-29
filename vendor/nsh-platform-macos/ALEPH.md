# NSH macOS AppView 回补 / NSH macOS AppView backport

此目录使用 crates.io 发布的 `nsh-platform-macos` 0.7.2 源码和发布标签的 Apache 2.0 许可证。源包 SHA-256 为 `0b89b26abef9bbe6b4c436d0f095f70d83ed3e987c8ed64ecc8e87be8b8e1987`，上游提交为 `0c29b5e3351128f489fe53bfb167160801707191`。 / This directory uses the published `nsh-platform-macos` 0.7.2 sources and the Apache 2.0 license from the release tag. [Published crate](https://crates.io/crates/nsh-platform-macos/0.7.2)

`src/app.rs` 回补了 NSH PR #3528 的运行时改动，令嵌入式 `AppView` 把普通 JS 根节点挂进宿主窗口。独立启动和显式声明的窗口沿用上游行为。升级到含该修复的正式版后，删除此目录和根 `Cargo.toml` 对应覆盖。 / The runtime change from NSH PR #3528 mounts a plain JS root inline in an embedded `AppView`. Remove this directory and the root Cargo override after upgrading to a release containing the fix. [Upstream commit](https://github.com/longbridge/nsh/commit/a63b8670bc60864125c8992667ab5eef205d76b2)
