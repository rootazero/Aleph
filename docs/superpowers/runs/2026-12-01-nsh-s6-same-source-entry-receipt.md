# S6 同源候选入口核验 / Same-source candidate entry verification

在本地 `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f` 构建 macOS arm64 release Core，使用 NSH 0.7.2 与 wasm-bindgen 0.2.129 生成的 Web 包。隔离 Gateway 显式启用 `panel_web_root` 并省略 `panel_web_dir`。Chromium 从同一个 origin 的正式 `/` 进入，分别覆盖原生 TLS 和受信 TLS 终止反代。

The arm64 macOS release Core was built from `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f`. It embedded the Web package built with NSH 0.7.2 and wasm-bindgen 0.2.129. The isolated Gateway enabled `panel_web_root` explicitly and omitted `panel_web_dir`. Chromium entered at `/` on the same origin, using native TLS and a trusted TLS-terminating proxy.

| 构建输入 / Build identity | SHA-256 |
|---|---|
| macOS Core before bundle sealing | `76d0aed32461558aae9809e87754f3764caac83ac9dccdfcf4c75aa258482e6f` |
| Web `index.html` | `7a071739126422a2e0d0236139114f7d2d1995d7568c1f0f5c1857e83cbb2597` |
| Web `nsh.b03aba5b23.wasm` | `b03aba5b2301500009136de32943224cf71e77b411f033700487949da6c75b88` |

八次浏览器场景均退出 `0`。根入口检查了 `307`、`Cache-Control: no-store`、片段与刷新、同源 `/v1/session` Cookie、连接 `/v1/ws`、Wasm 的 MIME 和字节，以及明确保留的旧资源。设备接续场景独立使用旧页面配对身份，验证自动兑换一次、已建立 Cookie 遇到另一身份兑换返回 `409` 并保留原主体，以及撤销后原凭据兑换返回 `401`、原 Cookie 回连被拒并重新显示配对。

All eight browser scenarios exited `0`. The root scenarios verified `307`, `Cache-Control: no-store`, fragments, reload, the same-origin `/v1/session` cookie and `/v1/ws` connection, Wasm MIME and bytes, and the explicitly retained legacy assets. The device scenarios paired on the legacy page independently. They verified one automatic exchange, a `409` from a conflicting exchange with the existing cookie subject preserved, and revocation followed by a `401` exchange, a refused reconnect with the previous cookie, and a pairing prompt.

| TLS / 视口 / Viewport | 根入口报告 / Root report SHA-256 | 旧设备报告 / Device handoff report SHA-256 |
|---|---|---|
| Native / 390 px | `1b081bd05eaef12e29d00b6451c1186b4c1bf5ca1caab7b8578bfb6c69fb12c2` | `1739e118a74ee27b767f51b0b0121a51e0e1b6edce72f6880146a9af402a8547` |
| Native / 1100 px | `d6fbc202424896edcedcc25ae83868769ddc6f7eb98b137e4c7018d4496c1c00` | `04d94089437be3ceb914073a2cc49e343f28f4efc6833169e9cc0bc041651665` |
| Proxy / 390 px | `402345f764633802c7ffa7b8a96c64fa6763afb1182e6dfad349e6f5eea156e4` | `90e73080d804755420c2ef1f34e9872cd47e7ceeba277f7e81475b0b39e777ba` |
| Proxy / 1100 px | `a6e037f56ebed6539197fd1a256ed5f5d0b4e6e64bce8313550de9eab4f911e9` | `e27a3a55f93c11e03ffd2d9f767b1f411cd407380169204a45d354705f6ef2f3` |

## 正式书签与兼容入口 / Formal bookmarks and compatibility entries

同一个 Core 和 Web 包又从正式根入口运行四组 Chromium。每组实际请求 16 条精确书签、32 条查询参数或尾斜杠变体和 10 条继续由 Leptos 提供的入口。16 条精确书签均以 `307` 和 `Cache-Control: no-store` 到达对应片段。变体和兼容入口均返回 `200`，加载旧 Panel。兼容入口包括 `/more`、`/more/alerts`、`/dashboard/overview`、`/settings/plugins`、`/chat`、`/projects`、`/extensions`、`/terminal`、`/viewer/browser` 和模块化 `/panel/...` 路径。业务读写和历史通过各切片回执单独验证。

Four additional Chromium runs used the formal root with the same Core and Web package. Each requested 16 exact bookmarks, 32 query or trailing-slash variants and 10 entries still served by Leptos. All exact bookmarks returned a `307` with `Cache-Control: no-store` and the expected fragment. Each variant and compatibility entry returned `200` and loaded the legacy Panel. Individual slice receipts cover business effects and browser history.

| TLS / 视口 / Viewport | 58 条请求报告 / Route report SHA-256 |
|---|---|
| Native / 390 px | `6adda03806226c3655dfd590d369b4e8a9be7c846d272cb6957526c7fd6e4a9d` |
| Native / 1100 px | `9606d4fe7345085eda5770841bd34f3abbd983f9cf20c80a0351bd4cb3cef50c` |
| Proxy / 390 px | `e38c054bb256733ed2c648c3c9b4a81e411e3c28e679486a226934f5f97c8a41` |
| Proxy / 1100 px | `fb2bb2e2b6c8106d93492e9e12134ce26c244ba9bd9b35204b710fbd01563c56` |

