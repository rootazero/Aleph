# S5 独立 Viewer 与 DOM ABI 验收 / Standalone Viewer and DOM ABI verification

在 macOS 27.2.1 ARM64 上，用隔离的 Gateway、HOME、浏览器 profile 和配对设备测试生产 `/viewer/browser`。测试模型只请求一次 `browser_open`，目标是公开示例页 `https://example.com/`。Gateway 签发每次检查使用的新 grant，Chrome 158.0.8127.88 运行独立 Viewer。每轮结束后停止测试 Gateway 并删除测试凭据文件。/ The production Viewer used a disposable Gateway, home, Chrome profile and paired device. The fixture model opened one public example page. Each check used a fresh Gateway-issued grant, and the fixture credential file was removed on exit.

| 验收 / Check | 结果 / Result |
| --- | --- |
| 独立入口与只读边界 / Standalone entry and read-only scope | `standalone-same-target`、`control-all-entries` 和 `grant-boundary` 均退出 0。独立页显示实际 JPEG 帧，传输同源，页面无输入控件，grant 片段从地址栏清除。/ The same-origin standalone page displayed a real frame, exposed no input controls and scrubbed the grant fragment. |
| 撤销 / Revocation | 证实画面已出现后，通过 `browser.viewer.grant.revoke` 撤销该 grant，Core 返回 `revoked: true`。`revoke-live` 验证 DOM 移除画面并显示关闭状态。/ The live frame disappeared after Core confirmed revocation. |
| 目标生命周期 / Target lifecycle | 未修改的 `lifecycle-driver.cjs target-destroy` 和补充测试均通过。仅有一个 tab ID 与绑定目标匹配，关闭该 tab 后收到同一资源和目标的 `target_closed` 事件，补充轮测得 7 ms，Viewer 随即移除画面。/ Both runs closed the exact bound target and observed the matching closure event and DOM teardown. |
| DOM ABI / DOM ABI | 从 `d36fb019e` 构建 Leptos Shell 和 Terminal pilot，运行 `panel-spike.spec.ts` 的 `artifact ABI` 组，5 项通过。验证了测试发布件的完整性校验、Blob URL 回收、实际 loader 的两处挂载和卸载、缓存重入，以及缺包时不占用 DOM 根节点。/ The built artifacts passed all five ABI checks, including verification before import, Blob URL release, both mount roots, cleanup, cached reentry and missing-entry handling. |

Viewer 首轮用 loopback 测试页时，`browser_open` 返回 private-network 拒绝，因此没有资源事件。最终轮使用公开示例页并保留私网限制。/ The initial loopback fixture was denied before it produced a resource. The public example passed with private-network blocking enabled.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| macOS `aleph-server` | `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` |
| Leptos Shell WASM | `9dfc8b7c726d12da647fdafcb88aae989d0ddf524c1d7fe82247a135cec7b4ab` |
| Terminal pilot WASM | `443e934d048020f1d0bcb1b782b590e39d3fddf8dba477674e351bb2c6690468` |
| `/tmp/aleph-s5-viewer-public.log` | `fbd47c7bf67d35965c0fdc8acab37420b719cbafe9e823d4526877c2aa2b1fd0` |
| `/tmp/aleph-s5-viewer-cases.log` | `1c8abcaa6ca9b14ac6a82ff4ee82cdcea78a59f928b40929e426e9e2b685883a` |
| `/tmp/aleph-s5-dom-test.log` | `72c21a18559b29098a38630ddbd3430bdb06ad5abab9152f410b429ce38065f8` |

## macOS 整包 Viewer 入口 / Packaged macOS Viewer entry

从提交 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 的 macOS arm64 整包启动 Core，使用临时资料目录与原生 TLS。390 px 和 1100 px 均从无片段 URL 和无效片段 URL 直达 `/viewer/browser`，分别刷新。四组均返回 200、清除片段、显示无效链接提示，观察到的 WebSocket 连接数和画面元素数均为零。浏览器和 Core 正常退出。有效 grant 的画面和撤销验收见上方独立版本回执。

