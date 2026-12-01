# NSH 本地入口阶段回执 / NSH local entry slice receipt

本轮将普通明文回环和 Windows Local WebView2 接到共享 NSH。在实际监听地址与对端都为回环时，Core 仅接受精确的 literal Host，并在有副作用的浏览器入口校验同源。显式转发信息或配对凭据拒绝进入明文本地通道。受信代理和原生 TLS 保持配对会话契约，Windows Local 直接打开 `/v1/panel/`。/ Plaintext loopback and Windows Local WebView2 now use the shared NSH entry. Core admits the plaintext transport only on a loopback listener with a loopback peer and exact literal Host. Browser operations require same origin, and forwarded or paired credentials cannot use local admission. Native TLS and trusted proxies retain the paired-session contract.

## 浏览器与 Core / Browser and Core

- 真实 Chromium 从内嵌资源启动。`/` 返回 307，NSH Wasm 内容与打包文件相等。Chat 在刷新后仍可见，`/v1/ws` 返回同一个本地身份。旧入口带查询与 fragment 时也可进入 Chat。明文配对请求返回 403，过程中未写 Cookie。非 literal Host、跨源、转发头和配对凭据均遭拒。浏览器与 Core 退出均为 0。/ The bundled Panel rendered and reloaded Chat with the same local identity. The legacy bookmark reached Chat, the Wasm matched the packaged bytes, and the plaintext boundary checks passed. Browser and Core both exited 0.
- 原生 TLS 与可信代理各以 390 px 和 1100 px 实测。旧设备接续四套通过。旧 `bt` 链接兑换、真实安全 Cookie、刷新、存量会话优先、票据在新会话一次兑换与重放拒绝四套通过。/ Both widths passed under native and proxied TLS. Device migration and legacy ticket handoff preserved the live session and rejected replay.
- 入口相关 Gateway 子集在浏览器本地身份绑定前完成 18 通过、1 忽略。绑定后项目选择子集 9 通过，覆盖本地与已配对设备选择隔离和所有者停用。/ The Gateway entry subset passed 18 with one ignored before the local project-selection binding. With that binding in place, all nine project-selection tests passed, including separation from paired devices and owner deactivation.

| 对象 / Object | SHA-256 |
| --- | --- |
| 内嵌资产的候选 Core / Bundled candidate Core | `d6dc699d4bca57e48e356940f014db7732be220d3499b35ae374d48038b363e1` |
| 实际加载的 NSH Web Wasm / Loaded NSH Web Wasm | `ece8e4a52236d8d1af720e9224680f2ccbe60f56611f56f5fe0142fe7fe4334f` |
| 运行报告 / Loopback report | `037e72c7c03a4b2041182139251a454c99cec951333aeef32c14e7e2ddb092be` |

使用 `just panel-tsx-web` 生成 NSH Web 产物，按发行 workflow 将产物放入 `target/nsh-web-panel/`，再以 `cargo build --locked -p alephcore --bin aleph-server --features bundled-web-panel` 构建内嵌版。/ Build the Web assets with `just panel-tsx-web`, stage them in `target/nsh-web-panel/` as the release workflow does, and build the bundled Core.

```sh
python3 qa/nsh_s2_shell/plain_loopback.py "$SERVER" target/nsh-web-panel "$OUT" --bundled
RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib gateway::panel_project_context::tests::
```

## 已安装窗口 / Installed windows

源快照 `799d6208d048ee9b3a8f2d8defb4afd1dddaca25` 的 Git tree 为 `e461c78999ca84884729822b88189de72a645fb5`。三个整包的两个 gitlink 均匹配退役基线。/ All three installed packages use the same source snapshot, tree and baseline gitlinks.

| 平台 / Platform | 整包 SHA-256 / Archive SHA-256 | 真实效果 / Observed result |
| --- | --- | --- |
| macOS arm64 | `40db4c7824dad58ac7a2c0ff932dcfa58a082809c666ab919ed951a72fb69117` | 原生窗口显示连通；使用真实退出菜单停止子进程并释放端口。 / The connected native window stopped its child and released the listener through the quit menu. |
| Windows x64 MSVC | `d10533574fac3f1ca876f104c6497538ac87918989bc78dd7c4888a826d81f29` | `zou` Console Session 1 的 Limited 任务读取可见 NSH Chat、发送文字并确认消息出现。关闭窗口隐藏宿主且 Core 保持健康。任务退出 0，随后清理。 / The unelevated interactive task observed visible NSH Chat and a sent message. Closing hid the shell while Core remained healthy. The task exited 0 and was removed. |
| Debian 13 x86_64 | `8972917f70f84ff4b345d89d7873993387407b33b8b0def247e230465ac05216` | GTK 原生窗口经 AT-SPI 和 IBus libpinyin 实际选字，随后从 SQLite 读到仅提交一次的中文消息。隐藏窗口后 Core 保持健康，停止后检查进程与端口均已回收。构建与实装夹具均退出 0。 / The native GTK fixture selected Chinese text with IBus libpinyin and read exactly one committed message from SQLite. The hidden-window Core stayed healthy, then shutdown reclaimed its process and listener. Build and installed fixture both exited 0. |

