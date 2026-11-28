# NSH 0.7.2 升级验证 / Upgrade verification

2026-11-28 · `refactor/nsh-panel-full` · `e90bb2436` · NSH `0.7.2 (0c29b5e)`

## 已验证入口 / Verified surfaces

| 入口 / Surface | 结果 / Result |
|---|---|
| macOS arm64 · 生产 WebView / Production WebView | 试验包通过 `codesign --verify --deep --strict`。生产 Local 加载 Chat，关闭隐藏窗口，用 `open -a` 重新打开时复用同一窗口。 / The locally signed package verified, loaded Local Chat, and reused the same window after hide and reopen. |
| macOS arm64 · opt-in TSX | 接入 [NSH #3528](https://github.com/longbridge/nsh/pull/3528) 后，104 项 shell 测试通过，S3 富转录与连续性分别通过。后者覆盖设置往返、历史、滚动、输入法和 Gateway 重启。 / The backported build passed 104 shell tests and separate S3 rich and continuity runs. |
| 浏览器 / Browser | `just panel-tsx-web` 使用与 Cargo lock 匹配的 `wasm-bindgen-cli 0.2.129` 构建。Chromium 通过 S2 配对、布局与失去 Cookie 后的恢复，以及 S3 浏览器连续性验证。 / The bundle built with the matching wasm-bindgen CLI and passed the S2 and S3 Chromium scenarios. |
| Ubuntu 24.04.5 arm64 · 生产宿主 / Production host | `cargo build --locked -p aleph-nsh-shell` 及 88 项 shell 测试通过。Openbox/Xvfb 中出现一个 1180×800 的 Aleph 窗口，WebKitGTK 从回环夹具加载内容，EWMH 关闭请求隐藏窗口，进程继续运行。精简镜像的临时 AppArmor 测试配置允许 WebKit 启动 sandbox，测试结束后卸载。 / Native build and 88 tests passed. A single shell window loaded loopback content and stayed resident when hidden by the window manager. |
| Windows 11 ARM64 · x64 宿主 / x64 host | x64 程序通过交叉检查，并在 Windows 客体运行 `--help`、88 项 shell 测试和 4 项 Named Pipe 测试。交叉链接的 QA 构建局部设置 `-DZSTD_NO_INTRINSICS`。客体只有服务会话时，交互窗口、WebView2 和关闭路径仍待验收。 / The x64 binary and tests ran in the guest. Window QA requires a signed-in Windows desktop session. |

## Linux 原生嵌入探针 / Linux inline embedding probe

在同一 Ubuntu 客体，用相同 NSH JS bundle 和 GTK 父窗口测试 `AppView::load`。夹具通过 host callback 确认 JS 已挂载，`wmctrl -lp` 按进程确认窗口数量。 / The same bundle and GTK parent were used for both runs. A host callback proved the JS mount and the window manager listed windows by process.

| Linux AppView | JS host callback | 窗口数 / Windows |
|---|---:|---:|
| 发布版 0.7.2 / Published 0.7.2 | 通过 / Pass | 2 |
| 临时回补 `with_inline_root` / Temporary inline patch | 通过 / Pass | 1 |

发布版对嵌入式 AppView 使用默认 engine context。探针只对 `standalone == false` 的 AppView 设置 inline root。这个结果覆盖 Linux GTK 嵌入边界，Aleph 的 Linux TSX Chat 与 Windows 视觉验证属于后续放行项。 / The temporary patch set inline root for embedded views. Full Linux TSX Chat and Windows visual evidence remain release gates.

[完整迁移设计 / Full migration design](../specs/2026-11-28-nsh-panel-full-migration-design.md) · [S3 验证 / S3 verification](../../../qa/nsh_s3_chat/README.md)