Chromium tested the bare and malformed-fragment Viewer links, including reload, at both widths against the extracted release-profile Core. Each case rendered the invalid-link notice at the fixed path. The browser loaded the same-origin Leptos Wasm with MIME type `application/wasm`. The valid-grant stream and revocation evidence above was obtained on a different build.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| macOS 26.9.1 arm64 归档 / Archive | `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` |
| 解包 Core / Extracted Core | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| 实际资源 / Served `/aleph_panel_bg.wasm` | `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3` |
| 四组浏览器结果 / Four browser results | `27a5a491991e2a0e8019a73b38dae45381bb6e92d35d0155c159639d18ef35d7` |

### 有效 grant 与关闭绑定标签 / Valid grant and bound target close

在同一 macOS 归档、解包 Core 和隔离原生 TLS 上，默认 Chromium HTTP/2 的 Viewer 页面返回 200，同源 `POST /viewer/browser/consume` 返回 403。强制 Chromium 使用 HTTP/1.1 的对照完成真实 grant 兑换、WebSocket 101、`auth_ok` 和 JPEG 首帧。驱动只关闭与资源绑定 ID 一致的唯一标签，15 ms 后收到匹配的 `target_closed`，浏览器画面消失。Playwright 和 Core 均退出 0。

With the same archive and extracted Core over isolated native TLS, the default Chromium HTTP/2 connection received 200 for the Viewer page and 403 for the same-origin nonce consume request. For the HTTP/1.1 control, a real grant exchanged successfully and the browser received WebSocket 101, `auth_ok` and a JPEG frame. The driver closed the one matching bound tab. The matching `target_closed` event arrived 15 ms later, and the browser removed the image. Playwright and Core both exited 0.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| HTTP/2 response evidence | `662bbbf64d153dc0d3267d7be997407977ba153bfea2eb4e4b85c527ad524237` |
| HTTP/1.1 response and frame types | `6b5169efd05b10b4cd7f8f38dbbe97ded2b9ab47f23a39e4bd647b161e6ffc1c` |
| HTTP/1.1 lifecycle transcript | `0adbc509c096f22f70e3ea31d5a073922997b039119cdac5d23a4770b8592377` |
| HTTP/1.1 browser entry report | `8f6f4f5120d07076b96ccbd35843450d328fa97e98ad242cb0240eeb77d8b112` |

## Viewer 的 HTTP/2 来源校验 / Viewer origin validation over HTTP/2

在 `f544c41b2` 上重建 Core，Viewer 的 nonce 兑换、票据交换和 WebSocket 握手共用 Web v1 的请求 authority 解析。原生 HTTP/2 通过 URI 提供 `:authority`，HTTP/1.1 使用 `Host`。冲突或重复的头、错误来源继续被拒绝。修复前的回归测试在合法 HTTP/2 请求上收到 403，预期 200。

The Core rebuilt from `f544c41b2` and the patch below shares Web v1's authority resolution across Viewer nonce consumption, ticket exchange and WebSocket upgrade. Native HTTP/2 supplies `:authority` in the URI and HTTP/1.1 uses `Host`. Conflicting or repeated headers and invalid origins are rejected. The regression test received 403 instead of 200 for the valid HTTP/2 request before the fix.

独立 Chromium 会话分别使用默认 HTTP/2 和强制 HTTP/1.1。两轮都完成同源 consume、exchange（200）、WebSocket 握手（101）、鉴权和实际 JPEG 渲染。关闭精确匹配的绑定标签后分别在 29 ms 与 17 ms 收到 `target_closed`，页面移除帧。另一次独立 HTTP/2 会话在首帧之后撤销 grant，Core 返回 `revoked: true`，Chromium 验证帧移除。三轮浏览器和 Core 均正常结束。

Separate Chromium sessions used native HTTP/2 and forced HTTP/1.1. Both received 200 for same-origin consume and exchange, upgraded the WebSocket with 101, authenticated and rendered a JPEG. Closing the matched browser tab delivered `target_closed` after 29 ms and 17 ms respectively, and the image disappeared. In a third HTTP/2 session, the operator revoked the grant after the first frame. Core returned `revoked: true` and Chromium confirmed frame removal. Browser and Core exited successfully in each run.

