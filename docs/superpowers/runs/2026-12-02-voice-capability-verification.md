# Voice conversation Capability verification / 语音会话 Capability 验证

2026-12-02 · `refactor/voice-capability` · macOS arm64

## Process lifecycle / 进程生命周期

`python3 -B qa/nsh_voice/lifecycle.py --server <trusted-install>/aleph-server --idle` started an installed Core against controlled speech and Chat endpoints. `voice.status`, `capabilities.describe` and text Chat all left the provider cold. Concurrent Classic WebSocket and Desktop IPC synthesis shared one provider process with 13,984 KiB of RSS. The fixture observed reap after 123.0 seconds, including process shutdown. The configured idle window is 120 seconds.

受控后端测试验证了冷启动、状态读取、能力发现和文字 Chat 均未拉起语音进程。Classic WebSocket 与 Desktop IPC 并发合成共用一个进程，测得 RSS 为 13,984 KiB。空闲配置为 120 秒，测试在 123.0 秒观察到进程退出并回收。

A second run verified that admin restart reaped the worker before returning. A config patch to disable Voice cancelled a pending synthesis and reaped the worker before returning. Disabled Desktop IPC synthesis was rejected while text Chat succeeded. Re-enabling left the worker cold, authorized speech launched it again, and Gateway shutdown reaped it. Two runs of `lifecycle.py --artifact-failure` verified that a missing or checksum-altered worker was rejected before a backend request.

另一次运行验证了管理员重启和配置停用均等待进程回收。停用取消了进行中的合成，拒绝 Desktop IPC 的新语音请求，文字 Chat 继续可用。重新启用后保持冷态，由下一次授权语音请求启动进程，Gateway 退出时完成回收。缺失和摘要不符的制品均在访问后端前被拒绝。

## Coverage / 覆盖范围

| Surface / 范围 | Observed evidence / 实测证据 |
|---|---|
| Worker and wire / 进程与协议 | `cargo test --locked --offline -p aleph-generation-api -p aleph-voice-provider-ipc -p aleph-voice-provider` passed 309 unit and 17 doc tests. `cargo tree --locked --offline -p alephcore --edges normal` showed the API and IPC crates in Core’s normal dependencies. The worker implementation is a separate binary. / 309 项单元测试和 17 项文档测试通过。Core 的常规依赖包含 API 与 IPC，提供器实现作为独立二进制交付。 |
| Core / 核心 | Both production binaries passed `cargo check --locked --offline`. The focused Core suites passed 118 checks covering voice runtime, typed ingress, configuration, provider dispatch and authorization. / 两个生产二进制通过编译检查，Core 定向套件共通过 118 项检查，覆盖运行时、类型化入口、配置、提供器分派与授权。 |
| macOS archive / macOS 归档 | NSH 0.7.2 built the native Panel package. `codesign --verify --deep --strict` passed before extraction. The lifecycle fixture passed from the extracted `Aleph.app` and measured 13,968 KiB of worker RSS. / NSH 0.7.2 构建了原生 Panel 整包，解包前通过签名验证。解包后的 `Aleph.app` 通过生命周期测试，提供器 RSS 为 13,968 KiB。 |
| Browser / 浏览器 | Chromium passed TSX turn completion, TSX Chat cancellation, Classic turn completion and all four Classic streaming fixtures (`stream-healthy`, `stream-empty`, `stream-late-ack`, `stream-limit`). / Chromium 通过 TSX 完整回合、TSX 取消 Chat、Classic 完整回合，以及 Classic 流式成功、空结果、迟到接纳和录音上限四个用例。 |
| Release fixtures / 发行夹具 | `python3 -B -m unittest discover -s scripts/tests -p test_nsh_package.py -v` passed 12 checks with two platform-dependent skips. The Windows package stub and the standalone installer test both checked the selected Voice artifact. / 发行夹具通过 12 项，按平台跳过两项。Windows 打包桩及独立安装脚本测试均检查了选中的语音制品。 |
| Windows / Windows | Release jobs verify the archive payload and installer payload when available. This run recorded no Windows process or RSS measurement. / 发布任务检查归档载荷，并在生成安装器时检查安装载荷。本次无 Windows 进程或 RSS 实测。 |
| Linux / Linux | The release job runs the lifecycle fixture against the extracted application. This run recorded no Linux process or RSS measurement. / 发布任务对解包后的应用运行生命周期夹具。本次无 Linux 进程或 RSS 实测。 |

The browser cases use synthetic audio and controlled backend responses. Hardware microphone, operating-system offline recognition and vendor production accounts need independent evidence. / 浏览器用例使用合成音频和受控后端响应。真实麦克风、系统离线识别和供应商生产账户需要独立证据。

Two RPC census checks still report existing source-scan discrepancies for `artifacts.read_chunk`, `voice.stream.finish`, and the `capabilities.desktop.` admin prefix. The focused authorization suite passed. / 两项 RPC 清单检查仍报告现有的源码扫描差异，涉及 `artifacts.read_chunk`、`voice.stream.finish` 和 `capabilities.desktop.` 管理员前缀。定向授权套件通过。

[Current architecture / 当前架构](../../reference/FEATURE_LOCATOR.md) · [Release / 发布](../../reference/RELEASE.md) · [Lifecycle fixture / 生命周期夹具](../../../qa/nsh_voice/lifecycle.py)
