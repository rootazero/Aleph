# NSH 会话 Context 验收 / Chat Context verification

旧 Leptos [Context 入口](../../../interfaces/webchat/src/platform/wide/views/chat/context_vial/mod.rs) 与 NSH [Context 面板](../../../interfaces/panel/modules/chat/ContextSheet.tsx) 读取同一 `context.breakdown`，并复用共享 Rust 计量投影。Core 按已有会话可见性规则返回数据。/ The Leptos and NSH Context views call the same `context.breakdown` method and share the Rust projection. Core applies the existing session visibility rules.

在隔离 Gateway 上使用 `qa/nsh_s2_shell/run.py --web-only --chat-model`，通过 Chromium 390 × 844 的 Gateway 直连 TLS 和受信 TLS 反代各跑一次。测试先通过可见 Chat 完成一次实际 Core 模型请求，再打开和刷新 Context。两次读取均指向同一会话。页面显示第 1 轮、实际发送的 System Prompt 21,800 字节与工具 schema 172,437 字节，测试依据每次真实 Core 响应计算预期。打开前无读取，开始新会话后旧面板和计量消失，读取总数仍为 2。/ Each browser run used an isolated Gateway and a completed turn from the fixture provider. The test checked both read requests, matched rendered counts to Core, and verified that starting a new conversation removed the earlier measurement without another read.

- Core SHA-256 `ebf277048c520fb0048fdf876590e9fc01034d6fb17e42e4e8d1b706933221e8`，Web 入口 / entry SHA-256 `08bdfe72e7bfbdb9a5e2beb37ca189a46518fcb1cf99105db729013b4c1f3d11`。
- 直连 / Direct `/tmp/aleph-s5-chat-context-direct/web-report.json` · SHA-256 `82d50e8d7369b7c51f9a53f0d1e6b78e19b8d74c7151a3c4059e89acfcf5b313`。
- 反代 / Trusted proxy `/tmp/aleph-s5-chat-context-proxy/web-report.json` · SHA-256 `28edb3575bef30d498956cdc0cded1e83a327bda5098fe824c084226e3d491a6`。

本次为 Web 验收，原生包和旧 Context 仪表的呈现另行验证。/ Native packages and the legacy Context gauge remain separate verification items.