## 同源 macOS 归档和保留消费者 / Same-source macOS archive and retained consumers

macOS 归档从隔离目录启动，严格校验外层与嵌套签名。本机原生窗口通过随包 IPC 显示已连接的 Overview。菜单退出回收了随包 Core、监听与 socket。Viewer 在启用候选根入口的同一个 Core 上通过受信反代验证画面和绑定目标关闭。DOM 消费页加载包含 `a866918b6` 修复的模块化客户端，管理页使用随 Core 提供的旧资源。实际停用和移除各卸载一次，随后 4.5 秒停止读取，刷新无发布声明。首次复测夹具用了旧模块化 Wasm，只观察到初次快照。替换为正确构建后全程退出 `0`。

The isolated macOS archive passed deep, strict signature verification. The native window displayed the connected Overview through bundled IPC, and the quit menu reaped the bundled Core, listener and socket. Viewer verified frames and bound-target teardown through the trusted proxy on the same Core with the candidate root enabled. The DOM consumer used the modular client with the `a866918b6` fix, and the management page used the bundled legacy assets. Disabling and removing the plugin each unmounted it once, stopped reads for 4.5 seconds, and left no published declaration after reload. The first retry used an older modular Wasm and observed only the initial snapshot. The corrected run exited `0`.

| 证据 / Evidence | SHA-256 |
|---|---|
| macOS archive | `ef911952d4ebdc5446f0f84ba55cbda44041025d65743d50edba86c53c0fe54a` |
| macOS Core after bundle sealing | `a551b3e71525aa62bec6c3771e44167932d7356b3f30292224bc1b45de627e76` |
| macOS native report | `f8021628c9a187b0b6e88e2c0e27629ec6e080a8947fc491c30c31cb7fd0cb36` |
| Viewer lifecycle transcript | `54598a691b0a10fb0af0195d51bfa8e578aa33e7d4973f944466d73d799e522f` |
| Corrected DOM lifecycle report | `7a8b950cd8e2a4280e607cf7946bebfbde70040e176b6f398eea991e0d16ddab` |
| Corrected DOM snapshot transcript | `36efa5673a1c95e51e5cf00eb94a58f3bb7db665d9e0a510dd3cb5fcfa44f751` |

## 同源 macOS 开发签名升级与整包恢复 / Same-source macOS development update and whole-package restoration

开发清单对本回执的同源 macOS 归档签名。NSH 0.7.2 updater 验证清单签名、大小和完整归档摘要，然后从上一份开发 NSH 整包安装替换、恢复旧整包并逐字节核对原 Core。两个归档内部版本同为 `26.9.1`，隔离 updater 配置标为 `26.9.0` 以演练受支持的较低版本更新路径。

The development manifest signed the exact macOS archive above. The NSH 0.7.2 updater verified the signature, size and archive digest, replaced the previous development NSH installation, then restored its complete package and verified the original Core bytes. Both archives carry `26.9.1`. The isolated updater configuration used `26.9.0` to exercise the supported update from a lower version.

从替换与恢复目录提取的 Core 又分别验证真实 SQLite 会话和升级前已配对的 member。候选续写同一会话，上一份开发 NSH Core 原地降级仍读到两轮。恢复停机快照后旧轮次可读。升级、降级、再启动和快照恢复均保留原成员及设备凭据。两组夹具分别有 5 次和 6 次正常退出。

The Cores in the replacement and restored directories also verified a real SQLite conversation and a member paired before the update. The candidate continued the same conversation. The previous development NSH Core could read both turns after an in-place downgrade and the original turn after restoring the stopped snapshot. The original member and device credential survived upgrade, downgrade, restart and snapshot restoration. The fixtures recorded five and six clean exits respectively.

| 证据 / Evidence | SHA-256 |
|---|---|
| Previous macOS NSH archive | `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` |
| macOS manifest | `1456abe4abef782c2876ab67fab23a184d6459a3cbcc5a76c141b4574efb12ea` |
| macOS manifest signature | `38b1a0692e2a1693318c5836bc052358e5ebf0968daff8432019c510e1a1d25b` |
| Installed update and restoration transcript | `0a67e4f039b93c6c2acdc23b66bda6b214a968deac1131709e7788536d87aa1d` |
| SQLite conversation round trip | `4170542189d23630fd5d8256106b181f5327224fa70e72e64613083c81776feb` |
| Previously paired member round trip | `5a7e000afd5dc507045471eaa5c73de8954e258f41cbe1d5dc73bf39c4c541b6` |

这组证据对应显式启用的候选根入口。切换后的实装回退见 S6 计划。 / These results cover the explicitly enabled candidate root. Installed rollback after the default changes is tracked in the S6 plan.
