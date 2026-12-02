# S6 macOS 构建及候选 Web 回执 / macOS build and staged Web receipt

生产代码基线 `405fc47988aa3fda3f30a86bf134bb909683d47f`，macOS 27.2.1 arm64。Rust 1.99.1、NSH 0.7.2 (`0c29b5e`)、wasm-bindgen 0.2.129、Node 26.13.1、Chrome 158.0.8127.37。`just panel-tsx-test` 通过 173 项 NSH 和 46 项 Node 测试。`just panel-tsx-web`、`just panel-tsx-bundle` 及 `cargo build --locked --release` 的 Core 与 `--features tsx-panel` 宿主均成功。 / The recorded production source built successfully with the stated arm64 toolchain. The NSH and Node suites passed all 219 tests.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| `aleph-server` | `1ee641bfb703d017ff9d3d3fa9e03a3753e87b1258e33b731c2fd506b1b15794` |
| `aleph-nsh-shell` | `351bc069ba7f177b65ad672f6e2d01f13e10327c1539f45724294a4e82e7647a` |
| Web `index.html` | `8b2a671d0dd3641554e51113543d71afdd142a6b937e3727465435923bdcb710` |
| Web `nsh.f568807e32.wasm` | `f568807e32d5a4e70f66960e675183a45c3063e260022782dbf3177c6b2df897` |

`qa/nsh_s3_chat/run.py` 用独立 profile 和本机可见窗口通过 Desktop IPC 发送真实 Chat。Chromium 复查同一段历史、输入法组合期间暂缓发送、实时回复及 Gateway 重启后复配。`report.json` SHA-256 为 `62c4eebd99d3b06ade02731494ac752ce93bcf110129cd63ca48152a8b2f3370`。 / The isolated native Local fixture sent Chat over Desktop IPC. Chromium checked cross-surface history, composition hold, streaming and re-pairing after Gateway restart.

`qa/nsh_s2_shell/run.py --web-only --viewport-width <390|1100>` 分别通过 Gateway 直连 TLS 及 `--reverse-proxy` 可信 TLS 终止。真实浏览器从 `/v1/panel/` 验证配对、Overview 健康、会话与 Agent 数据、模块开启、布局恢复、Cookie 清除。四次均观察到页面运行时自行请求同源 `/v1/panel/nsh.f568807e32.wasm`，HTTP 200、`application/wasm`，魔数及版本正确，响应字节的 SHA-256 与上表产物一致。HTML 返回预期 CSP 和 `nosniff`。 / All four staged Web runs checked real pairing, rendering, restored layout, cookie loss and the browser's own same-origin Wasm response. The response matched the built artifact byte for byte.

| 浏览器起始视口 / Initial viewport | TLS | `web-report.json` SHA-256 |
| --- | --- | --- |
| 390 px | Gateway | `98f26872e8c2195aade82961d9f65bcc9f1a959375bbd3ff2d473e19e8014842` |
| 390 px | Trusted proxy | `72a4ec9c90bad08733aa0cff8ded578a7a82a285b0d43e8aaf2559053394120d` |
| 1100 px | Gateway | `da006138084cbf4507313f388576c9b908baf37532093cc229144e886b92232b` |
| 1100 px | Trusted proxy | `8df9f57e410e628c27d1cceea57254b0bee6c64265533b162eb6d995baa2a422` |

正式旧 URL 矩阵另行验收。macOS Remote 夹具的 `security add-trusted-cert` 超过等待时间，按 SHA-256 精确清理测试证书后复核已不存在。当前 macOS 原生 Remote 与签名安装升级门槛仍待验收。 / The formal URL matrix remains open. The native Remote run stopped at certificate trust approval and the test certificate was removed by fingerprint. Remote and signed install/upgrade still require evidence.

测试夹具现会在信任命令超时后检查并删除已导入的唯一测试证书。对证书先导入、确认再超时的路径注入测试，验证清理完成且原始超时继续报告。 / The runner now removes its uniquely named certificate if import took effect before trust approval timed out. A fault-injection run verified removal and propagation of the original timeout.

## Gateway Logs 复验 / Gateway Logs retest

