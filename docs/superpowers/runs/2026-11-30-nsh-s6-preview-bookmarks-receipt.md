# S6 阶段书签兼容回执 / S6 staged bookmark compatibility receipt

## 范围 / Scope

隔离 Gateway 同时配置 `panel_web_dir` 和 `panel_web_preview_bookmarks = true` 时，查询为空的 `/dashboard/logs` 和 `/dashboard/memory` 在现有 Web v1 TLS 门槛内返回 307 和 `Cache-Control: no-store`。目标分别是 `/v1/panel/#/dashboard/logs` 和 `/v1/panel/#/memory?view=table`。带查询的这两个旧路径继续使用 Leptos 入口，沿用服务端查询脱敏。开关默认关闭。 / With an explicit Web asset directory and `panel_web_preview_bookmarks = true`, the isolated Gateway returns a non-cacheable 307 from the two query-free bookmarks through the existing Web v1 TLS gate. Query-bearing requests still use the Leptos entry and the server's query redaction. The preview flag defaults to false.

## 构建与真实浏览器 / Build and real browser

- macOS arm64 release Core 由 `9aafb660f` 的生产源码加本切片的 Rust 补丁生成。Rust 补丁 SHA-256 为 `5cdf2cf39cebea1e508288e53708fdef7e7390d1e90c87e66cdc15c0fad3d365`，Core 为 `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d`。 / The release Core was built from the production source at `9aafb660f` plus the recorded Rust patch in this slice.
- `preview_bookmarks_require_opt_in_and_keep_queries_on_legacy_entry` 单测通过，覆盖默认关闭、两个跳转、未匹配路径以及带 `bt` 或 `token` 查询的旧入口。测试日志 SHA-256 为 `4d9ca5512167d5e82512e51d31c63ef42683e20539cd4ce208280ff22200fb36`。 / The focused router test passed and covered the default, redirects, unmatched paths and legacy credential query routes.
- 同一测试二进制复跑 Web v1 与查询脱敏测试，共通过 16 项，另有 1 项被原测试标记为忽略。覆盖配置代理 TLS、浏览器配对用户绑定、成员作用域与 URL 查询剥离。完整日志 SHA-256 为 `7d983dff2d13d20eff45876fafde754e984e7889aa9cf60b58720d958f05353f`。 / The same test binary passed 16 Web v1 and query-redaction regressions, with one test already marked ignored. Cases include configured proxy TLS, browser pairing identity binding, member scope and query removal.
- 真实 Chrome 在 390 px 和 1100 px、原生 TLS 和可信 TLS 终止代理八次运行均退出 0。浏览器从同源下载 `application/wasm`，其 SHA-256 为 `f568807e32d5a4e70f66960e675183a45c3063e260022782dbf3177c6b2df897`。 / The eight Chrome runs exited 0 at both widths and over both TLS paths, and the browser loaded the matching same-origin Wasm bytes.
- Logs 直达和刷新读取真实日志，Warn 筛选保留最后 50 行。无效片段没有发 Logs RPC。新成员主体收到 Core `-32000` 并且页面没有绘制旧日志。 / Logs navigated and reloaded, filtered real output to the latest 50 lines, skipped RPCs for an unknown fragment, and surfaced the Core's member denial without rendering stale logs.
- Memory 直达切到 Vault 表格，`memory.listFacts` 渲染 `1–30 of 102`。刷新、后退及前进继续打开对应内容。首次运行验证了浏览器效果，随后回执脚本误读不存在的布局编辑步骤。修复后在独立目录复跑四组。 / The Memory redirect rendered a real Vault page, with a read through `memory.listFacts`, reload and back/forward navigation. The first pass reached those effects and then failed in the receipt wrapper on an unrelated layout step. The four clean runs below used the corrected wrapper and fresh directories.

| 浏览器报告 / Browser report | SHA-256 |
| --- | --- |
| Logs, native TLS, 390 px | `8c4f60b603250b5db8a2fe45a57b1970bd8ef7bc8fdc86860e602d427bbfde3e` |
| Logs, native TLS, 1100 px | `add2ef84472c4939f994ec333d59f5cd23871ed45b8f764a69e115aaf7129697` |
| Logs, proxy TLS, 390 px | `ced50d052bda0c66644db4f53f10a1b9ee50aeca3d47775e0d7dc0b1732bced0` |
| Logs, proxy TLS, 1100 px | `7d1ac201cb3f950280abdc62b8a055385edc6ccdb556445b30867b44e0074d57` |
| Memory, native TLS, 390 px | `ebbf72f81f0fd78464ed11fd93b46ef25614cc0c1ae39b28a2d179c8d94043c8` |
| Memory, native TLS, 1100 px | `3fd7fa85fae3d76654b4d9d46e058dd094b038c2cc4ba5c296ef5c3d92548184` |
| Memory, proxy TLS, 390 px | `96b36a915c412b044f95f6ea74a084f448b664ecec7bef6164e42284951d1446` |
| Memory, proxy TLS, 1100 px | `602691eabac0576963cb7041759efb5e2c946a9c95ca8423def6aba4d07af213` |

