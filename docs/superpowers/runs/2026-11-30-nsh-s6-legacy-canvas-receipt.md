# S6 旧 Chat Canvas 验收 / S6 legacy Chat Canvas verification

在 macOS 上以隔离 Gateway 和 Chromium 1440 × 900 经原生 TLS 打开正式 Leptos `/chat`。桌面路径为打开工作区面板、选择 Artifacts、再选择 Canvas。旧 Canvas 由 [WorkspacePanel](../../../interfaces/webchat/src/components/workspace_panel.rs#L292) 挂载，Canvas 库从同一会话的 [CanvasView](../../../interfaces/webchat/src/platform/wide/views/canvas/mod.rs#L115) 打开。 / Chromium used the served Leptos `/chat` over native TLS. On the wide layout, the workspace panel exposed Canvas under Artifacts.

已配对 operator 由页面创建空画布，编辑标题，观察实际 `canvas.create` 和 `canvas.apply`。刷新后从库重新打开，第二条连接返回实际 `canvas.get`，界面显示原标题。另一个已配对 member 的 `canvas.list` 成功返回且过滤掉该私有画布，页面也无对应条目。浏览器和 Core 均退出 0。 / A paired operator created and renamed a canvas in the browser. After reload, the library reopened it on a second connection and rendered the saved title. A separately paired member received a successful filtered list without the private canvas. Browser and Core both exited 0.

Core 的 `canvas.list` 受可见性过滤，按 ID 打开与修改走各自的 key 检查。此轮验证的是 member 列表过滤。NSH 候选仍缺 Canvas 生命周期入口，候选原生会话文件保存也有独立缺口。 / Core filters `canvas.list` and applies key checks to specific-item reads and writes. This run exercised member list filtering. Candidate Canvas lifecycle and native conversation-file saving remain open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` |
| 嵌入 Leptos Wasm / Embedded Leptos Wasm | `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3` |
| `report.json` | `139d78cdc93817b413ec9a85e8587596f842d2563a1b1870fc58e0c423fc936c` |
| 浏览器和 Core 日志 / Browser and Core log | `8e30e97fe07cae46094c8a356070375124379baeb40ad24b5e3265c6b530a6ef` |
| Python fixture | `d08eec4b376bb2b17482fd0c26409ff1b88b7358813be9ee1efad539eb72b620` |
| Browser fixture | `a990832880ae4600cd1ce6f1bf391e4235a22f577d9b190655ee35327fbaa96f` |
