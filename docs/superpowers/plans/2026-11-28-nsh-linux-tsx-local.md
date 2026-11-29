# Linux NSH TSX Local Chat / Linux native TSX Local Chat

**Goal:** 在 NSH 0.7.2 的 Linux 宿主中接入共享 TSX Panel，通过 Local IPC 验证 Chat。 / Mount the shared TSX Panel in the Linux host and verify Chat over Local IPC.

**Architecture:** Linux AppView 回补仅作用于嵌入实例。`panel_surface` 共用 bundle、单实例准入和字体参数校验。GTK 适配层负责组件和主循环，`panel_host` 继续持有 Local IPC。 / Patch embedded AppView only, share surface admission and bundle metadata, and use the existing IPC host from the GTK adapter.

## Tasks / 任务

- [x] 从 Cargo lock 校验发布包，回补且记录临时补丁的退出条件。对比 `AppView::load` 探针的真实 JS 回调和窗口数。 / Verify the crate archive, patch the embedded AppView context, and compare native window counts with the same JS callback.
- [x] 接入 `tsx-panel` 的 GTK 组件和字体主线程调度。继续由 `Handle` 处理连接、事件、关闭和本地授权。Linux 当前公布语音不可用，语音 RPC 入口按相同状态拒绝。 / Mount the GTK component, dispatch font changes to its main loop, and use the existing host for the connection. Report and enforce the current voice capability.
- [x] 在 macOS 复跑已支持的 TSX shell 测试。在 Ubuntu 使用锁定版本构建，再通过真实 Gateway IPC 验证一个原生 Aleph 窗口、Chat 发送、流式结果及关闭。 / Recheck the macOS TSX shell, build on Ubuntu, and verify one native window and real Local Chat with the Gateway.

[升级验证 / Upgrade evidence](../runs/2026-11-28-nsh-072-upgrade-receipt.md) · [Linux Chat 回执 / Linux Chat receipt](../runs/2026-11-28-nsh-linux-tsx-local-chat-receipt.md) · [迁移设计 / Migration design](../specs/2026-11-28-nsh-panel-full-migration-design.md)
