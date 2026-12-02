# NSH Chat 上下文与思考块 / NSH Chat context and settled thoughts

在原生 TLS 和受信反向代理下以 390 px 验证。Chat 显示夹具报告的 112 个 token。刷新后由 Sessions 重开相同 Core 会话，校验 `chat.history` 的原始 token 与窗口字段，再检查新会话清除旧测量值。

At 390 px on native TLS and a trusted reverse proxy, Chat displayed the fixture's 112 tokens. After reload, Sessions reopened the same Core conversation. The probe checked token and window values in `chat.history` and confirmed that a new conversation cleared the previous reading.

同一个真实 Core 驱动本地确定性模型夹具生成已完成思考块。只有点击 Thought blocks 才发出 `trace.by_runs`，响应仅含一个已授权运行的持久化引用与原文。中文翻译使用 Core 公布的模型目的地与修订，关闭阅读器后原文退出可见视图，两条路径都未收到实时 `stream.reasoning`。

The real Core and a deterministic local provider produced a settled thought block. Opening Thought blocks issued one `trace.by_runs` request and returned the persisted reference and text for one authorized run. Chinese translation used the destination and revision advertised by Core. Closing the reader hid the source, and neither transport delivered live `stream.reasoning`.

| 输入或报告 / Input or report | SHA-256 |
| --- | --- |
| Core with settled thought RPCs | `acf8367cbe9c16eb900de0289fee5ba9738f800abcff385a9f56cdc5dcad9e6a` |
| NSH engine for thoughts | `6ea0717bf5438fb7bc26b8fc7ff9540acf18898553bd7bc8194e910564efba75` |
| Thoughts, native TLS | `ac4bf2a4ab045c1de8ce20df4a7cada3a2340c7af1dda8904b77c18dbeabc87e` |
| Thoughts, trusted proxy | `ff9e7143d4303a454f53764d04ec17e94c75c8a3fabf22b5108937c0f08d917c` |
| Occupancy, native TLS | `ec1869bde0cb22043e85f1823e404caabe277fa085af54dd24b72989d7158aae` |
| Occupancy, trusted proxy | `d8bf9d0b373ce013bb8fa93da1929378929760c9bab090abf8c19835113d7e12` |

`qa/nsh_s2_shell/run.py --web-only --viewport-width 390`，分别加 `--chat-model` 或 `--settled-thoughts`。代理场景另加 `--reverse-proxy`。四组实际浏览器与 Core 均退出 0。尚需在最终发行整包复验。 / Run `qa/nsh_s2_shell/run.py --web-only --viewport-width 390` with `--chat-model` or `--settled-thoughts` and add `--reverse-proxy` for the proxy cases. The browser and Core exited 0 for all four runs. The final release packages require another run.

## 像素伙伴 / Pixel companion

Chromium 在隔离的明文回环入口显示原像素图案。新浏览器存储组导入 `aleph-pixel-companion=off` 后隐藏图案，通过 Appearance 恢复显示，再次加载仍保留偏好。`qa/nsh_s2_shell/plain_loopback.py <core> <web> <out> --appearance` 的浏览器和 Core 均退出 0。共享偏好 24 项及 Web host 50 项测试通过。

Chromium rendered the original sprite on private loopback. A fresh browser context imported `aleph-pixel-companion=off`, hid the sprite, enabled it from Appearance and retained the change after reload. The browser and Core exited 0 for `qa/nsh_s2_shell/plain_loopback.py <core> <web> <out> --appearance`. The 24 shared preference tests and 50 Web host tests passed.

The report SHA-256 is `33cf49e63a327a9b325c0e7bf94acc84b5c99e4f933278742206279e86d9f243`. The served NSH engine SHA-256 is `e4b657b3a2f79aebadeb90a2a8f4c2d617ef8354d29adb9b102868406eab4da6`.

## 单次调用缓存命中 / Per-call cache hit rate

