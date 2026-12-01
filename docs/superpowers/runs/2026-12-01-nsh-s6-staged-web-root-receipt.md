# S6 隔离 Web 根入口 / Staged Web root entry

日期 / Date: 2026-12-01. 隔离源码 / Isolated source: `cec5701ca` with the `panel_web_root` staging change. The release Core SHA-256 was `42b9add1353d362a9aa407093f92b195f00915d72b37550991ee174e6f39edcb`. The Chromium cases served the wide Chat Web bundle, with `nsh.wasm` SHA-256 `b756f5217dc743a23c544e1e9307ce917550397bc9e52eb9c6b38304345e4aa2`.

显式启用 `gateway.panel_web_root` 并安装候选索引后，隔离 Gateway 的无查询 `/` 通过同源 `307` 和 `Cache-Control: no-store` 进入 `/v1/panel/`，浏览器保留原片段。带查询根链接及 Terminal、Viewer、系统 Alerts 继续进入共享旧资源。 / With `gateway.panel_web_root` explicitly set and the candidate index installed, the query-free root responds with a same-origin `307` and `Cache-Control: no-store`, and the browser carries the original fragment. Root links with a query, Terminal, Viewer and system Alerts continue to use the shared legacy assets.

四组真实 Chromium 均验证同源配对、Secure Cookie、`/v1/ws` 上真实 `system.hello`、Wasm MIME 与字节、片段导航及刷新。默认切换和发行内嵌资产按独立变更验收。 / All four Chromium runs verified same-origin pairing, a Secure cookie, actual `system.hello` over `/v1/ws`, Wasm MIME and bytes, fragment navigation and reload. Default selection and bundled assets have separate acceptance.

| TLS / Width | Exit | Report SHA-256 |
| --- | ---: | --- |
| Native / 390 | 0 | `24ba3c5df5453f742189cfd1e58508de2e1bca31989ff2445578b84c372d75d4` |
| Native / 1100 | 0 | `3b2bc424dc8518a6933a4161f74d6968c8bff5e42d036b1eae8354e00008e4cb` |
| Trusted proxy / 390 | 0 | `6c0948614103fbdc8aa8f070a6d28a8ec18ef6a702e93ec19f632fda9862d462` |
| Trusted proxy / 1100 | 0 | `b5e19eca8c068aa827f40aed99174eb56b7fc375563b1bf4e09abec04af8aa79` |

本地实测资料由忽略目录指针 `formal-web-entry-dir` 标识。 / The ignored evidence directory is identified by `formal-web-entry-dir`.
