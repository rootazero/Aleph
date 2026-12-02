# S6 宽屏 Chat 会话列表 / Wide Chat session list

2026-12-01 · 候选入口 / Staged entry

隔离 Gateway 启用候选书签，从旧 `/chat/history` 进入。1100 px 同时显示会话列表和 Chat 编辑区。列表读 Core `sessions.list`，显示当前成员自己的会话，排除其他成员会话。选择一行触发同一归属会话的 `chat.history`，并保持原地址。刷新列表及重新加载页面均从 Core 读回。390 px 仍从会话列表进入 Chat，浏览器后退、前进和刷新可恢复选择。两种布局的地址都不含会话键。

The isolated Gateway enabled preview bookmarks and opened the legacy `/chat/history` URL. At 1100 px, the session list and Chat composer appeared together. Core `sessions.list` returned the signed-in member’s conversation and excluded the other member’s conversation. Selecting a row called `chat.history` for the same scoped session without changing the address. Refresh and reload read back Core state. At 390 px, the list still opened Chat and Back, Forward and reload restored the selection. Neither layout put the session key in the URL.

此切片验收会话列表、选择及刷新。旧侧栏的搜索、团队筛选与会话管理继续按入口台账核对。 / This slice covers the list, selection and refresh. The ledger separately tracks the legacy sidebar’s search, team filtering and session management.

Core 使用 `1523b1c6c` 对应的 Heartbeat 管理构建，SHA-256 `956879df970b79723dc55e4dc3c5903845f3e93ee4d5ee988a97079166ca4c2a`。Web 包来自同一基线加会话列表切片，`index.html` SHA-256 `d7d6a4a97f4d8f34c7f30fade49970c42d9c03f99ca8f8efd02ec39cfeb59a8d`。四组浏览器退出码均为 0，Core 全部正常停止。

The Gateway binary was the Heartbeat management build at `1523b1c6c`. The Web bundle used the same base plus the session-list slice. All four browser scenarios exited 0 and all four Core processes stopped cleanly. The digests above identify the Gateway executable and Web index.

| TLS | Viewport | Report SHA-256 |
| --- | ---: | --- |
| Core TLS | 390 | `8dabafcfb721a9e5675ab51612612a0de6fa9a95e59616043f1a52477a9e7f08` |
| Core TLS | 1100 | `3b726ef7c90f705df133358f70f1e93aa25d884355d767489b2738223333b7d3` |
| 可信反代 / Trusted proxy | 390 | `0986ace32ab570e1db12f19e83628f27d9105586dc0b50fbcceab330391e799b` |
| 可信反代 / Trusted proxy | 1100 | `3554d7d2b0c289ff9ca354501a51883ec6f5c13ab41847556a14bbf630012489` |
