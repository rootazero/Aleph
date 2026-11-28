# NSH 浏览器 Panel 原生 TLS 与反代验收 / Native TLS and reverse-proxy acceptance

日期 / Date: 2026-11-28  
范围 / Scope: NSH 0.7.2 的 `/v1/panel/`、`/v1/session` 和 `/v1/ws`，通过 Gateway 原生 TLS 或受信任反向代理访问。 / Gateway native TLS and trusted TLS termination for the NSH 0.7.2 browser Panel.

## 实际浏览器往返 / Browser round trips

同一份 release Gateway 和 NSH Web 产物分别走原生 TLS 和独立的 Go TLS 终止代理。两次均由 Chromium 打开 Web 包，通过 Gateway 签发的配对票据建立同源会话，验证真实 health、sessions 和 capabilities，随后修改布局、重载并确认恢复。删除会话 Cookie 后，两次均回到配对界面。浏览器检查还覆盖资源 CSP、`nosniff`，以及会话 Cookie 的 `Secure`、`HttpOnly`、`SameSite=Strict` 和 host-only 属性。

Chromium paired with the real Gateway through each TLS entry, read live health, sessions, and capabilities, restored the edited layout after reload, and returned to pairing after cookie removal. The runner checked asset response headers and session cookie attributes in each run.

| 路径 / Entry | 命令 / Command | 回执目录 / Receipt |
|---|---|---|
| Gateway TLS | `python3 qa/nsh_s2_shell/run.py --web-only --server target/release/aleph-server --web 'interfaces/panel/out-web/Aleph Panel' --out <directory>` | `chrome-native.llL2MM/results/web-report.json` |
| TLS 终止代理 / Proxy | Same command with `--reverse-proxy` | `chrome-proxy.PTIbuw/results/web-report.json` |

- Gateway SHA-256 `ac1728dac69400faf6041414d73011f35c7a3c0f5abd0ef163d1c43a245d5c92`
- NSH Web `index.html` SHA-256 `e1deb61601e9f36e51a645b8203519cd9cfda1e96e7c3ff66c94bc7e84e6fa3b`

## 代理准入 / Proxy admission

Gateway 只接受已配置代理对 TLS 的确认，要求单值 `X-Forwarded-Proto: https`，并复用 Gateway 的客户端地址解析。会话交换和 WebSocket 升级继续要求请求 origin 和 Host 一致。应用测试检查未配置 NSH Web 包时仍由旧入口响应且不会签发 v1 会话 Cookie，直连、未受信任的代理、缺少或重复的协议头以及跨源请求均被拒绝，受信任的 TLS 代理能够加载 NSH 包并拿到会话 Cookie。

The focused test exercises route admission, immediate peer trust, forwarded scheme, and request origin, then checks that the allowed proxy request reaches the real session exchange. Both deployments used isolated loopback fixtures. Mobile browser and production ingress acceptance belong to the default-entry gates.

[QA runner](../../../qa/nsh_s2_shell/README.md) · [Deployment configuration](../../reference/DESKTOP_SHELL.md)
