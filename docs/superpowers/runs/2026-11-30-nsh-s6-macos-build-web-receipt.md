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

正式旧 URL 矩阵另行验收。两次把 390 px 与 `--gateway-logs` 同时启动的试跑均在清除 Cookie 附近多收到一条 `daemon.logs` 帧，请求计数 5 对 4。上表将起始视口与日志场景解耦。macOS Remote 夹具的 `security add-trusted-cert` 超过等待时间，按 SHA-256 精确清理测试证书后复核已不存在。当前 macOS 原生 Remote、日志专项与签名安装升级门槛仍待验收。 / The formal URL matrix remains open. Two phone runs combined with the Gateway Logs scenario each observed one extra log frame during the cookie-loss check. The viewport matrix controls width independently. The native Remote run stopped at certificate trust approval and the test certificate was removed by fingerprint. Remote, the log scenario, and signed install/upgrade still require evidence.