## 旧凭据与同源配对 / Legacy credentials and same-origin pairing

同一 Core 的四组 Chrome 运行均退出 0。浏览器打开生成的 `/?bt=…` 和带共享 `?token=…` 的 `/dashboard/logs`，收到 Leptos 200 和旧 `/ws` 的 `connect.authorized = true`。凭据从地址栏清除。关闭页面后，同一浏览器上下文重新打开旧 `/dashboard/overview`，分别用已保存的设备凭据与共享 Token 完成新的连接。 / Four Chrome runs against the same Core exited 0. The generated pairing link and the token-bearing Logs bookmark each served Leptos and authorized a legacy WebSocket. The browser scrubbed both URLs, then presented the corresponding stored credential on a new legacy connection.

独立浏览器上下文从同源 `/v1/panel/` 加载 Wasm，向 `/v1/session` 提交新票据，收到 Secure、HttpOnly 的 `__Host-aleph-v1` Cookie，并通过 `/v1/ws` 的真实 `system.hello` 取得已配对主体。首轮在清理查询后直接刷新 Logs，命中了预览跳转。复验用另一条旧路径确认已存凭据，再单独验证候选 WebSocket 的主体。 / A fresh context loaded same-origin Wasm, posted a fresh ticket to `/v1/session`, received the Secure, HttpOnly cookie, and read the paired subject through `system.hello` on `/v1/ws`. The first trial reloaded the scrubbed Logs URL and entered the preview. The final test reopened a legacy route to verify stored credentials and checked the candidate socket independently.

| 浏览器报告 / Browser report | SHA-256 |
| --- | --- |
| Native TLS, 390 px | `4aa8776955fbdcf652801936b069bbc19644404e4699402a4562e701fcbe14b8` |
| Native TLS, 1100 px | `14fb4b70565cb7cd9720ded2e83c7afde0ded7b8ea821a44ca8570811ffbf63e` |
| Proxy TLS, 390 px | `d073abd0dd5b8768212d91a29a89669ee8286f0f3efcd986b4a288d80906534b` |
| Proxy TLS, 1100 px | `23163099c5a875beb77c6876d7f21d5e1a586d66450d9554e447a8c3e6ae8dea` |

## 回复行为书签 / Reply behavior bookmark

在相同显式预览配置下，旧 `/settings/behavior` 的无查询 URL 返回同源临时跳转 `/v1/panel/#/settings/behavior`。四个隔离 Chrome 会话均从旧 URL 直达并验证历史恢复。用户选择完整回复，观察真实 `behavior_config.update` 返回 `output_mode: instant`，重载后重新读到该模式，隔离 `config.toml` 也持久化同一值。查询与末尾斜杠仍走旧入口。 / The explicitly enabled preview temporarily redirects the queryless Behavior bookmark to the same-origin panel route. Four isolated Chrome sessions verified direct entry and browser history. Selecting Complete reply produced `output_mode: instant` in Core, and reload and the fixture `config.toml` both confirmed persistence. Requests with a query or a trailing slash follow the legacy entry.

构建基线 / Build base `3d69f081bec2c89b3df5794610209748184e6ab3`。Gateway 补丁 SHA-256 / Gateway patch SHA-256 `d82d56749471e039ad811eae557dbb33bda0b7a5c782406ec85292312160dfbd`。Core SHA-256 `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955`。同源 Wasm SHA-256 / Same-origin Wasm SHA-256 `f568807e32d5a4e70f66960e675183a45c3063e260022782dbf3177c6b2df897`。

| 浏览器报告 / Browser report | SHA-256 |
| --- | --- |
| Native TLS, 390 px | `cf23facd3b398547adfeea06e4dabddfb34c632d8cad4e26ac47476ffc688fb3` |
| Native TLS, 1100 px | `31acc957d6baedd7d606b3205fa576e121575fb0f84408366562ae067fdd26f8` |
| Proxy TLS, 390 px | `8403e6519ac09b160f90b12a8f810e4fb5722e620b24930f46c89ead3ea9ae25` |
| Proxy TLS, 1100 px | `620693b463d3d4a78aa08ddd66b56b472bbacdf684d2ce5307d37a1f85bd883d` |

