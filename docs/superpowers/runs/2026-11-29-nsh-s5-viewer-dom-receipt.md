# S5 独立 Viewer 与 DOM ABI 验收 / Standalone Viewer and DOM ABI verification

在 macOS 27.2.1 ARM64 上，用隔离的 Gateway、HOME、浏览器 profile 和配对设备测试生产 `/viewer/browser`。测试模型只请求一次 `browser_open`，目标是公开示例页 `https://example.com/`。Gateway 签发每次检查使用的新 grant，Chrome 158.0.8127.88 运行独立 Viewer。每轮结束后停止测试 Gateway 并删除测试凭据文件。/ The production Viewer used a disposable Gateway, home, Chrome profile and paired device. The fixture model opened one public example page. Each check used a fresh Gateway-issued grant, and the fixture credential file was removed on exit.

| 验收 / Check | 结果 / Result |
| --- | --- |
| 独立入口与只读边界 / Standalone entry and read-only scope | `standalone-same-target`、`control-all-entries` 和 `grant-boundary` 均退出 0。独立页显示实际 JPEG 帧，传输同源，页面无输入控件，grant 片段从地址栏清除。/ The same-origin standalone page displayed a real frame, exposed no input controls and scrubbed the grant fragment. |
| 撤销 / Revocation | 证实画面已出现后，通过 `browser.viewer.grant.revoke` 撤销该 grant，Core 返回 `revoked: true`。`revoke-live` 验证 DOM 移除画面并显示关闭状态。/ The live frame disappeared after Core confirmed revocation. |
| 目标生命周期 / Target lifecycle | 未修改的 `lifecycle-driver.cjs target-destroy` 和补充测试均通过。仅有一个 tab ID 与绑定目标匹配，关闭该 tab 后收到同一资源和目标的 `target_closed` 事件，补充轮测得 7 ms，Viewer 随即移除画面。/ Both runs closed the exact bound target and observed the matching closure event and DOM teardown. |
| DOM ABI / DOM ABI | 从 `d36fb019e` 构建 Leptos Shell 和 Terminal pilot，运行 `panel-spike.spec.ts` 的 `artifact ABI` 组，5 项通过。验证了测试发布件的完整性校验、Blob URL 回收、实际 loader 的两处挂载和卸载、缓存重入，以及缺包时不占用 DOM 根节点。/ The built artifacts passed all five ABI checks, including verification before import, Blob URL release, both mount roots, cleanup, cached reentry and missing-entry handling. |

Viewer 首轮用 loopback 测试页时，`browser_open` 返回 private-network 拒绝，因此没有资源事件。最终轮使用公开示例页并保留私网限制。DOM 结果来自测试发布件和独立 ABI 服务器，真实 Gateway 上已发布扩展的安装、授权和撤销仍待验收。/ The initial loopback fixture was denied before it produced a resource. The public example passed with private-network blocking enabled. The DOM fixture covers the artifact ABI. Published-extension installation, authorization and revocation on a live Gateway remain open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| macOS `aleph-server` | `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` |
| Leptos Shell WASM | `9dfc8b7c726d12da647fdafcb88aae989d0ddf524c1d7fe82247a135cec7b4ab` |
| Terminal pilot WASM | `443e934d048020f1d0bcb1b782b590e39d3fddf8dba477674e351bb2c6690468` |
| `/tmp/aleph-s5-viewer-public.log` | `fbd47c7bf67d35965c0fdc8acab37420b719cbafe9e823d4526877c2aa2b1fd0` |
| `/tmp/aleph-s5-viewer-cases.log` | `1c8abcaa6ca9b14ac6a82ff4ee82cdcea78a59f928b40929e426e9e2b685883a` |
| `/tmp/aleph-s5-dom-test.log` | `72c21a18559b29098a38630ddbd3430bdb06ad5abab9152f410b429ce38065f8` |

保留 Gateway 的独立 Viewer 及其资源，保留 Leptos DOM loader 直到真实扩展的消费者门槛通过。/ Retain the Gateway Viewer and its assets, and keep the Leptos DOM loader while the published-extension gate remains open.