最初两次 390 px 日志试跑在删除 Cookie 后仍通过旧页面关联的 socket 发出一条 `daemon.logs`。修正浏览器夹具，访问书签前先关闭旧文档及其连接。双 TLS 重跑均通过，实际断言 Warn 筛选、50 行限制、重载与未知片段、未配对零读取、换为成员身份后只发起一次读取并收到 Core `-32000`，页面不显示受限日志。 / The first two phone runs sent one extra request over the previous document's socket after cookie removal. The test now ends that document before opening the bookmark. Both TLS runs then verified filters, reload, unknown-fragment handling, zero reads before pairing and denial after switching to a member subject.

| TLS | `web-report.json` SHA-256 |
| --- | --- |
| Gateway | `51706e86c414fe23aa6b6e38671ee4c384de53dff2086bdd2da953221a5f379d` |
| Trusted proxy | `1c842a889f43d2e612cfbf029e65ef417a7ab9f0102de06f27138be408b9a01e` |

## macOS Local 附件 / macOS Local attachment

真实窗口内用 macOS Open 面板选择 `native-fixture.txt`，确认面板关闭且 Chat 草稿显示附件后发送。Core 归档在原生会话 `agent:main:main:s1` 中，26 字节逐字匹配，Core 正常退出。打开对话框的定位方式改为先进入夹具目录的列表视图，再验证关闭和草稿，以免把搜索框内的文件名当作附件。 / Selected the fixture with the macOS Open panel, verified that the panel closed and the draft displayed the attachment, then sent it. Core archived the exact 26 bytes under the native session and shut down cleanly. The fixture uses list view inside the fixture directory and separately checks the draft.

| 对象 / Object | SHA-256 |
| --- | --- |
| 夹具内容 / Fixture bytes | `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5` |
| Core · [预览书签构建 / Preview bookmark build](2026-11-30-nsh-s6-preview-bookmarks-receipt.md) | `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` |
| TSX Shell | `351bc069ba7f177b65ad672f6e2d01f13e10327c1539f45724294a4e82e7647a` |
| 验证日志 / Verification log | `46576d1ba77ca96e0407650f9848c290560d84e0b62650da250223ed129a2a03` |

## 富转录与重启 / Rich transcript and restart

同一套 Core、Shell 和 Web 资产完成原生 Chat 的实际 Write/Edit，并核对本地夹具文件的最终字节。Chromium 读回同一会话，在转录中验证 Markdown、Mermaid、diff、Context、读者关闭后焦点、IME Return、实时工具顺序和回到最新消息。重启 Gateway 并重新配对后，夹具校对同一会话 `agent:main:main:s1` 的 `chat.history` 请求，滚动取回早期原生消息，并核对浏览器发送只出现一次。 / The same Core, Shell and Web assets ran actual Write/Edit from native Chat and verified the changed file bytes. Chromium reopened that conversation and exercised rich transcript rendering, reader focus, IME Return and live tool ordering. After a Gateway restart and pairing, it checked the same session key at the RPC boundary, scrolled to the earlier native message and verified a single browser send.

早期复验停在视口外的原生行。更新后的夹具滚动真实转录视口，确认该行出现，再回到末尾核对消息和工具卡。`--rich` 复验退出 `0`。同时使用 `--continuity` 的早期试跑停在原生设置往返前的屏幕定位，该组合仍待复验。 / An earlier run waited on an offscreen native row. The updated fixture scrolls the real transcript into view and returns to the tail before checking the committed message and tool card. The `--rich` rerun exited `0`. The earlier combined `--rich --continuity` attempt stopped at native screen detection before opening Settings, so that combination remains open.

| 对象 / Object | SHA-256 |
| --- | --- |
| `web-report.json` | `ec2709459f3e83cf7713b9aeb6d593baea707a9f7e9384ed8a8af06dd7f1d846` |
| 原生与浏览器运行日志 / Native and browser run log | `0d532efb97d6e0bdc58cd090b3add4772486dbc2eb248367421f1fc30a32079a` |

## 390 px 会话文件 / Conversation files at 390 px