原生路由定向测试 `preview_bookmarks_require_opt_in_and_keep_queries_on_legacy_entry` 通过 1 项，覆盖默认关闭、启用后同源临时跳转，以及查询与末尾斜杠回落。日志 SHA-256 为 `fd3f91737e90e9a8bace44e413ac70dd102f25b017960cc2960f0e06709c0ab4`。 / The focused native router test passed and covered opt-in, the temporary same-origin redirect, and legacy fallback for query strings and a trailing slash. The log hash is recorded above.

正式 URL 矩阵继续跟踪其他书签、查询语义、会话、自动设备凭据迁移和独立消费者。 / The formal URL matrix still tracks other bookmarks, query semantics, sessions, automatic device credential migration and independent consumers.

## 旧设备凭据与撤销 / Legacy device exchange and revocation

1100 px Chromium 直连 TLS 从旧 `/dashboard/overview?bt=…` 完成成员配对并清理查询参数。在该页面以 `aleph_device_token` 显式请求同源 `POST /v1/session`，返回 204。浏览器收到路径为 `/`、带 `Secure`、`HttpOnly` 和 `SameSite=Strict` 的 `__Host-aleph-v1`。随后打开候选 `/v1/panel/` 并观察 `/v1/ws` 的 `system.hello` 返回 32 位十六进制不透明主体。独立 operator 上下文通过 `gateway.devices.list` 定位唯一的测试成员设备并调用 `gateway.devices.revoke`。原设备凭据再次交换返回 401，持原 Cookie 的新 WebSocket 握手也被拒绝。Core 与浏览器测试均退出 0。

At 1100 px over native TLS, Chromium paired a member through legacy `/dashboard/overview?bt=…` and scrubbed the query. An explicit same-origin `POST /v1/session` using `aleph_device_token` returned 204 and set a `Secure`, `HttpOnly`, `SameSite=Strict` `__Host-aleph-v1` cookie with path `/`. The candidate `/v1/panel/` received an opaque 32-character hexadecimal subject in `system.hello` over `/v1/ws`. A separate operator context found the single fixture device with `gateway.devices.list` and revoked it with `gateway.devices.revoke`. A repeated exchange returned 401 and a new WebSocket handshake using the old cookie was refused. Core and the browser check both exited 0.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core binary | `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` |
| Browser report | `6b9876b27425c36859b30cc15e1d8b4205560619bf53df4e3d847428c1c96593` |
| Run log | `5b3bac3eb55ce61ab8c504e246dbd8bd79ae1a6d88f7d9288ed2704ab1fd5ba5` |

同一 Core 随后在直连 TLS 与可信终止代理各跑 390 px、1100 px 四组独立 Chromium 上下文。四组均复验 204、Cookie 属性、`system.hello`、设备撤销、401 和旧 Cookie 握手被拒，Core 与浏览器退出 0。代理按夹具预期以 SIGTERM 退出。正式入口仍需验证自动迁移。 / The same Core then passed four independent Chromium cases, crossing each viewport with native TLS and trusted TLS termination. All verified the 204, cookie attributes, `system.hello`, device revocation, the 401 and refusal of a handshake with the old cookie. Core and the browser exited 0, and the fixture stopped its proxy with SIGTERM. The production entry still requires automatic migration.

| 路径 / Path | Browser report SHA-256 | Run log SHA-256 |
| --- | --- | --- |
| Native TLS, 390 px | `70dda2d9b2914085d7539e333cd772a93bb894e46e7c5e94e9286b8fdd8d8959` | `5b3bac3eb55ce61ab8c504e246dbd8bd79ae1a6d88f7d9288ed2704ab1fd5ba5` |
| Native TLS, 1100 px | `931c7ae5211705f7976283f7117747e7174de25e7009410f841c08aeac0c3a81` | `5b3bac3eb55ce61ab8c504e246dbd8bd79ae1a6d88f7d9288ed2704ab1fd5ba5` |
| Proxy TLS, 390 px | `6937e838ab916f739b3ed63f9e386ab91eda25882e5e708578fea7ad82f30579` | `6ebc0927977aeaccfaeb0413335d79c737f2230a29fbe4ba878339ef23416b61` |
| Proxy TLS, 1100 px | `9895a2e9c601cf5a7460f099859742fdd73d7e0f51dd252f76f27b8683931b93` | `6ebc0927977aeaccfaeb0413335d79c737f2230a29fbe4ba878339ef23416b61` |

## 来源与可信代理准入 / Origin and trusted proxy admission

在上节相同哈希的 Core 上启动三个隔离 Gateway。原生 TLS 下，缺少或错误的 Origin 让会话交换和 WebSocket 握手返回 403。同一张票据随后由正确来源换到 204 和 Secure、HttpOnly、SameSite=Strict Cookie。该 Cookie 在错误来源仍返回 403，在正确来源完成 101 升级。

