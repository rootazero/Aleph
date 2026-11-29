# S5 Gateway 日志书签回执 / Gateway Logs bookmark receipt

候选 Web 包支持 `/v1/panel/#/dashboard/logs` 的首次打开与刷新。Web host 在启动时读取精确片段。确认 Gateway 主体及 Capability 布局后，共享 Shell 通过正常的 Overview 导航进入既有 `GatewayLogs`。该意图只消费一次。/ The opt-in Web package opens the existing `GatewayLogs` through the shared Overview on a fresh load or reload. The Shell consumes the initial route once after the Gateway confirms the subject and the capability layout is available.

Leptos 生产入口是 `/dashboard/logs`，由宽屏 Dashboard 路由及手机 Dashboard 选择视图。候选入口调用现有 `daemon.logs`，由 Core 按管理员权限判定。/ Production Leptos serves `/dashboard/logs` through the wide and phone Dashboard views. The candidate uses Core's existing administrator-only `daemon.logs` method. [Wide route](../../../interfaces/webchat/src/app.rs#L852) · [Phone view](../../../interfaces/webchat/src/platform/phone/dashboard/mod.rs#L63) · [Core method policy](../../../src/gateway/method_census.rs#L183)

## 验证 / Verification

- `just panel-tsx-test` 通过共享 Rust 用例、152 项面板用例、`nsh check` 和 45 项 Web host 用例。Web host 覆盖精确匹配和回退。4 项书签 Shell 回归覆盖配对前零日志 RPC、Capability 快照缺失和 Overview 禁用时保留正常布局、拒绝后可正常导航，以及身份变化后丢弃旧日志和挂起回包。/ The full suite passed the shared Rust cases, 152 Panel tests, type checking and 45 Web host tests. Four bookmark Shell regressions exercise pairing, capability availability, denial and late responses after an identity change.
- Chromium 两次运行均从全新 390 × 844 页面打开书签。两次均获得 HTTP 200 和 NSH WASM 所需 CSP。一个走 Gateway 直连 TLS，一个经 Core 配置受信的回环代理终止 TLS。Chrome 仅允许各次夹具的证书 SPKI。/ Both runs started at the bookmark in a fresh 390 × 844 viewport. Core served the real package with HTTP 200 and the NSH WASM CSP. The proxy run terminated TLS at a trusted loopback proxy. Chrome allowed only each fixture's certificate SPKI. [Replay](../../../qa/nsh_s2_shell/README.md#gateway-logs-bookmark--gateway-日志书签)

| 步骤 / Step | 实际 RPC 与页面 / Observed RPC and page |
|---|---|
| 配对前 / Before pairing | 页面显示配对表单，`daemon.logs` 发送 0 次。 / Pairing form, zero requests. |
| Owner 首次打开 / Owner cold load | `{ "lines": 100 }` 返回隔离 `aleph-qa-fixture.log` 的 INFO 和 WARN 两行，两行均可见。 / Both fixture lines returned and rendered. |
| 筛选 / Filters | `{ "lines": 100, "level": "warn" }` 和 `{ "lines": 50, "level": "warn" }` 各返回一行 WARN，页面仅显示 WARN。 / Both filtered responses and the page show only the WARN line. |
| 刷新 / Reload | 书签重新获取 `{ "lines": 100 }`，两行恢复。 / The bookmark issued a fresh unfiltered read and both rows returned. |
| 未知片段 / Unknown fragment | 刷新后 Overview 报告 Gateway healthy，日志请求数保持 4。 / Healthy Overview and zero additional log requests. |
| 同一浏览器改用 Member / Same browser, different subject | 清除 Cookie 后回到配对界面，再使用 member 票据。新的 `system.hello` 主体发出 `{ "lines": 100 }`，Core 返回 `-32000`。页面显示需要管理员权限，两条旧日志均消失。 / A fresh member ticket changed the confirmed subject. Core denied the read with `-32000`, the page showed the admin requirement, and both previous lines were absent. |

## 产物与环境 / Artifacts and environment

2026-11-29，macOS 27.2.1 (`26B131`) arm64，Chrome `158.0.8127.88`，NSH `0.7.2` (`0c29b5e`)，Rust `1.99.1`。Web 打包前确认 `wasm-bindgen` CLI `0.2.129` 与 `Cargo.lock` 一致。代理由 Go `1.27.3` 构建。/ Both Chromium runs used the same locked release Gateway and Web package. The wasm-bindgen CLI matched the lockfile. The proxy was built with Go `1.27.3`.

| 产物 / Artifact | 身份 / Identity |
|---|---|
| 源码 / Source | Base `6dd006fea069ee588db3366bb11a1055985cb676`, staged source and QA tree before receipt edits `605d65510d030879c3536f90016853db1b5e3c84` |
| `target/release/aleph-server`, `26.9.1`, Mach-O arm64 | `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` |
| Web `index.html` | `384146f3ac84931066878cb0d7cf009c0da1d0851dc9a1b1c77ab3c2b88ee7da` |
| Web `nsh.ae2eada607.wasm` | `ae2eada607317918779c7bc037a7d2ed5c12c4f0097d496354ade4ef9412bba1` |
| Web 包 / Package | `02edea43663a70ab088ee5af07f53fb05e05469adc91cfd2b62006e923bcf5da`，按相对路径排序的 120 个文件 SHA-256 清单摘要 / digest of the SHA-256 manifest sorted by the 120 relative file paths |
| 直连 / Direct `web-report.json` | `caf6c46cd0ba3851c7c9fc8e14595462c0af2c421703e9540d0f5314573ea4aa` |
| 代理 / Proxy `web-report.json` | `3b0d64bb6085b3d3a0a69f3de2929bd5a144fb9e7b2254398e28a9b55e085009` |

原始报告和页面截图保存在本机 `/tmp/aleph-s5-gateway-logs-qa/{direct-final,proxy-final}`。原生包、生产 URL 兼容与浏览器历史导航继续由对应 S5 门槛跟踪。/ Local evidence directories contain the reports and screenshots. Native packages, the production URL and browser history stay tracked in their S5 gate. [Production entry ledger](../plans/2026-11-28-nsh-panel-production-entry-ledger.md)