定向 Viewer、OriginPolicy 和 Web v1 回归共 35 项通过，另单跑默认忽略的真实 Chromium WebSocket 准入检查通过。 / The focused Viewer, OriginPolicy and Web v1 suite passed 35 tests. The separate live Chromium WebSocket admission test also passed.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core production patch | `dc7c881e838f351588b8b23581239fa333b5a863aabe5365f9ef98fee697741c` |
| Focused Core suite | `035dd590b3555f46e35312a410efbb625a31c3b3c85e56b454b1667b677937d5` |
| Live Chromium WebSocket admission | `1d6c237c99b484ea66e6fc63227509f1d3a45d1f7ecee030efa531a841ec6d30` |
| Rebuilt arm64 Core | `bf0718334c39d9a7b874febcc86a63d5b67eb7729531dadc6e12ae3f1fb971e5` |
| Regression before fix | `97ecf30db17b949429de0601b68c0ca740b0d6f77dabb1705207c56ade797964` |
| HTTP/2 response and frame types | `8ff604e9f63eb7ce130a48ab999c74d8781ef4e356c6970a296c095abb385ae3` |
| HTTP/2 close transcript | `675d085c82f169ee2de0a871e26a3f60e5b0e9d9457694265065d79e80ba7a89` |
| HTTP/1.1 response and frame types | `1742cfae242bba8ccc441e71daa555a2c0f1c08736dde2d1f2147bb5fe3460e8` |
| HTTP/1.1 close transcript | `3a50e2ce1e02ed5d9934cbe20abc5ca3b2c25b8aa1e8cf3ea05dd50a16411bfc` |
| HTTP/2 revoke response and frame types | `bed23c923c8a4f0258ad0c472c80c98cc63f43717e18d9cf325ed20f46b55d83` |
| HTTP/2 revoke transcript | `ece99858717b5dd000028b03d530e38f1a63d48c49d031e831feffae45084747` |

## Viewer 可信 TLS 反代 / Viewer through a trusted TLS proxy

用上节修复后的同一 Core `bf0718334c39d9a7b874febcc86a63d5b67eb7729531dadc6e12ae3f1fb971e5`，在隔离 loopback 启动 Gateway 和仓库的 TLS 终止反代夹具。Chromium 到反代协商 HTTP/2，实际同源 Viewer 页面、consume 和 exchange 相继返回 200，WebSocket 返回 101 并收到 `auth_ok`。首张 JPEG 可见后关闭精确绑定的标签，Core 发出 `target_closed`，画面随即移除。Chromium 与 Core 均退出 0，夹具以 SIGTERM 停止反代。证书信任限定在测试进程。

The same rebuilt Core ran behind the repository's fixture TLS proxy on isolated loopback. Chromium negotiated HTTP/2 with the proxy. The Viewer page, same-origin consume and exchange each returned 200. The WebSocket upgraded with 101 and delivered `auth_ok`. The first JPEG rendered, then closing the exact bound tab emitted `target_closed` and removed the image. Chromium and Core exited 0. The fixture stopped its proxy with SIGTERM and scoped certificate trust to the test processes.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Proxy fixture source | `119be3ece412f1bbada66654e975de3e6c1b944f8cbe7e249e77cbbe2ff3c88f` |
| Sanitized response and frame types | `e78b1fb990902f35004f42e96160f563434b7885078183281f840d36b11e8a45` |
| Viewer close transcript | `7c8043646f5e63ee5bdde18d768465491e35c40c74d5236d17be20118effea41` |

## 真实 Gateway 发布件 / Live Gateway publication

`build-panel-live.mjs` 构建 `panel-modular` Leptos Shell，`cargo test --locked -p alephcore --test panel_http_publication panel_asset_live_gateway_fixture -- --ignored --nocapture` 启动真实 Gateway，`test-panel-live.mjs` 用 Chromium 连接生产 `/ws` 和 `/tabs` 路由。扩展包由测试夹具发布。/ A fresh `panel-modular` Leptos build and real Gateway served the test publication through the production `/ws` and `/tabs` routes.