Three isolated Gateways used the Core binary above. Over native TLS, a missing or mismatched Origin returned 403 for session exchange and WebSocket upgrade. The same ticket subsequently returned 204 and a Secure, HttpOnly, SameSite=Strict cookie from the correct origin. The wrong origin still returned 403 with that cookie, and the correct origin received 101.

实际请求覆盖 Wasm、旧 Logs 书签、`/v1/session` 和 `/v1/ws`。不受信的对端转发 HTTPS、可信对端没有转发协议、可信对端发送两个协议头，均返回 403，拒绝响应无 Cookie 或重定向。可信对端经真实 TLS 终止代理转发后，Wasm 返回 200 并通过 MIME 和文件头检查，Logs 返回同源 307 和 `no-store`。三个 Core 均退出 0。此验证覆盖显式预览配置，正式入口仍需完整验收。

Real requests exercised the Wasm asset, legacy Logs bookmark, `/v1/session` and `/v1/ws`. An untrusted peer forwarding HTTPS, a trusted peer omitting the forwarded scheme, and a trusted peer supplying two scheme headers all received 403 without a cookie or redirect. The real TLS-terminating proxy returned the Wasm asset with status 200, its expected MIME and header, and the same-origin Logs redirect with 307 and `no-store`. All three Core instances exited 0. The production entry remains subject to the full matrix.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| HTTP report, 21 responses | `b071205bb740654eb0c9382765d914f626245631445e276bb1b5ce67228aa96f` |
| Run log | `5db889c2eeeefb55ea345ecd8e6a483373c25a8e219392cc810c1086bc0fe004` |
| Fixture Python | `d7c1bb9373ddbab55c305498c1271d0eeea98cc8325599bdf16f6a743e63cfbb` |

## 旧设备身份自动接续 / Automatic legacy device handoff

在隔离候选，Chrome 先在真实 Leptos 入口配对，再进入同源 `/v1/panel/`。首次 WebSocket 未建立时，候选从旧存储读取一次设备凭据，经 `/v1/session` 创建 Cookie，重连后以 `system.hello` 验证主体。原生 TLS、可信代理 TLS 各在 390 px 与 1100 px 通过，每轮只有一次旧凭据自动交换。 / Chromium paired through the served Leptos entry, then opened `/v1/panel/` on the same origin. After the initial socket failed to open, the candidate exchanged the stored device credential once and verified the reconnect identity through `system.hello`. Both widths passed on each TLS path.

同源已有有效 Cookie 时，向同一入口提交另一旧设备凭据得到 409，Cookie 与已验证主体保持原值。撤销设备后旧凭据得到 401，旧 Cookie 无法重连，界面显示重新配对。Node host 48 项通过，Core Web v1 14 项通过，另有一项依赖 Chrome 的测试按原配置忽略。 / An existing live same-origin binding returned 409 to a legacy credential exchange and retained its cookie and verified subject. Device revocation produced 401 for the old credential, blocked reconnect with its cookie and restored the pairing screen. The host suite passed 48 tests. The Core Web v1 suite passed 14 with its existing browser-dependent case ignored.

构建基线为 `e18d4690d5273da2421fa400d283b5364e568391`，下列补丁哈希覆盖实际编译的 `interfaces/panel/web/host.js` 和 `src/gateway/server/connection/web_v1.rs`。 / The patch digest covers the Web host and Core ingress sources used for this build.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 构建补丁 / Build patch | `919159f88771d95ec0f6abe68844cc1d58a08b6ac93be58a8173a3f7ea032d5d` |
| Core | `ddb740883ff79150d3a1e033d2ce82cf9702ee8bee814608cd8cb05b95c6f351` |
| NSH Wasm | `ced07a7ad2ccc99b60236ab602b891b8b38ce6d4cd98f2c4dceb9ffee338b8fd` |
| Web host tests | `17b24d802f8c5786793b2b79451de2ffb035b9631803da941deecdb85b4269f0` |
| Core Web v1 tests | `fd842d916a5432cddce1adf1806156a6a7ebe30af4e6983dba3da7e82415b560` |
| Native TLS 390 px | `973a3c83013b1b708e1a4fcdc58d32adb642f814b7717a07b8d3c4503fc01b75` |
| Native TLS 1100 px | `bebc100dbd1190122865af4ea3fe022323158dfa054db300f638c70f4e243cd7` |
| Proxy TLS 390 px | `e3120ae5d128ef3d2fd4701134835472ecb0cdd1333d1d67a992878cb3f9fdf3` |
| Proxy TLS 1100 px | `b0392f1e03dbbdcf1889f7c265aea3ff6969dd8f17469002b5930c4bd472fc68` |

