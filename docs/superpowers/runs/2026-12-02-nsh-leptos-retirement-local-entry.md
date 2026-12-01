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

源快照 `799d6208d048ee9b3a8f2d8defb4afd1dddaca25` 的 Git tree 为 `e461c78999ca84884729822b88189de72a645fb5`。两个 gitlink 匹配退役基线。/ Both installed packages below use the same source snapshot, tree and baseline gitlinks.

| 平台 / Platform | 整包 SHA-256 / Archive SHA-256 | 真实效果 / Observed result |
| --- | --- | --- |
| macOS arm64 | `40db4c7824dad58ac7a2c0ff932dcfa58a082809c666ab919ed951a72fb69117` | 原生窗口显示连通；使用真实退出菜单停止子进程并释放端口。 / The connected native window stopped its child and released the listener through the quit menu. |
| Windows x64 MSVC | `d10533574fac3f1ca876f104c6497538ac87918989bc78dd7c4888a826d81f29` | `zou` Console Session 1 的 Limited 任务读取可见 NSH Chat、发送文字并确认消息出现。关闭窗口隐藏宿主且 Core 保持健康。任务退出 0，随后清理。 / The unelevated interactive task observed visible NSH Chat and a sent message. Closing hid the shell while Core remained healthy. The task exited 0 and was removed. |

Windows 出现可见编辑框、聚焦窗口与 `0804` 键盘语言后，实体按键测试仍缺少组合和提交事件。该结果退出 1。Linux GTK/IBus、Windows Save As、桌面 Remote、SQLite 原始值和签名整包回退仍有各自的实装验收。原 S6 的两个显式 `false` 配置继续抑制各自的入口重定向，最终删除旧 fallback 时仍需记录各自的兼容行为。/ The physical Windows Pinyin run exited 1 when preedit and commit events were absent with the focused composer and the `0804` keyboard language. GTK/IBus, Windows Save As, Remote desktop, raw SQLite values and signed rollback retain independent installed gates. The two explicit S6 opt-outs continue suppressing their redirects during coexistence. Their final behavior belongs to removal validation.
