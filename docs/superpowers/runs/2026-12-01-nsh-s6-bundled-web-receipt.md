# S6 内嵌 NSH Web 资源 / S6 bundled NSH Web assets

发行工作流在 Ubuntu 24.04 使用 NSH 0.7.2 和锁定的 wasm-bindgen 0.2.129 构建一份 Web 包。三个发行 Core 构建从同一工作流产物读取资源。`bundled-web-panel` 将包编进 Core，并允许 `gateway.panel_web_dir` 指向独立开发包。`gateway.panel_web_root` 继续控制根入口。

The release workflow builds one Web package on Ubuntu 24.04 with NSH 0.7.2 and the locked wasm-bindgen 0.2.129. Each release Core embeds that workflow artifact. An explicit `gateway.panel_web_dir` can select a development package. `gateway.panel_web_root` controls the root entry.

本机隔离版本启用 `bundled-web-panel`，配置中省略 `panel_web_dir` 并显式开启根入口。真实 Chromium 在 390 px 和 1100 px 经原生 TLS 与受信反代分别收到同源 `307`、匹配发行包 SHA-256 的 `application/wasm`、安全 Cookie 及 `/v1/ws` 响应。片段导航和刷新进入 Chat。`/?panel=legacy`、`/terminal`、`/more/alerts`、`/extensions`、`/settings/plugins` 各返回包含旧 Wasm 加载器的 HTML。四次 Core 均正常退出。

The local isolated build enabled `bundled-web-panel`, omitted `panel_web_dir` and opted into the root entry. At both widths and TLS paths Chromium received the same-origin `307`, the expected `application/wasm` bytes, the secure cookie and `/v1/ws` responses. The fragment and reload opened Chat. All five retained URLs returned HTML containing the legacy Wasm loader. Each Core exited cleanly.

| 产物 / Artifact | SHA-256 |
| --- | --- |
| Feature-enabled Core | `662f7273088e5420cac54c68dcbc49d0549981b5b70d9c80a1282ffbc01dd219` |
| Embedded index | `23eaae78595ff12e3557aacc16011ddae490bebfa24765c9ec558b850f7a76ec` |
| Embedded Wasm | `09fb2346c29046306c5a5ceecec563f8f7723389f3df518e8a09ee63c6708f5c` |
| Native TLS · 390 | `6ff012af67b366af35fe86ef1def484015ac6714c72b24e06e68fe51246f437a` |
| Native TLS · 1100 | `c99bb9412c58dced8ae6dafdc03f5645365297d9775dd49279409037613f7d0c` |
| Trusted proxy TLS · 390 | `c18487ff5273a79df330905e2ded06c9e8743cf33bca50017661ad32a04ca13d` |
| Trusted proxy TLS · 1100 | `c6f449675bcc4a3fd0f84377dad87dcce552a867297d39fd7fa11e517b5cad3a` |

隔离构建以 `1cb2dcc14` 为底。工作流 YAML 通过解析，打包脚本通过 Bash 语法检查。三平台正式候选包仍需按当前提交构建、签名并复验。 / The isolated build is based on `1cb2dcc14`. The workflow YAML and Bash script passed syntax checks. The three packaged release candidates still require a build, signature and verification from the selected source.

## 增量重建 / Incremental rebuild

使用仓库锁定的 `rust-embed` 8.13.0，在同一个 Cargo 目标目录验证资源更新。旧构建脚本复用可执行文件，漏掉新增的嵌套资源。启用 `bundled-web-panel` 时跟踪整个资源目录后，增量构建内嵌新增和更新的字节，并移除旧文件。

An isolated release fixture used the repository's locked `rust-embed` 8.13.0 and reused one Cargo target directory. The original build script reused the executable and omitted a newly added nested asset. Tracking the asset directory when `bundled-web-panel` is enabled let the incremental build embed the new and updated bytes and remove the deleted file.

| 运行输出 / Run output | SHA-256 |
| --- | --- |
| Missing new asset with the original script | `0ad783cbc77e43583cfe5ce94e8d47dde852f4aa88c4d1b68c1e58c6fbf4e4dc` |
| Added and removed assets with directory tracking | `bf3cb0bcaaebec6302f296c972fedd7d11a860349ccef44a671888061904f453` |
| Nested content update with directory tracking | `718c6bb88cdb07bc3e8ed2f1f958cc8c6b3d2ce0686894d8840fd0734267c382` |