## 供应商设置书签 / Provider settings bookmarks

显式启用 `panel_web_preview_bookmarks` 的隔离 Gateway 为无查询参数的 `/settings/providers` 和 `/settings/embedding-providers` 返回同源 `307` 和 `Cache-Control: no-store`，分别进入候选页。带查询参数或尾部斜线的旧 URL 继续使用旧入口。 / In staging, the two exact queryless provider bookmarks redirect to their candidate views. The legacy entry retains query-bearing URLs and trailing-slash variants.

8 组真实 Chromium 用例覆盖两个入口、390 px 与 1100 px、原生 TLS 与可信代理终止 TLS。页面经旧地址直达，验证后退、前进、刷新。从模型供应商页面保存 Core 的默认选择 `s5-secondary`，从嵌入供应商页面保存 `s5-embed-secondary`。实际读回与 fixture 配置文件确认写入，供应商 RPC 回包未露出 API key。 / The eight browser cases exercised both bookmarks over both TLS paths and viewport widths. Each verified direct entry, back, forward and reload, and changed the actual Core selection. The browser checked the returned selection and redacted credentials. The runner separately verified persisted settings.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core 路由补丁 / Core routing patch from `c62a3eacb21f4a421a2bbd1bf8a45b54bf0f8d5d` | `af5a8e787d3b0ed50d8f54762cdef0f39be779770d5df817072b22f3bd79a772` |
| Core | `e57a165f78b7bc12100efe94708a77e629917b5208fb30b46c8447d8ad9a292a` |
| NSH Wasm | `ced07a7ad2ccc99b60236ab602b891b8b38ce6d4cd98f2c4dceb9ffee338b8fd` |
| Model native TLS 390 px | `4f92517dfe2060e51bdc90929fe08671234628aecb2b42729e9c51312421fd73` |
| Model native TLS 1100 px | `b55ef8a8dd13d4e822e3c80ad69a963a5973b24d13d3792ce2659bb21e54f2a7` |
| Model proxy TLS 390 px | `2b2a321e90f97813c72b735ea1064c757d80ed07af8ec28af5d0d2be83b59330` |
| Model proxy TLS 1100 px | `821084ff6123c86f54603b054d194ab35c9d30d511071a0543c7e761547b8cfd` |
| Embedding native TLS 390 px | `f853e7ba18c67539ba8d4218c28e7f22d503361e5056a6fbec8e3cf2dcf94e58` |
| Embedding native TLS 1100 px | `5a62949a5a61f7dc67a0dfe10790d23b9b7189a4f3e9abe2430e73483e827f83` |
| Embedding proxy TLS 390 px | `b3b4cdf8eedfdc79d7d8443794619365be8e5ad7d4c8a9193ee2ec3b8b9e50dd` |
| Focused Core router test, 1 passed | `f75bf052a69f2d1e6fcba934c6c9ef9341c4b956651e632f5c70f74486fe55c3` |
| Embedding proxy TLS 1100 px | `9baceb8e965b810ba36f07ba5d1d4ec0ad3959520b45f41bf3ec1254c0325903` |

## 外观书签和浏览器偏好 / Appearance bookmark and browser preferences

隔离 Gateway 开启 `panel_web_preview_bookmarks` 后，精确的无查询 `/settings/appearance` 返回同源、`no-store` 307，目标为 `/v1/panel/#/settings/appearance`。带查询、尾斜杠及默认配置继续按旧路由处理。/ The preview flag redirects the exact queryless appearance bookmark to the same-origin NSH route. The legacy router still serves query-bearing and trailing-slash forms and the default configuration.

从真实旧 Leptos 页配对并写入旧浏览器偏好。候选首次加载实际显示 Dark、Ocean、Large、Sharp、Spacious，再把模式改为 Light。重载和前进后退后仍显示 Light，并确认五个旧键原值保留。已有 NSH 偏好优先，桌面不读取浏览器键。旧材料样式和 Pixel Companion 仍无对应 NSH 设置。/ The first NSH visit imported the five supported appearance choices from the paired legacy browser. A subsequent Light selection survived reload and browser history, and all legacy values stayed present. Existing NSH preferences take precedence. Legacy material and Pixel Companion settings remain outside this mapping.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `17523b3ecd5f59e23f9ad58a0e27b334822ad9f2d1eeadddd41520994a78dd73` |
| Core build patch on `1291425516f852893a6c83d5f529ddf8b29e1c48` | `816e1c14fcacb7746dc3380843cda7410fd48e96507d498b56fab94300137780` |
| Panel build patch on `1291425516f852893a6c83d5f529ddf8b29e1c48` | `4b678f4670a079d1ee9ce084d6c550ccbb97a2566fb83a7435f57123bc89e82e` |
| NSH Wasm | `09174f7d42a1cfefc3340151b700229a4c9608ef0fdf852e60c8d5e2d6407a89` |
| Native TLS 390 px | `b2d638439cf60363da7e3377c46fa4d178d2aad13ec652ac355da11f8f1df552` |
| Native TLS 1100 px | `7af76a7a5e3e0c66517810ecccaeccc076118b6c2ee0611f47f259394f12503e` |
| Proxy TLS 390 px | `d3fb41e432422fba6925ac22067075a604167dad8ce79c364d9c26eb49bf47f5` |
| Proxy TLS 1100 px | `4f27aa9794a1aa11b9da7e64ef7b19cb31fff6d3185c7b94aa2420b3ec8e484a` |
| Core 路由回归测试 / Focused Core router test | `fb7a5ae669ec77474ea765bb4eff48f158a68160d6d104b8df9f81cd433fd21d` |
| Panel 174 项与 Web host 48 项 / Panel and Web host suites | `d89dd7efab9b314eefe6ff1c198e0c41c85367d03bde07d0e8d40940c075c3af` |