- 被动发现无资源请求。显式进入后两次真实 import 和挂载对应两次卸载，重复卸载为零。/ Passive discovery issued no asset requests. Two explicit imports and mounts produced exactly two unmounts.
- Core 拒绝另一设备的外部项目选择与资源请求。验证同 revision 项目切换、跨标签上下文、归档项目和断线后旧加载结果被丢弃。/ Core rejected foreign project selection and asset access. The browser verified same-revision project changes, cross-tab context, archived projects and stale result rejection after disconnect.
- 撤回的资源返回 404，替换版本只在显式进入时加载。模块导入失败时显示可见的 `ImportFailed`，不挂载扩展。撤销设备后真实资源读返回 404 且无 import。/ Retraction returned 404, replacement loaded on explicit entry, a broken module displayed `ImportFailed` without mounting, and device revocation denied asset fetch and import.

Gateway 测试与浏览器脚本均通过。构建脚本的出处清单采用共享发现与投影源码，浏览器在社区扩展断言中按声明来源筛选，导入错误按实际状态文本定位。/ Both the Gateway test and browser driver passed. The build records shared discovery and projection sources, the driver filters community assertions by declaration origin, and the failure check matches the visible status.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `/tmp/aleph-s5-real-dom-build2/build.json` | `56314c45249f23636eac4ffb6ba35cc0a005ac268249df363d35ab01340dab94` |
| Fresh no-spike Leptos WASM | `3f7863865ecc64c183e1aa90fcf550446ff391c5e5119545b98925c9dda3a8bb` |
| `/tmp/aleph-s5-real-dom/control-v3/browser-report.json` | `8c699c190f5a1a95da4314357f258df5ae4d30bebc30888f4249d9da8c1cb074` |

## 生产插件设置 / Production plugin settings

在 macOS Chromium 158.0.8127.88 的 1100 px 窗口，使用隔离 Gateway 原生 TLS 与一次性配对进入生产 `/settings/plugins`。使用本地市场夹具，在真实页面添加来源、搜索发布件、刷新索引，实际渲染夹具更新后的描述。通过市场行安装，再在已安装列表移除。页面显示已安装描述及最终空状态，并观察同一 `/ws` 上的 `plugin.marketplace.add`、两次 `plugin.marketplace.update`、`plugin.marketplace.browse`、`plugin.marketplace.install`、`plugins.list` 和 `plugins.uninstall` 成功响应。Chrome 验收和 Core 均退出 `0`。 / A 1100 px Chromium session paired to the isolated Gateway over native TLS and opened production `/settings/plugins`. With a local marketplace fixture, the browser registered the source, searched for the release, refreshed the index and displayed its changed description. The browser then installed from the marketplace row, displayed the installed plugin, removed it and rendered the empty state. The listed RPCs succeeded on the same legacy WebSocket. Browser QA and Core exited `0`.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| [预览书签 Core / Preview bookmark Core](2026-11-30-nsh-s6-preview-bookmarks-receipt.md) | `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` |
| 内嵌 Leptos WASM / Embedded Leptos WASM | `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3` |
| 操作与退出日志 / Interaction and shutdown log | `363f7e0ab2572819275f9750e10e50a7d77cf83867232dc27179faecef92d0e3` |
| RPC 结果 / RPC results | `e2591008789d4fddff8a396e5b148ac3f636cfa6ac166e044d47666c427b4ad9` |

低权限 member 可连接 Gateway，实际 `plugins.list`、`plugin.marketplace.list` 和 `plugin.marketplace.add` 均由 Core 以 `-32000` 拒绝。页面展示读取和修改的权限提示，也同时误显示「未安装插件」。验收记录该界面缺陷。独立 operator 可随后用同一夹具完成添加、刷新、安装和卸载。浏览器验收和 Core 均退出 `0`。 / A member could connect to the Gateway. Core refused all three management RPCs with `-32000`. The page displayed both permission errors and an incorrect empty state. An operator subsequently registered and refreshed the same fixture, installed the plugin, and uninstalled it. Browser QA and Core exited `0`.