Debian 整包在固定 Ubuntu 24.04 amd64 镜像 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9` 内构建。首次 rustc 被内核 OOM 终止，重试使用本夹具专属的 12 GiB ext4 swap，构建完成后复核已移除。实际运行在仅隔离网络的 namespace 内启用 loopback，再用 `runuser -u zou` 保持 UID。GTK 感知和 IBus 验收复用 `qa/nsh_s3_chat/run_linux.py` 的 `exercise_ime`。真实 HTTP `/` 返回 307 并加载 NSH。Core SHA-256 `4649b872b0a5b7bf2b9f7d740b731350bf5b7e54fc2766962672e5b63406fe58`，实装日志 SHA-256 `4e8e0a68d0b57cfb458edc79ff9def613463cff5cf6d65f317b29f4ef4d45d39`。/ The pinned Ubuntu build retried after a kernel-confirmed OOM with fixture-owned swap, which was removed at exit. The installed probe kept `zou`'s UID in a private network namespace with loopback up and used the tracked GTK `exercise_ime` helper. The real HTTP root redirected to NSH.

Windows 出现可见编辑框、聚焦窗口与 `0804` 键盘语言后，实体按键测试仍缺少组合和提交事件。该结果退出 1。Windows 中文消息的 SQLite 原始值、Save As、桌面 Remote 和签名整包回退仍有各自的实装验收。原 S6 的两个显式 `false` 配置继续抑制各自的入口重定向，最终删除旧 fallback 时仍需记录各自的兼容行为。/ The physical Windows Pinyin run exited 1 when preedit and commit events were absent with the focused composer and the `0804` keyboard language. Windows SQLite readback, Save As, Remote desktop and signed rollback retain independent installed gates. The two explicit S6 opt-outs continue suppressing their redirects during coexistence. Their final behavior belongs to removal validation.

## Dashboard 书签 / Dashboard bookmarks

启用 `panel_web_preview_bookmarks` 时，旧 `/dashboard/overview` 和 `/dashboard/subagents` 跳转到各自的 NSH 路由。候选 Core SHA-256 为 `01293383d78254e7e59baac56249bbd949c425d16617ec8035fb4a87017a9f18`。两条路由在实际 Chromium 首次打开和刷新后分别显示健康状态和可见会话内的子代理空态，触发真实 `health` 和 `subagent.tree` RPC，加载旧资产次数为零。上一版候选 Core 未重定向这两条路径。/ With the S6 bookmark option enabled, both old URLs reached their exact NSH routes. Chromium verified the displayed state and real RPCs on navigation and reload with zero requests for legacy assets. The preceding candidate failed the redirect check.

同一跟踪夹具用默认模式复验票据接续，用 `--dashboard-bookmarks` 独立复验路由。八套运行和各自的 Core 均退出 0。/ The tracked fixture runs ticket handoff by default and exercises the routes separately with `--dashboard-bookmarks`. All eight runs and their Core processes exited 0.

```sh
python3 qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" target/nsh-web-panel "$OUT" native 390
python3 qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" target/nsh-web-panel "$OUT" proxy 1100 --dashboard-bookmarks
```

| TLS / Width | 票据接续报告 SHA-256 / Ticket handoff | 书签报告 SHA-256 / Dashboard bookmarks |
| --- | --- | --- |
| Native / 390 px | `fe5f040ba1356f2350ac0111eea22fbdb33fc7d4ae41cea9bf205b7194b69e70` | `2d7c9550c9c206ac2525ab72443b0c4f51bd71e8ebd748d3115aeb710b3c5d6f` |
| Native / 1100 px | `b50655bc90151c08bb781eebdc30adae5ccdee8db52595e05a53eb24167cfa9f` | `db45a01103079bbd2f4c12bb776c9fdcad6e27c0a17dbf4e179823cfd1324b6d` |
| Trusted proxy / 390 px | `3231f1021230897df16199b527b886eb5c420e57a19c0c9df20534bc8f7f20e9` | `a05c675e7263ce25985bf89b09565927faead4a1eab6a60737b82aa26a1e26dd` |
| Trusted proxy / 1100 px | `8394416bbd36a8202935b99cd15a14affc53aff58f4fc0cc98e96d6f0d602a2b` | `de4cbbf22f4859b676f5053c74bcc210e9613fb6a293e7bb862ef9818c8d942f` |