## 用量书签 / Usage bookmark

基于 `fee40682972123238c91a2e7c1da61ad7b9844f9` 的隔离候选在显式开启书签时，将无查询参数的 `/dashboard/usage` 转入 NSH。390 px 与 1100 px 各在直连 TLS 和可信 TLS 代理核对团队数据、刷新、后退与前进。真实 `teams.usage` 返回 1 次调用、382 个输入 token、176 个输出 token 和 19 个推理 token，四个 Gateway 均正常退出。

Chromium followed the old bookmark to the staged NSH route, reloaded it, returned to Overview and moved forward to the same team view. Each run checked the real Gateway response and visible per-agent totals. The previous Core served the legacy view in the negative control.

| 证据 / Evidence | SHA-256 |
|---|---|
| Usage router regression, 1 passed | `3df7a086f06a288212d0fef6e8c54e7b2d213e158b4653f997abe2a1f91e0950` |
| Gateway patch | `70f7014a2d9ba8c513d4fbc424953e0820f12e732930dd98e8c6e82aba6682d9` |
| Core | `dd5d78a3f5b5d9442978e4ec534e87720d72ed2aa0ddecd0f19fc8c4b23ee53a` |
| Native TLS 390 px | `cef06f1746594d2e133bae6885fcd46daba216c81b68033c53df5a7d7676b1a2` |
| Native TLS 1100 px | `0be3b8d43e6d27859ea6895127a534312530732a2b6339dd9cf5defe88ab5630` |
| Proxy TLS 390 px | `7702e2b141a0efb133735624f412b871b39888569f7d98473f0b6a859278e20c` |
| Proxy TLS 1100 px | `b9ff9adff6b349555b5ef48bff9ff80aec0c850684c91b69bd8321cbbc483ad1` |

## 运行时书签 / Runtime bookmark

在显式候选配置下，无查询参数的 `/dashboard/runtimes` 进入 NSH 运行时页。在直连 TLS 和可信反代 TLS 各用 390 px 与 1100 px 启动独立 Chromium 与 Gateway。点击安装触发 Core 探测已有的 Git，读取实时版本与路径，随后复验刷新、返回与前进。所有 Gateway 均正常退出。以未接入此书签的 Core 作对照时，旧入口没有重定向。

The opt-in bookmark opened the NSH runtime view in all four TLS and viewport combinations. Install triggered the actual Core probe of existing Git, and the case verified the Ready status and executable path across reload and history traversal. At 390 px NSH split the path across multiple DOM elements, so the test verifies the complete normalized text and the path from Core. This probe reused Git already installed on the host.

| 证据 / Evidence | SHA-256 |
|---|---|
| 基线 / Source base | `5d0a8fd4a3cbc919b487cb02173214ef5eed6c7f` |
| 路由回归 1 项通过 / Router regression, 1 passed | `56eca7a18cc77238c81a2bc71e2a2c181df2c420e07df1f4d95a0b252bb8870e` |
| Gateway patch including storeless audience enforcement | `be1c4d7739b87cf3fcaba18402ed78bac7ea7c5d0c616320fba1198ca9667431` |
| Core | `01c04c7ad7b944096e1d032be1b3ea0cf582e83d2ff4e51c744ce969e37c830a` |
| Native TLS 390 px | `153cefa7f03c3d64d793033a78ecbee603be1ad69109701de1309cedcaafc9dd` |
| Native TLS 1100 px | `84bdeef77ac0ffa3bbbda382756d3533359fa32888b37939452e89beb8f5b6e5` |
| Proxy TLS 390 px | `60f3777cd9508c6755b7eb72bf980e5292bd8cf6b0b41f20d6b45e83b2445fd4` |
| Proxy TLS 1100 px | `2c761332767b2c3575e6e0b742eec42205471afb2b6b9c40498c980905470756` |

