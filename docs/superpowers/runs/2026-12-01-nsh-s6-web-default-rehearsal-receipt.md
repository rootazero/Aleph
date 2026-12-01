# S6 Gateway Web 默认入口预演 / Gateway Web default rehearsal

在隔离工作树，以 `b5c09270d1247fca1d0cc63239a8a4593c503935` 和补丁 SHA-256 `e6a68063a9d28d07d6a8cc599a5a284ee98025b61ac5676bcd19bca545dfea50` 构建 `bundled-web-panel` Core。二进制 SHA-256 为 `af281168815c469414b5f1a28a8e847c86c14dfd0ccfc16a12b742d61b07c4a2`。继续使用同源候选 Web 包，Wasm SHA-256 为 `b03aba5b2301500009136de32943224cf71e77b411f033700487949da6c75b88`。

The isolated `bundled-web-panel` Core used `b5c09270d1247fca1d0cc63239a8a4593c503935` and patch SHA-256 `e6a68063a9d28d07d6a8cc599a5a284ee98025b61ac5676bcd19bca545dfea50`. The Core SHA-256 was `af281168815c469414b5f1a28a8e847c86c14dfd0ccfc16a12b742d61b07c4a2`. The embedded Web package reused the same-source candidate Wasm, SHA-256 `b03aba5b2301500009136de32943224cf71e77b411f033700487949da6c75b88`.

四组 Chromium 配置均省略 `panel_web_dir`、`panel_web_root` 与 `panel_web_preview_bookmarks`。从正式根路径和 Trace 精确书签得到 `307` 与 `Cache-Control: no-store`。实际页面通过同源票据兑换、Secure HttpOnly Strict Cookie、WebSocket 和 `application/wasm` 核验。Chat 片段随根重定向保留，刷新仍显示编辑区。旧兼容入口继续加载旧资源。

All four Chromium profiles omitted `panel_web_dir`, `panel_web_root` and `panel_web_preview_bookmarks`. The formal root and exact Trace bookmark returned `307` with `Cache-Control: no-store`. The loaded page verified same-origin ticket exchange, a Secure HttpOnly Strict cookie, WebSocket and `application/wasm`. The root redirect preserved the Chat fragment, and reload restored the composer. Compatibility entries continued to load their Leptos assets.

浏览器前进和后退在相同四种布局和 TLS 配置下复跑通过，返回候选首页后可前进到含 Chat 片段的页面。 / The same four viewport and TLS combinations also passed browser Back to the candidate home and Forward to the Chat fragment.

另两组显式将两个入口开关设为 `false`，根路径与 Trace 书签恢复旧 Panel，`/v1/panel/` 仍可经 HTTPS 显式进入。未启用原生 TLS 或受信代理的 loopback 对照继续服务旧 Panel。伪造转发头后的 `/v1/panel/` 命中旧路由回退，`POST /v1/session` 返回 `405`。七组实际进程与浏览器探针均通过。

Two controls explicitly set both switches to `false`. The root and Trace bookmark loaded Leptos, and direct `/v1/panel/` remained available over HTTPS. Plain loopback with native TLS and trusted proxy disabled still served Leptos. A forged forwarding header left `/v1/panel/` on the legacy fallback and `POST /v1/session` returned `405`. All seven process and browser probes passed.

| 场景 / Scenario | 报告 SHA-256 / Report SHA-256 |
| --- | --- |
| Defaults, native / 390 px | `1b081bd05eaef12e29d00b6451c1186b4c1bf5ca1caab7b8578bfb6c69fb12c2` |
| Defaults, native / 1100 px | `d6fbc202424896edcedcc25ae83868769ddc6f7eb98b137e4c7018d4496c1c00` |
| Defaults, proxy / 390 px | `402345f764633802c7ffa7b8a96c64fa6763afb1182e6dfad349e6f5eea156e4` |
| Defaults, proxy / 1100 px | `a6e037f56ebed6539197fd1a256ed5f5d0b4e6e64bce8313550de9eab4f911e9` |
| Back and Forward, native / 390 px | `ac7454d4c75466a645ac4774ee909be7b5af5690e02e6bf061d12d1632dc9858` |
| Back and Forward, native / 1100 px | `761d28bd83937117b531b2aebd239a00a5912d21b452f7a7ecaa55993aa6d1ea` |
| Back and Forward, proxy / 390 px | `105374dcb9e98e36612235440ae023172801c62ecb5e4944be53095f6271123b` |
| Back and Forward, proxy / 1100 px | `06511508fda20de4cadcfd86916c08cfeef6abdd90ffa3269898a35b3ec9d4a5` |
| Explicit rollback, native / 390 px | `30ad29e6d48aad89ba89c3afe645dd7cd8024c649ca333679b4ded56f6481590` |
| Explicit rollback, proxy / 1100 px | `a4b7581620f0640261e71ad7f0f774ca5a3940e6ad17ff196bc6932875987970` |
| Plain loopback and forged forwarding | `6f3e06a76b26b9a9d279a8ed1aca3fcfaf3a8612bfd689a15c5afd7f4d83def6` |

切换后的整包以 S6 计划中的安装、回退和消费者门槛为准。 / The S6 plan tracks installed rollback and consumer checks for the packages built after the default changes.
