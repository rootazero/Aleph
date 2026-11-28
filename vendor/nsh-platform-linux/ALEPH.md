# Aleph 的 NSH Linux 回补 / Aleph's NSH Linux backport

来源 / Source: `nsh-platform-linux` `0.7.2`, crates.io SHA-256 `5ca5a6543aafe1a497567a6dc1e300385389110e14c8cbaaf9e8f6ebc8f34446`, [`v0.7.2`](https://github.com/longbridge/nsh/tree/v0.7.2/crates/nsh-platform-linux).

`src/app.rs` 将 [NSH #3528](https://github.com/longbridge/nsh/pull/3528) 的 inline root 修复应用于 Linux 嵌入式 AppView。发布版的 GTK 探针产生两个窗口，加入修复后同一 bundle 只产生一个窗口，host callback 在两次运行中都成功。 / This Linux adaptation applies the inline-root fix to embedded AppViews. The same JS bundle called its host in both runs, with two published-build windows and one patched-build window.

升级到包含 Linux 修复的 NSH 正式版本并复验嵌入后，移除 Cargo patch 和这一份源码。 / Remove the override and this directory when a released NSH version includes the Linux fix and passes the embedding check.