## 定时任务书签 / Scheduled Jobs bookmark

隔离 Gateway 显式启用候选书签后，无查询参数的 `/dashboard/cron` 返回 `307` 和 `Cache-Control: no-store`，跳到同源 NSH Scheduled Jobs。旧地址在 390 px 显示 Dashboard 菜单，候选直接打开定时任务。在原生和可信反代 TLS 各用 390 px 与 1100 px 复验禁用任务、实际运行历史、刷新、返回和前进。另一组四轮验收用两个独立 operator 和一个 member 验证改名跨窗口显示、编辑草稿保留、退出编辑后读回，以及 member 列表被拒且收到零条变更帧。浏览器验收和各轮 Gateway 均退出 0。旧 Core 对照未返回 307，常规候选 `/dashboard/tasks` 的回归通过。

With preview bookmarks enabled, a queryless `/dashboard/cron` returned `307` and `Cache-Control: no-store` and opened same-origin NSH Scheduled Jobs. At 390 px the legacy URL showed the Dashboard menu. The staged URL opens Scheduled Jobs directly. Native TLS and trusted-proxy TLS at both widths verified a disabled job, its actual run history, reload and history traversal. A separate four-case matrix used two paired operators and one member to verify cross-window rename, draft retention, a refresh after leaving the editor, and a denied member list with zero change frames. The browser checks and every Gateway exited 0. The previous Core control did not redirect, and the normal candidate `/dashboard/tasks` test passed.

| 证据 / Evidence | SHA-256 |
|---|---|
| 基线 / Source base | `206dd2c4bff58617b8c504836bf1dc8aad8c31d3` |
| Gateway patch | `56a5e32355909718a193206e4612c99ad071053a76bf00137cf10ffa3e32b9c8` |
| Core | `858e6113029c1f747e775a9f5609e40cf67ec959bbcfe7495619b7d6aa941ce0` |
| 路由回归 1 项通过 / Router regression, 1 passed | `0bf21a0f42b3e4051da59df8b265f3100c2ae144f13f78e37b07c52d0e4325e9` |
| Native TLS 390 px, bookmark and history | `28c4a7beba903ee2d63629cc8d2e8c177b3bcb6ed66be668adaaeeac4afcbf4d` |
| Native TLS 1100 px, bookmark and history | `592c335db30054f65c4f610854a831033dcaca3faa5dabb8abf20c28d4249c6d` |
| Proxy TLS 390 px, bookmark and history | `406797fddef993a2de340e0e53c13375be1129d2fc6df4ccf287b7a8f9a150f1` |
| Proxy TLS 1100 px, bookmark and history | `27da5c07c3112bb607bb5cad0a5f5cf5b0627b1fc84dceafe541b258038eb4c3` |
| Native TLS 390 px, live update and audience | `f3b6c88b8ff9b92ce2f73fb669b7c38c20d182d59299751f5ff5f7ab04769f70` |
| Native TLS 1100 px, live update and audience | `74544e5b807d77cc37adeaebcf202a85eb688cfc5b2a3d5d6504311c529791bb` |
| Proxy TLS 390 px, live update and audience | `756aa0615b524ef683a1728a50bae3d15dbc2e505d06acfb549b67617c64c40f` |
| Proxy TLS 1100 px, live update and audience | `b5bdd941831678cb474de6d5224929c0eb232d433fbd616cb693ed1800719a10` |

## 四条设置书签 / Four Settings bookmarks

从四条旧路径分别进入候选，在原生 TLS 和可信代理 TLS 各用 390 px、1100 px 运行。16 次独立 Chromium 运行均通过了后退、前进、刷新和页面操作，Gateway 均退出 0。 / Each of the four legacy paths opened the staged candidate over native TLS and trusted-proxy TLS at 390 and 1100 px. All 16 Chromium runs passed back, forward, reload and the page operation. Every Gateway exited 0.

| 旧路径 / Legacy path | 已验证的页面结果 / Observed result |
| --- | --- |
| `/settings/execution` | 超时写入 95 秒，显示需重启。 / Saved the 95-second timeout and displayed the restart impact. |
| `/settings/sessions` | 列出 21 个可见会话及 1 个归档会话，核对日期。 / Checked 21 visible sessions, one archived session and the displayed dates. |
| `/settings/skills` | 禁用独立技能 `s5-persona-check` 并核对保存结果。 / Disabled the standalone fixture skill and checked the persisted setting. |
| `/settings/memory` | 从停用切换到启用并核对保存结果。 / Enabled Memory from its disabled state and checked persistence. |