| 成员操作证据 / Member interaction evidence | SHA-256 |
| --- | --- |
| 日志 / Log | `b871f3ec1df964a02cfea43827ca42e2e31029b1c0853286d71a5cc3791128b8` |
| RPC 结果及界面状态 / RPC results and UI state | `f60b583d07ec7529e1c2e4d938c9fdaecd5dc808a5c271cf7f467f4cf2266ba0` |

## 扩展目录用户管理 / Extension catalog management

在独立 operator 浏览器会话中，以 1100 px 和原生 TLS 打开旧 `/extensions`。使用上节所列 Core 与内嵌 Leptos WASM，启动时配置本地测试市场，并刷新其索引。Community 项首次 `extensions.install` 返回 `needs_ack: true`。勾选披露确认后继续，Core 返回 `verify.ok: true`，目录与已安装列表均显示该项。用户从抽屉停用、重新启用并确认移除。Core 依次返回 `disabled`、`loaded` 与成功卸载，列表读回为空。浏览器验收与 Core 均退出 `0`。 / An isolated operator opened the legacy catalog at 1100 px over native TLS with the Core and embedded Leptos Wasm above. The fixture was configured as a local marketplace at startup and its index was later refreshed. Core required acknowledgement before installing the Community entry. The catalog and installed drawer showed the installed entry. Drawer actions produced the Core states `disabled` and `loaded`, followed by a successful uninstall and an empty installed readback. Browser QA and Core exited `0`.

使用同一 Core 和 Wasm 在 390 px 原生 TLS 独立复验了同一用户流程。真实请求再次依次得到披露确认、成功安装、停用、重启用、卸载与空列表读回，验收和 Core 均退出 `0`。 / A separate native TLS run at 390 px used the same Core and Wasm. It verified acknowledgement, install, disable, enable, uninstall, and empty readback. Browser QA and Core exited `0`.

