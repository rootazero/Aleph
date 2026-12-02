# S6 Trace 旧书签 / Legacy Trace bookmark

2026-12-01 · 候选入口 / Staged entry

启用 `ALEPH_PANEL_PREVIEW_BOOKMARKS` 后，隔离 Gateway 将无查询参数的 `/dashboard/trace` 以 307 和 `Cache-Control: no-store` 转到 `/v1/panel/#/dashboard/trace`。候选浏览器从原书签进入，operator 在真实 Chat 执行期间收到本运行的 Trace 事件，随后读取六条已持久化的回放记录并操作进度滑块。刷新和浏览器历史可重新打开 Trace。另配对的 member 收不到该运行的事件，且回放请求返回 `-32000`。

With preview bookmarks enabled, the isolated Gateway redirected queryless `/dashboard/trace` to `/v1/panel/#/dashboard/trace` with 307 and `Cache-Control: no-store`. From the original bookmark, an operator observed live Trace events from a real Chat run, loaded its six stored replay entries and scrubbed through them. Reload and browser history reopened Trace. A separately paired member received no events from the run and received `-32000` for its replay request.

对照 Gateway 来自书签加入前的 Heartbeat 管理构建。相同探针停在旧 URL，按预期退出 1。候选四组浏览器均退出 0，Core 均正常停止。候选 Gateway SHA-256 为 `03b3c99b093bcaee4a422db0394d1ae6ed199aebbe3855cdac6cf5acf2e68adf`，Web index SHA-256 为 `d7d6a4a97f4d8f34c7f30fade49970c42d9c03f99ca8f8efd02ec39cfeb59a8d`。

The same probe stayed on the old URL against the pre-bookmark Heartbeat management build and exited 1 as expected. Each candidate browser run exited 0 and its Core process stopped cleanly. The Gateway executable and Web index digests identify the tested pair.

同一发行构建的十二次 TLS HTTP 请求另行核验关闭预览时的旧入口，以及开启预览时查询、末尾斜杠和额外子路径仍返回旧页面。/ Twelve additional TLS requests on the same release build verified the legacy response with preview disabled and the legacy responses for query strings, a trailing slash and an additional path suffix with preview enabled. Report SHA-256 `ce226aa7728194ecaa83a70a34666f4edc6472c89877a3d18a6f0e31422bbfca`.

| TLS | Viewport | Report SHA-256 |
| --- | ---: | --- |
| Core TLS | 390 | `20f6858791352f0367b8891ab074c7007db4cef6a7c2419a5e798e98ad210da2` |
| Core TLS | 1100 | `34eb55bae31024c21e93be5ccfe946729a04453adba1829a9a433c93b31bbcdb` |
| 可信反代 / Trusted proxy | 390 | `32ec11e8f7994606fdfca77257baaf3bf1ae306ac35dc62f41f9dd054eb0ca17` |
| 可信反代 / Trusted proxy | 1100 | `f2741c783debe669df57da95c1e875383740cc8d88425f47c08703f6a0e86c1c` |
