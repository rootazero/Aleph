# NSH General、Network 与 Browser 设置回执 / NSH General, Network and Browser settings receipt

General、Network 和 Browser 的旧设置书签已进入 NSH。页面通过既有 Core RPC 读取、校验和保存。窄屏 Network 显示当前连接，宽屏提供环境注册和移除。 / The General, Network and Browser bookmarks resolve to NSH. The views read, validate and save through the existing Core RPCs. Compact Network shows the active connection. Wide Network supports environment enrollment and removal.

- **General** 在四种浏览器形态保存 `zh`，刷新后读回配置和中文 UI。带真实 Terminal provider 的私有安装四次 `config.reload` 返回 `ok: true`。此前缺少安装资源的夹具收到 `ok: false`，UI 显示 Core 报告的失败子系统。 / All four browser cases saved `zh` and read back the setting and localized UI after refresh. With the real Terminal provider in the private installation, each reload returned `ok: true`. The earlier fixture that lacked the install resources returned `ok: false`, and the UI showed the failed subsystem reported by Core.
- **Network** 的宽屏用真实 RPC 注册离线节点，刷新读回，取消移除时未发起写入，确认后收到含原 `node_id` 和 `device_removed` 的回复。窄屏读取当前连接且没有节点写入。 / Wide Network enrolled an offline node through Core and read it back after refresh. Cancel left it intact. The confirmed request returned its `node_id` and `device_removed`. Compact Network read the live connection without node mutations.
- **Browser** 拒绝无效超时。有效值 `43` 保存到 `general.browser.playwright_cli.nav_timeout_secs`，刷新后读回，配置保留了现有策略字段。页面显示 Core 的重启判定。 / Browser rejected an invalid timeout. It saved `43` to `general.browser.playwright_cli.nav_timeout_secs` and read it back after refresh, with the existing policy fields present. The page displayed Core’s restart outcome.

## 实测输入 / Observed inputs

`qa/nsh_s2_shell/tls_query_handoff.py SERVER WEB OUT native|proxy 390|1100 --external-assets --general-settings|--network-settings|--browser-settings` 使用独立配置及配对主体。三项各跑四次。浏览器每次退出 0、未请求 Leptos 资源，Core 每次退出 0。受信代理夹具以预期的 SIGTERM 结束。 / The runner uses an independent profile and paired principal per case, with four cases per setting. Each browser check and Core exited 0 and the pages requested zero Leptos assets. The trusted proxy fixture terminated with its expected SIGTERM.

| 输入 / Input | SHA-256 |
| --- | --- |
| Core | `87a587814b72f4677bdcbf340867917a72f8bdc7dc935cc8c41d8aad4baf98a9` |
| General / Network NSH Wasm | `e1b91193397789db2c2bee7333e95e5084457e8d361c2eb26c2961d2905d85c0` |
| Browser NSH Wasm | `3ce47ba8b04c873ee9ffaa61ff57622afa650b8e4a98394a36f60139813e9006` |

| TLS 与宽度 / TLS and width | General report SHA-256 | Network report SHA-256 | Browser report SHA-256 |
| --- | --- | --- | --- |
| Native 390 | `86786eb30153778ac6a7770031573dd95a5453df8e8233166bedcf673e5a9e16` | `df6ab9684706a3dc6cf10b887c83a5463353a0b0b1832d076f001ad556ed0d20` | `7f12683a98f489485bb597210fe7f37d59bf27b57fabc9a4e8b01f65bcded714` |
| Native 1100 | `1935eef5dabd0723c4d058b0c68148671b80d63fc480a475b6e5828a16cc7cb9` | `d7a2a020740cb53fa994f0361cb923d0e43bc17a5158bfcba2a46eb6228258cb` | `d4ead1b9df87f13587da7d02b80e6e8f058e6f626bb75ca372f6695b163cd77f` |
| Proxy 390 | `b6671d9c0ac0d3dc6ca2ed33324644895a02e02fb127bb2d80a651f5cf73d8c5` | `2ac2c0c446dfabc71a4ac10124672fbebc9b957a7d5a6b81bdf81278426ec345` | `2244f6da741f37a8cad8baced808f2b94d17c212c76bcfc91cccbc824a306c94` |
| Proxy 1100 | `215786385b303fb82e6d78ae3adcf73b6f3aa1969ec946a2a448af38db6c9f3b` | `878ce9983449d1e8bc1f5c2dc9339240f5073ceda8b64d6b7decc03ed49a5a92` | `4996f883c4c72937d217cd8c133cb0e02e39466bd1606e53f41ae302458504da` |

本回执使用外置 NSH 资产和阶段 Core。最终发行整包须使用内嵌资产复验。 / This receipt uses external NSH assets and a phase Core. The final package gate reruns the cases against bundled assets.
