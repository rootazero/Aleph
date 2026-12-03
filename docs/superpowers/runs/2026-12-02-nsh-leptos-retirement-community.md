# 社区 DOM 的 NSH Web 验收 / Community DOM on NSH Web

旧 `/panel/community-live/fixture` 书签进入共享 NSH。Core 按当前主体、项目代次和已发布快照读取同一份入口。NSH 在隔离 iframe 内校验摘要和声明后挂载模块。夹具通过真实指针聚焦、键盘输入及 Core 停用、恢复和卸载，观察每次挂载对应一次释放。此回执覆盖 Web；原生 WebView 和版本替换仍在后续矩阵中。

The legacy bookmark opened the NSH module. The fixture exercised project- and revision-scoped reads, digest and declaration validation, a sandboxed iframe, pointer focus, keyboard input, and Core disable, re-enable and uninstall. Each of the two successful mounts emitted one unmount. This receipt covers Web. Native WebView and version replacement remain part of the later matrix.

- Exact bundled Core SHA-256 `232a8396f16d728290a5acf9aae54d9b172ef0fb837b861ce98f635dd4558477`.
- External NSH Web Wasm SHA-256 `60ed2c8015bb586571173962b04330b0367700a6228af0482e4f77f11ee05c5f`.
- Each run read six ordered chunks, received an authorized `sessions.list` result, denied undeclared `health` inside the bridge, and exercised the real module UI. Keyboard input was checked after a pointer click. The browser issued zero Leptos loader or Wasm requests. Chromium and actual Core exits were 0 in all five cases.

| Transport | Width (px) | Browser report SHA-256 |
| --- | ---: | --- |
| Private loopback | 1100 | `57dce2d040277e9b9bc7e2cae4f7ad58fb11201c8ca1a4a12e616c17931e9d70` |
| Native TLS | 390 | `0da0ea5376348bb5d39d0a2bdbf1bfda81feac993b2028ad1284443c5397fb51` |
| Native TLS | 1100 | `978e3c6cb79e236452591e916600bef64a0680bdb47944fad1b4ec5959c7ad62` |
| Trusted reverse proxy | 390 | `6fd0413423f6569b3ac415090975aee0dc657a781c5157ade1d8e3b1bdd67bd4` |
| Trusted reverse proxy | 1100 | `9bbf02761f1284100b79915eb432f5d18ba19f9e884dbe40e576d7edad91c517` |

同一 Core 和 Web 包另用独立浏览器上下文配对普通成员。在原生和代理 TLS 的两种宽度下，成员均加载已发布模块、通过桥接读取 `sessions.list`，并收到 Core 对 `extensions.installed` 的 operator 权限拒绝。四次 Chromium 和 Core 均退出 0。

A separately paired member loaded the published module and read `sessions.list` through its scoped bridge. Core denied `extensions.installed` with its operator privilege error. Chromium and Core exited 0 for both widths over both TLS transports.

| Transport | Width (px) | Member browser report SHA-256 |
| --- | ---: | --- |
| Native TLS | 390 | `46397766c4c18289e7560e0ac0b85e494aced8a98f2aba6ca4f8bb74514da34a` |
| Native TLS | 1100 | `4059ec0780cf23969fc44b6152b117e7c65c2d9a1b591aed4007d522d62da626` |
| Trusted reverse proxy | 390 | `9f733dc800291c75767467f8e05d9207a4ff6969f53ab2dbddbfacab47028a4f` |
| Trusted reverse proxy | 1100 | `5a37a877621c5186c09694dc58092566f9c7f0865b1746a571c450868853689b` |

复跑使用生产安装目录下的合成社区模块、隔离 Core 和真实 Chromium。选择传输和宽度，每次使用新输出目录。明文回环用 `loopback 1100 --lifecycle`。

Reproduce using the synthetic module installed under the production plugin root, an isolated Core and real Chromium. Select the transport and width for each row and give each case a fresh output directory. Use `loopback 1100 --lifecycle` for the cleartext case.

```sh
python3 qa/nsh_s2_shell/community_module.py "$server" "$web_assets" "$fresh_evidence" \
  native 390 --lifecycle --member
```