真实 Chromium 以 390 px 分别连接原生 TLS 和受信代理。在隔离供应商返回 100 个输入 token 与 300 个缓存读取 token 后，两端显示 `Cache 75%`。进入新会话后读数清空。此前的 NSH 构建在同一检查处失败。两组候选浏览器及 Core 均退出 0。

At 390 px Chromium showed `Cache 75%` through both native TLS and a trusted proxy after the fixture provider reported 100 input tokens and 300 cache reads. Opening a new conversation cleared the value. The prior NSH build failed at the same assertion. Both candidate runs and their Core processes exited 0. Reproduce with `qa/nsh_s2_shell/run.py --web-only --viewport-width 390 --chat-cache`, adding `--reverse-proxy` for the second transport.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| NSH engine | `9ad5044ee0b0777e2242c934221f29853bb886e28d9cecb7b7203f35702ebd75` |
| Native TLS report | `26225dfa94bf8454a35af2b4e304eaaac51f4db52d65283468d876d55c2259a9` |
| Proxy TLS report | `5bf50ef3aa00668847fccccbe17032cb1d5f06afc79301671df65f49f0435008` |

## 运行中止原因 / Run halt detail

真实 Chromium 在 390 px 上分别连接原生 TLS 和受信代理。夹具让 Core 达到三次迭代上限，实际 `stream.run_complete` 返回 `budget_exhausted_partial_result` 和 `hit_max_iterations`。Chat 显示 `Run ended: hit max iterations`，切换到新会话后标签消失。两组浏览器及 Core 均退出 0。

Chromium reached the three-iteration Core cap through native TLS and a trusted proxy at 390 px. The actual completion event contained `budget_exhausted_partial_result` and its `hit_max_iterations` detail. Chat displayed `Run ended: hit max iterations` and cleared it on starting a new conversation. Both browser and Core processes exited 0. Reproduce with `qa/nsh_s2_shell/run.py --web-only --viewport-width 390 --chat-halt`, adding `--reverse-proxy` for the second transport.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `a39b3663199667a233e52391ebb2355c5e77c1aa62b8e6af42cefee921930f36` |
| NSH engine | `27aa41556e13ea8296e3ec529b8cd6982fedc15828ad628ad7b754f35cb575cc` |
| Native TLS browser report | `9f999e068425514d42d8271277835b39cb321e0ae2c55a2b8401a75075a113be` |
| Proxy TLS browser report | `a25ba10cc5f53c58bc3fd65307b01fca95c5cadfaf1ff7a6a302c3aa3d169658` |

## 会话导出 / Conversation export

同一会话通过现有授权和下载路径导出完整 HTML 与 Markdown。390 px 的 Chromium 在原生 TLS 与受信代理下实际下载两种文件，读回原始提问和回复。两种请求带相同的会话身份及各自幂等键。旧 Core 能导出 HTML，Markdown 检查失败。候选浏览器和 Core 两端退出 0。

The session exported complete HTML and Markdown through the existing authorized artifact path. At 390 px Chromium downloaded and read both formats through native TLS and a trusted proxy, including the original prompt and reply. The requests used the same session and separate idempotency keys. The preceding Core exported HTML and failed the Markdown check. Both candidate browser runs and Core processes exited 0. Reproduce with `qa/nsh_s2_shell/run.py --web-only --viewport-width 390 --conversation-exports`, adding `--reverse-proxy` for the second transport.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `f1dbffc8d13f8c6eddec2cfe867e2467d60b3a78beaed51f8c97b78a6b3b3f75` |
| NSH app | `1c688c099b96b3f14b93d956f4d2e6dd52424c58467d2c4eea8ecda0ab95d804` |
| Native TLS browser report | `d547ab5111c7abf25d5bee9ad2085d919732a5e5549be2984747502331fa7c46` |
| Proxy TLS browser report | `a294929d15163eeadd0b96042d14e025955192f4889405e85658a66dcccd646d` |