构建基线 / Build base `a866918b6bc95374ebe410f60c60815c1f67d8c7`。Core 生产代码差异 / Core source diff SHA-256 `8973b836d70c37cd2abf991cefae4d5e1f59f29c3fc899229b8afd5adbd14135`。

| 项目 / Item | SHA-256 |
| --- | --- |
| Core | `e390caab243c21c67e302893106286c33dcbccb1278943838e22f938755f8d8b` |
| Web index | `6925df7c18cd042c2568ec7b45cb1f901caa7813520f1a2e0ce3329e80f441b8` |
| Served WASM | `09174f7d42a1cfefc3340151b700229a4c9608ef0fdf852e60c8d5e2d6407a89` |
| 16 个浏览器报告的校验清单 / Sorted browser report checksum manifest | `85ca9570981f674177ef4acd229e225384aaef028fd1d2c066549b50ab0d5b24` |
| 路由单测 `preview_bookmarks_require_opt_in_and_keep_queries_on_legacy_entry`（1 项通过）/ Focused router test log (1 passed) | `d6356fc30a203fd30a5bc6ca6e36b7e169d6eaa271382542a551d834c92cef73` |

## Chat History 书签 / Chat History bookmark

隔离 Core 开启书签预览后，精确 `/chat/history` 返回 `307` 和 `Cache-Control: no-store`，跳转 `/v1/panel/#/chat/history`。关闭预览时，以及带查询或尾斜线时，原页面仍返回 200。原生 TLS 与可信反代 TLS 各跑 390 px 和 1100 px。390 px 从已配对 Core 读取 `sessions.list`，显示归属会话并过滤异主体会话。选择后真实 `chat.history` 读回消息，返回恢复列表，前进恢复所选会话，刷新恢复列表。会话键留在身份作用域内的导航数据中。1100 px 验证 Chat 编辑区和刷新，宽屏辅助列表仍待核验。四次浏览器和 Core 均退出 0。

With preview enabled on the isolated Core, exact `/chat/history` returns `307` and `Cache-Control: no-store` to `/v1/panel/#/chat/history`. Preview disabled, queries and a trailing slash continue to serve the legacy page with status 200. Chromium ran at 390 and 1100 px over native and trusted proxy TLS. At 390 px, the paired Core returned the owned session and excluded the foreign session from `sessions.list`. Selection read messages through `chat.history`, Back restored the list, Forward restored the selected session, and reload restored the list. The session key stays in identity-scoped navigation state. The 1100 px checks covered the Chat editor and reload. The wide auxiliary list remains open. All four browser runs and their Core processes exited 0.

源码基线 / Source base `1d317e7a596075452e86a4ff03595d3f590da369`。

| 项目 / Item | SHA-256 |
| --- | --- |
| Source patch | `349977a1f18df69ba8b4a7df8da7dc2641d71cb72986a4f8a5614fccb10ce06b` |
| Core | `fecf7257ab5d007f7685777e972bcb45b7cf0cb1962d0b8ef96909f1e774cc9c` |
| Web index | `e6a2f4575cac55873a074fd5b931483c28837ae434c987cc6ca3e5640435a472` |
| Wasm | `09174f7d42a1cfefc3340151b700229a4c9608ef0fdf852e60c8d5e2d6407a89` |
| HTTP control | `73c7831073ebef83f5d8ddf8aa858e976f8b57f540d8fb7eda5eb8451049275e` |
| Focused Core router test, 1 passed | `5b353530f0d5308372446f245df0b942580aaeaefac469b836236bea884b110d` |
| Panel and Web build, 178 Panel and 48 host tests passed | `cb03b44c9e3d523ba753d1053309de0d9b6dd57cefaae0f71580b141204ede90` |
| Native TLS 390 px | `8dabafcfb721a9e5675ab51612612a0de6fa9a95e59616043f1a52477a9e7f08` |
| Native TLS 1100 px | `b85a9aa5339034cddf55f536de048e935f13ac959ea87f429e4b3a049a106918` |
| Trusted proxy 390 px | `0986ace32ab570e1db12f19e83628f27d9105586dc0b50fbcceab330391e799b` |
| Trusted proxy 1100 px | `5f61cb64260f4a20a7d6d9e1639984ae81d6acfcf26946b871eba88ea7dcf37c` |
| Post-commit Web routing, OriginPolicy, Viewer and event admission, 44 passed, 1 ignored | `9a43b243c81d50776e63a2fdbf299e90580e93a37ea0668651eea6821b43b8e6` |
| Separately invoked live Chromium WebSocket admission, 1 passed | `f61105f540f0b00a8973485410b9b5129f55f2cf02c5e01601a35d32156b7afd` |
