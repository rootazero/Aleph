# NSH 频道、安全与书签迁移回执 / NSH channels, security and bookmark receipt

2026-12-02

源构建使用 `plugins=b35ad47fe8eec3196b2dee70e51eadeacf3a620c`、`skills=6c90f1b707378788e62db94ee00732f7b7feaa37`、NSH 0.7.2 和 wasm-bindgen 0.2.129。实测运行 Core SHA-256 `36a2f6483359cd396e876f8c1acf09e642ab1ce7b39f9116d1b8239976e4f5d3`。Chrome 连接真实 Gateway，分别直连原生 TLS 和经过受信代理访问，在 390 与 1100 CSS 像素宽度分别执行各项场景。

The build used `plugins=b35ad47fe8eec3196b2dee70e51eadeacf3a620c`, `skills=6c90f1b707378788e62db94ee00732f7b7feaa37`, NSH 0.7.2 and wasm-bindgen 0.2.129. Tested Core SHA-256 was `36a2f6483359cd396e876f8c1acf09e642ab1ce7b39f9116d1b8239976e4f5d3`. Chrome ran each scenario at widths of 390 and 1100 CSS pixels against a real Gateway over native TLS and through a trusted reverse proxy.

| 场景 / Scenario | 真实结果 / Observed result | 结果目录 / Result directory |
| --- | --- | --- |
| `--channels-settings` | 四次通过。创建、修改与删除 webhook 频道，重读配对清单。 / All four passed. Created, updated and deleted a webhook channel and read the pairing roster. | `retirement-cohort-r3.mwBtaa/channels-*` |
| `--security-settings` | 四次通过。六条入口切换，取消轮换，票据按角色兑换，成员仅能读取。 / All four passed. Six entry redirects, rotation cancellation, role-bound invite redemption and member read-only access. | `retirement-cohort-r4.QnqAPL/security-*` |
| `--bookmark-inventory` | 四次各 71 条通过。逐条核对 NSH 目标、真实 RPC 和重新打开，四次均无旧 Panel 资产请求。 / All 71 passed in each run. Checked NSH destinations, real RPCs and reopening, with zero legacy Panel asset requests across the four runs. | `retirement-cohort-r3.mwBtaa/inventory-native-*`, `retirement-cohort-r4.QnqAPL/inventory-proxy-*` |

四份 `inventory.json` 的 SHA-256 相同，均为 `29c1a56fd77d5226f462e1f5e9b529872f84d8256dd32a9337ee9b25641c808c`。频道与书签使用的 NSH Web Wasm SHA-256 为 `3906ef4066100ac9f302b73b7b8319506596399af670105dca08fc467b67e852`，安全场景为 `5be9067aba5d1eb473196644eefc77f81ccefb20149b9a2bb82f8b581c5075aa`。每次场景均校验实际浏览器与 Core 退出结果。

The four `inventory.json` files share SHA-256 `29c1a56fd77d5226f462e1f5e9b529872f84d8256dd32a9337ee9b25641c808c`. Web Wasm SHA-256 for channels and the bookmark inventory was `3906ef4066100ac9f302b73b7b8319506596399af670105dca08fc467b67e852`. The security scenario used `5be9067aba5d1eb473196644eefc77f81ccefb20149b9a2bb82f8b581c5075aa`. Each run checked the browser and Core exit results.

使用 `python3 qa/nsh_s2_shell/tls_query_handoff.py <core> <web-assets> <fresh-output> <native|proxy> <390|1100> --external-assets <scenario>` 重跑。独立运行使用独立 SQLite、浏览器配置与监听地址。精确书签清单由 `qa/nsh_s2_shell/bookmark_inventory.json` 提供。频道场景用本地 webhook 配置测试 Core 写入，Discord 上游集成和最终整包复验各有独立门禁。

Reproduce with `python3 qa/nsh_s2_shell/tls_query_handoff.py <core> <web-assets> <fresh-output> <native|proxy> <390|1100> --external-assets <scenario>`. Each run uses isolated SQLite, browser state and a listener. The exact routes are in `qa/nsh_s2_shell/bookmark_inventory.json`.

## Discord 管理检查 / Discord administration checks

候选 Core SHA-256 `385271c5e4b8720e551d481fc91290b954869e15536663af965658b145388227`。`--discord-settings` 的四次真实浏览器运行均通过。NSH 提交短令牌与未配置频道的请求，显示 Core 拒绝结果，且未加载旧 Panel 资产。无外部 Discord 凭据参与。公会和频道 ID 的十进制文本字段保留完整 64 位值，供使用 JavaScript 的 Panel 发回 Core。

Candidate Core SHA-256 `385271c5e4b8720e551d481fc91290b954869e15536663af965658b145388227`. All four real browser runs of `--discord-settings` passed. NSH sent the short-token and unconfigured-channel requests, displayed Core's denials and loaded zero legacy Panel assets. The scenarios used no upstream Discord credentials. Decimal text fields preserve full 64-bit guild and channel IDs across the JavaScript UI.

本地 `discord-canvas-live.G9F8f2/discord-*/report.json` 记录运行结果。 / The local `discord-canvas-live.G9F8f2/discord-*/report.json` files record the runs.
