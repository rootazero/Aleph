# S6 候选手机 Telecom 审批 / Candidate Phone Telecom Approvals

NSH 候选在手机 Alerts 内使用 Core 已有的 `telecom.approval.pending`、`review` 和 `resolve`。三种调用沿用 Core 的 operator 策略，审批操作绑定到完整复核正文和审批阶段。面板离开 Alerts 或连接失效时停止轮询。 / The compact NSH Alerts view uses the existing Core pending, review and resolve methods with their operator policy. A decision is tied to the full reviewed body and approval stage. Polling stops when Alerts unmounts or the connection is invalidated.

`just panel-tsx-test` 的 179 项 Panel 测试全过。新增测试通过夹具审批记录验证成员动作前必须读取完整正文，以及提交给 Core 的 ID、阶段和完整正文。`just panel-tsx-web` 和 Core release 构建均退出 `0`。 / All 179 Panel tests passed. The new fixture test verifies that a decision requires the complete review and sends its ID, stage and full body to Core. The NSH Web bundle and Core release build also exited `0`.

| 材料 / Artifact | SHA-256 |
| --- | --- |
| `aleph-server` | `95229f83bdc985297bf82b4d240c25917595a190213e126fe256c176385a761f` |
| `app.539889083a.js` | `472f15e3ce54a6006ea1456a176798d709e9eb5acb7358ffae4a78059d5746b9` |
| `nsh.09174f7d42.wasm` | `09174f7d42a1cfefc3340151b700229a4c9608ef0fdf852e60c8d5e2d6407a89` |
| 390 px 原生 TLS / Native TLS report | `8db9a2f65ee9b64991d18c0151bf30a4df4f5712ce3d48ad1ae211643ad4543a` |
| 390 px 受信反代 TLS / Trusted-proxy TLS report | `aefa28d07f7232fba36ad129892babbc021970a84c336777cdb4facf2e4eebab` |
| 1100 px 原生 TLS / Native TLS report | `d7d6e3146f523b95acea12588931c4df4fb1046e017aa906e508278ae9e4114c` |
| 1100 px 受信反代 TLS / Trusted-proxy TLS report | `56619ccd16f004b47007b37e1367e20861efbbd57382085af1e17903a0245589` |

真实 Chromium 通过同源 `/v1/session` 配对得到 operator 和 member 两个浏览器身份，通过 `/v1/ws` 检查实际 Core 返回。390 px 下，打开 Alerts 后 operator 两次读到空列表，同一文档关闭 Alerts 后轮询计数在 4.5 秒内保持为 2。member 收到一次 `-32000` 后停止轮询。两个 TLS 路径的 1100 px 仪表盘均观察到零条轮询。 / Chromium paired operator and member contexts through same-origin `/v1/session` and inspected actual Core replies on `/v1/ws`. At 390 px, the operator received two empty pending lists with Alerts open. After closing Alerts within the same document, the count stayed at two for 4.5 seconds. The member received one `-32000`, then polling stopped. Both 1100 px TLS paths showed zero Telecom polls in the default view.

真实浏览器覆盖空列表和成员拒绝。已填充的 Telecom 请求及最终效果、系统告警未读与关闭仍需验收。 / The live browser proof covers the empty list and member denial. A populated Telecom request through its final effect, plus unread and dismissed system alerts, still need verification.