独立尝试只在 Gateway 启动后通过 Settings 注册并刷新该本地市场。目录仍要求披露确认，确认后 Core 安装返回 `-32603` 和 `Plugin 'qa-catalog-s6' not found. Try 'al plugin marketplace update' first.`。已验收生命周期使用启动时配置的来源。浏览器中已运行模块的管理联动仍需验收。 / Registering and refreshing the fixture only after startup reached the same disclosure prompt, followed by Core error `-32603` and a plugin-not-found response. The validated lifecycle used a startup-configured source. Lifecycle effects on a running browser module remain open. [生产台账 / Production ledger](../plans/2026-11-28-nsh-panel-production-entry-ledger.md#扩展管理入口--extension-management-entry-points)

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 浏览器操作与退出日志 / Browser interaction and shutdown log | `9c5a5f61bdf6f4652cada788be70ccab0a7febd75ab9a8ba3c243dbe29a5c8c3` |
| 宽屏 Core RPC 结果 / Wide Core RPC results | `915497d640faea2490f7a7eda9447855599174cefa06feadcb7c719ac4b3d4b5` |
| 390 px Core RPC 结果 / Core RPC results at 390 px | `f02ed205c562e733bd44df9f86d09ed26ba287b3f3cf17dc551e227002ed8fc2` |

同一 Core 与 Wasm 在 1100 px 原生 TLS 使用独立 member 配对，`connect.authorized` 为 `true`，真实 `extensions.catalog` 被 Core 以 `-32000` 拒绝。页面未渲染夹具扩展，并同时显示 operator 权限提示及「没有匹配的扩展」。浏览器验收与 Core 均退出 `0`。/ With the same Core and Wasm at 1100 px over native TLS, a distinct member paired successfully and Core denied `extensions.catalog` with `-32000`. The view omitted the fixture and displayed both the operator requirement and the catalog empty state. Browser QA and Core exited `0`.

| member 证据 / Member evidence | SHA-256 |
| --- | --- |
| 浏览器操作与退出日志 / Browser interaction and shutdown log | `2be6a969f0ebd7abb635a3cf51e8d1286d7e625b8d4e8c38c86bf138c9cbfcd9` |
| RPC 及页面正文 / RPC and rendered page text | `e123749fa421f0242377cd0aba96eb752c92087efdecab95d462f30702d7dc3a` |

### 用户管理与 DOM 资产 / User-managed DOM asset publication

同一个 1100 px 原生 TLS 目录流程改用包含真实 `[panel]` 清单的本地插件，使用 Behavior 预览回执所列的 Core `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` 和内嵌 Leptos。浏览器用成功配对所得设备凭据读规范资产路径 `/tabs/qa-catalog-s6/1.0.0/ui/panel.mjs`。安装前为 `404`，安装后为 `200`、`text/javascript` 和匹配字节。匿名、停用和移除后为 `404`，重新启用恢复同一字节。浏览器和 Core 均退出 `0`。此轮跟踪真实管理操作的 HTTP 发布效果，挂载与卸载由上面的模块化浏览器回执覆盖。 / A real manifest with a `[panel]` declaration went through the same legacy catalog flow at 1100 px over native TLS. The tested Core is identified in the Behavior preview receipt. Using its paired device credential, the browser read the canonical asset path. It was absent before installation, served matching JavaScript after installation, returned `404` anonymously and after disable or removal, and returned the original bytes after re-enable. Browser QA and Core exited `0`. This run checked the management UI’s HTTP publication effects. The modular browser run above covers mounting and teardown. [Core 构建 / Core build](2026-11-30-nsh-s6-preview-bookmarks-receipt.md#回复行为书签--reply-behavior-bookmark)

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 两次可用态的模块字节 / Module bytes in both available states | `0841fcee2ca0a6ed6dcc20b11759943ff61e183a850381cdacbd85ee7f46a9d8` |
| 管理 RPC 与逐阶段资产响应 / Management RPC and per-phase asset responses | `8e396218b378155a13ca8c49392e52cd2c9d1378fc4d477fe97546a079c4b549` |
| 就地升级后的模块字节 / Module bytes after in-place upgrade | `cad459036f9a038a80f2d3a9f4acffce950d54f3dcee9024c3844e8af2a38232` |
| 就地升级 RPC 和版本化资产 / Upgrade RPC and versioned assets | `a74b59e889af94d5641b7ca60439eb6953a48b5cc6944c98ef4e3b48ed29bc76` |
| 浏览器与 Core 退出日志 / Browser and Core shutdown log | `9c5a5f61bdf6f4652cada788be70ccab0a7febd75ab9a8ba3c243dbe29a5c8c3` |

### 已挂载扩展撤销 / Withdrawal of a mounted extension

在 1100 px Chromium 和隔离的原生 TLS Gateway 中，从正式 `/extensions` 安装本地市场的测试模块。第二个同源页面使用 opt-in `panel-modular` 渲染资产。文档、浏览器配对、`panel.capabilities.snapshot`、模块发布及 SRI 加载使用真实 Gateway。仅测试页面覆盖了 opt-in JS/Wasm 文件并注入 loader 入口。为适配 Playwright 传输限制，测试 Wasm 去除调试节并关闭 compact imports。 / Chromium installed a local fixture module from the served `/extensions` page and opened it in a second same-origin tab using the opt-in modular renderer. The document, authenticated snapshot, publication and module load were exercised against the real Gateway. The fixture overlaid the opt-in assets and installed the loader entry for that tab.

管理页面每次禁用或移除后，规范模块 URL 立即变为 `404`。已打开的第二页在两次各 5 秒的观察期内均保留内容，计数为 `mounts: 1, unmounts: 0`。每次刷新建立新连接后，实际 snapshot 中已无该插件，页面没有再挂载。浏览器和 Core 退出 0。用户操作触发的即时卸载仍是迁移门槛。 / After each disable or removal, the canonical module URL returned `404`. The existing tab retained its content with one mount and zero unmounts in both five-second observation windows. After each reload, a fresh Core snapshot omitted the plugin and the page did not mount it. Browser and Core exited 0. Live teardown after a management action remains a cutover requirement.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `e57a165f78b7bc12100efe94708a77e629917b5208fb30b46c8447d8ad9a292a` |
| 模块化 Shell Wasm / Modular shell Wasm | `1c31e9bfb88ddcb1bebc3de1f704f8eb11819c1df6c7a0e67d8f40391ded12a8` |
| 管理与资产回执 / Management and asset results | `b8999661a22f748f05d9d806890175541c14858a4cae32f7da417ff522cc1ece` |
| 实际挂载与卸载计数 / Observed mount and unmount counts | `842f8ba686643d04801d1c5bea500c6a4a68a654331f82c846968fbd79a8ef4e` |
| Browser log | `9c5a5f61bdf6f4652cada788be70ccab0a7febd75ab9a8ba3c243dbe29a5c8c3` |
| Python fixture | `218596c761eaf4d3d47f3a3069d3861e7d51dc1e220076953e4d1cd366e3df21` |
| Browser fixture | `a6ba1ebcf7308e1e29be3e63ca157f7d0a6bf33281fde955099bb2403145262a` |

### 挂载期间撤回复验 / Withdrawal while mounted

模块化 Leptos 消费者在显式打开的社区扩展页每两秒读取当前身份和项目的 Core 快照。同一声明保持原挂载。管理员在另一页禁用或移除插件时，消费者各卸载一次，内容消失，随后 4.5 秒没有再次轮询。刷新后仍无发布声明。真实 TLS 管理页使用前述 Core，消费页加载单独构建的模块化资源。 / The opt-in consumer reconciles the mounted extension against the scoped Core snapshot every two seconds. Disabling or removing it in a separate management tab produced one mount and one unmount in each case. Polling stopped after withdrawal and reloading found no publication. The TLS test used the real management page and a separately built modular consumer.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 模块化 Wasm / Modular Wasm | `fe3d48b411334eb28d488fee4c547df5c79aef5ca5a5d30eaea0a4ded07a2aa0 `|
| 双页管理报告 / Two-tab management report | `7a8b950cd8e2a4280e607cf7946bebfbde70040e176b6f398eea991e0d16ddab `|
| Gateway 集成测试浏览器报告 / Gateway integration browser report | `62283082a6198bc2f376ba4f83d25324c105e87cb7041066c699a7e59187e3ec `|

构建基线为 `c44f5bb4cf532b04e502310f2f843196790f78e2`，Webchat Rust 补丁 SHA-256 为 `a3452b265f860abe1c184acea9320f967c53a6f030da5eefd7f7598101783b0a`。独立 Gateway 集成夹具与浏览器均退出 0。 / The build used this base and source patch. Both the independent Gateway integration fixture and its browser exited successfully.

### 同版本选择器升级 / Upgrade under the same selector

另一个宽屏夹具验证就地升级。更新本地市场索引和清单后，由独立、已配对的 operator WebSocket 调用 `plugin.marketplace.update` 和 `plugin.update`。Core 确认同一 `g:qa-catalog-s6` 从 `1.0.0` 到 `2.0.0`，`runtimeError: null`。旧资产立即返回 `404`，新资产返回 `200` 和匹配字节。再从页面移除，新资产回到 `404`，浏览器和 Core 退出 `0`。旧 Settings 页「刷新索引」调用市场索引 RPC，已验证的就地升级通过插件 RPC 执行。 / A separate wide run exercised in-place upgrade. An independently paired operator connection refreshed the local market and invoked `plugin.update` after the fixture index and manifest advanced. Core reported the same installed selector moving from `1.0.0` to `2.0.0` with no runtime error. The old URL returned `404` and the new URL served the expected bytes. Removing through the UI withdrew the new URL, and browser QA and Core exited `0`. The legacy Settings refresh action invokes the marketplace index RPC. The version replacement was verified through the plugin RPC.