在同一 `34dd0f37` Core 上，经可信 TLS 终止代理用 Chromium 实测附件提交、供应商收到 PNG，以及原会话里的四条文件记录。真实文件界面渲染 Markdown、PNG、JPEG 预览，文本下载与夹具 47 字节一致。缺少配对、未知或不可见资源和错误来源的请求分别被拒绝，另一个已配对成员读取原文件得到 404。浏览器测试与 Core 退出 `0`，代理由夹具发送 `SIGTERM` 结束（`-15`）。 / Chromium on the same Core exercised real attachment submission and PNG delivery to the fixture provider over the trusted TLS-terminating proxy. The conversation file view displayed four rows, rendered Markdown, PNG and JPEG previews, and downloaded the exact 47 fixture bytes. The route denied unpaired, missing or inaccessible, and wrong-origin requests. A separately paired member received 404 for the owner's file. The browser check and Core exited `0`. The fixture stopped the proxy with `SIGTERM` (`-15`).

| 对象 / Object | SHA-256 |
| --- | --- |
| `report.json` | `411bec8904c9177fa64809f75990138fb9d458086502cf003a8d841fc5cd598c` |
| `web-report.json` | `c85547df73f10a6f6d8aa9ebff67dc547236220768ee3082005618d00693064d` |

## 390 px 项目工作区与会话历史 / Project workspace and session history at 390 px

Chromium 对候选 `/v1/panel/` 分别通过 Gateway 原生 TLS 和可信终止代理运行项目与会话夹具。四个用例退出 0，Core SHA-256 均为 `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955`。[构建来源 / Build provenance](2026-11-30-nsh-s6-preview-bookmarks-receipt.md)

Chromium ran both project and session fixtures against the candidate `/v1/panel/` over native Gateway TLS and a trusted TLS-terminating proxy. All four checks exited 0 against the Core identified above.

- 项目用例从 390 px 启动，在实际目录树打开 `docs/sample.txt`，报告包含五次限定在该工作区的读取。 / The project case started at 390 px, opened `docs/sample.txt` from the rendered directory tree, and recorded five reads scoped to the workspace.
- 会话用例从 1100 px 启动后切到 390 px，验证可见的 21 个会话（含一个归档）、归档转录预览、日期过滤、实际文本搜索和所选历史会话的工具输出预览。 / The session case started at 1100 px and switched to 390 px for the checks. It verified 21 visible sessions including one archived session, the archived transcript, date filtering, text search and the selected historical session's tool output preview.
- 证据范围为浏览器候选入口。旧 URL 映射、原生目录绑定及正式包仍有独立门槛。 / The evidence covers the browser candidate. Legacy URL mapping, native directory bindings and release packages have separate gates.

| 用例 / Case | `web-report.json` SHA-256 | Run log SHA-256 |
| --- | --- | --- |
| Project · native TLS | `5681b55c0239522741bb69a70290c69cfb16360364525e25043092c8c09d602a` | `ba796aae08b7d5b261a0a1e06f33e64cfce0ff022b2f6a9793e7b8679a065650` |
| Project · proxy TLS | `2d0729e699f8411265b1b39c5048cd7603fba7864fd97e7b1fb9581e8b726a1c` | `53d682bb44dd07a28d8f1615c593c7e07f9aff5b76a11c7e6f452d4fbed01115` |
| Session · native TLS | `8107b2093308d67340216be44904576f422c0ecc55cdcf1ad575c9e344b75397` | `ba796aae08b7d5b261a0a1e06f33e64cfce0ff022b2f6a9793e7b8679a065650` |
| Session · proxy TLS | `1e0dd585c56358bc4059e5ce901be772848f72544cf4302a4a04492f5aa5a6c7` | `53d682bb44dd07a28d8f1615c593c7e07f9aff5b76a11c7e6f452d4fbed01115` |

## macOS Local 会话连续性 / macOS Local session continuity

独立 `qa/nsh_s3_chat/run.py --continuity` 以同节 Core、原生 Shell `351bc069ba7f177b65ad672f6e2d01f13e10327c1539f45724294a4e82e7647a` 和 Web `index.html` `8b2a671d0dd3641554e51113543d71afdd142a6b937e3727465435923bdcb710` 运行。原生 Chat 进入 Settings 后返回并读到原消息，从同一会话加载更早历史时保留滚动锚点，继续到达最早夹具标记。Chromium 在 Gateway 重启和重新配对后恢复 `agent:main:main:s1`。独立用例和 Core 退出 0，夹具按设计终止原生 Shell 进程。

