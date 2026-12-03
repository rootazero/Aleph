# Aleph 的 NSH Linux 回补 / Aleph's NSH Linux backport

来源 / Source: `nsh-platform-linux` `0.8.0`, crates.io SHA-256 `d658a379dfa454bc599a261cc84dd3ee6f3df9f4c8c1efc5c79c55cff1899d45`, [`v0.8.0`](https://github.com/longbridge/nsh/tree/v0.8.0/crates/nsh-platform-linux).

`src/app.rs` 将 [NSH #3528](https://github.com/longbridge/nsh/pull/3528) 的 inline root 修复应用于 Linux 嵌入式 AppView。0.7.2 发布版的 GTK 探针产生两个窗口，加入修复后同一 bundle 只产生一个窗口，host callback 在两次运行中都成功。 / This Linux adaptation applies the inline-root fix to embedded AppViews. On 0.7.2 the same JS bundle called its host in both runs, with two published-build windows and one patched-build window.

升级到包含 Linux 修复的 NSH 正式版本并复验嵌入后，移除 Cargo patch 和这一份源码。 / Remove the override and this directory when a released NSH version includes the Linux fix and passes the embedding check.