A separate `qa/nsh_s3_chat/run.py --continuity` used the exact Core, native shell and Web index identified above. Native Chat returned from Settings to the original message. Loading earlier history in the same conversation kept the scroll anchor and reached the oldest fixture row. After a Gateway restart and re-pairing, Chromium restored `agent:main:main:s1`. The case and Core exited 0. The fixture terminated each native shell process as part of cleanup.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Native and Gateway report | `326a5500f6d51b95ce4eb21b5a239928ff0d83f4e4802f39e42d40de0d83956c` |
| Browser report | `6a679469c73ced9abe812eaf0fdd8039c89db418eab9f218a610f01dba31aed1` |
| Run log | `180c603b797cddf1aa5c98722f55c7bebc3edcebda17fb25a515a57529bec066` |

## macOS 图片预览 / macOS image preview

macOS arm64 Local 的系统选取框分别打开了 236 字节 PNG 和 780 字节 JPEG。Core 为每个会话归档了一份原图。打开预览后，将窗口截图转换至 sRGB，分别核对原图两块色带，再返回列表和输入框。首次 JPEG 测试因窗口未在前台中止，独立重跑通过。两个通过的夹具均报告 Gateway 退出 0。 / Both fixtures selected an image in the system picker, verified a byte-identical Core archive and matched both decoded color bands in the native preview. Both returned to the file list and composer. The first JPEG run stopped at the window foreground check. A fresh run passed.

| SHA-256 | PNG | JPEG |
|---|---|---|
| Archived image | `61b8162175e29beeefc3f5f323c6d61ced86adc8dd82f4829d156f108f82e52a` | `239eed05961d4d537d6f4544ffbc8f100dc2c9a6853d73d9ed150f09760c83ed` |
| Report | `4dd759171687f64f7217de7ec8ea907dd6c971983566650634f81abe10241328` | `723281698626236ffa1ea1b099ac77c649a87136264bf10d0e5881b9124d8b89` |
| Preview screenshot | `05992bbea14d139ae4aa53a64c1e6de037ca5b81cd267f4f5dfb219c24512dc9` | `a517266e8e38d52db95f36b5012735f241e4688f378e056cc4cdf9ecf5cece72` |

Core SHA-256 `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` · TSX host SHA-256 `351bc069ba7f177b65ad672f6e2d01f13e10327c1539f45724294a4e82e7647a`.

## macOS 会话文件预览 / macOS conversation file preview

macOS arm64 原生 Local 窗口从系统文件选择器发送 `native-fixture.txt`。Core 在 `agent:main:main:s1` 归档 26 字节，SHA-256 `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5`。在同一窗口打开 Files → Preview 后，Vision 读回 `NSH desktop attachment QA`。返回文件列表、关闭面板后，输入框重新可见。 / Native Local Chat sent the file through the system picker. The fixture verified its exact Core archive, read the displayed text in the preview, returned to the list and closed it to the composer. The clean run exited 0.

| 对象 / Evidence | SHA-256 |
|---|---|
| Core (`c95edce7b` Settings router) | `e390caab243c21c67e302893106286c33dcbccb1278943838e22f938755f8d8b` |
| Native TSX shell | `351bc069ba7f177b65ad672f6e2d01f13e10327c1539f45724294a4e82e7647a` |
| `report.json` | `003f23e383122c3475838d6ae9de2550c2a5b383328d193e81c36b19630fab99` |
| `desktop-file-content.png` | `18730f18e45c9495719729f1e008fb6eda48f06a9bff5791a81625c55bd38123` |
| `desktop-file-composer.png` | `2d0c884f2a9ec457bc6740eda9f9a927dbb338c858b37047939a979a3665b88d` |
| `run.log` | `3694422b5e8bb06b5aa1768dc1f3043dfde9a9d48e87f9d20bea7775decbeef9` |
