# S6 原生会话文件保存 / Native conversation-file saving

日期 / Date: 2026-12-01. 在 macOS arm64 的隔离资料和真实桌面会话中，从候选 Native Chat 附件、送出、进入会话文件和预览，再通过系统保存面板验收两次。第一次取消，目的地没有生成文件。第二次保存后读回 26 字节，与原附件 SHA-256 相同，目的目录无暂存文件，Core 正常退出。 / In an isolated macOS arm64 desktop session, the fixture attached and sent a file from native Chat, opened it from the conversation files, and exercised the system save dialog twice. Cancel left no destination file. Save produced 26 matching bytes, left no staging file in the destination directory, and shut down Core cleanly.

同一隔离 Core 还通过独立 Unix socket `/v1` 客户端回读现存会话的附件分块，返回的 26 字节相同。桌面目的地来自系统选择器，宿主校验面板绑定和当前连接，在目的目录暂存并原子落盘。Core 沿用会话归属检查，以及现有 ArtifactStore 的上限。浏览器继续通过同源下载入口保存。 / A separate Unix socket `/v1` client read the 26 matching bytes from the same Core and session. The desktop uses the system picker, validates the surface binding and current connection, and stages and atomically writes in the destination directory. Core applies session ownership and the existing ArtifactStore bound. The browser retains its same-origin download route.

| 项目 / Item | SHA-256 |
| --- | --- |
| Core release | `89abbbe874b9ad43e8da51f48fd396f9c8c3aa6e102820528ee1c9613701c245` |
| Native TSX host | `cfbbce9f1c98ea8f2919e603df66fcbe51c41fe8dcf608e998f90f7a62feec7a` |
| Fixture and saved file | `c6da9683618e71879f3674efd2eadf5428be0a97ec6db7c16c777df870e645a5` |
| Desktop report | `54e9a469932f3371e339f9dfe17d78d006a8e215582880a03fad408e9541692d` |
| Save readback | `0aa69c4825c4322349d15f67fde0707a47ed9b7fe4d3681e9d582667f0c9858a` |
| Standalone IPC readback | `36162d93fc2da84046fd1392d29786cbf8a629fb86471b40cca56c61e8f4b790` |
| Core focused test log | `e9152d19ad7a164d23d69dc5a25c8c94faa7b56288cad5386f9989d391f8ff2f` |

隔离实测退出 `0`，当前 Web host 单测 48 项通过。合入后的 Core 定向测试也退出 `0`（1 项通过），验证会话授权、首尾分块的响应大小、跨主体拒绝和越界偏移。macOS 实测证据位于 `native-artifact-save-dir` 所指的本地忽略目录。 / The isolated fixture exited with `0`, and all 48 current Web host tests passed. The focused Core test passed after integration and verified session authorization, first and final chunk bounds, denial across subjects and an out-of-range offset. macOS evidence is in the ignored directory identified by `native-artifact-save-dir`.

## Debian-test 整包 / Debian-test archive

从 Ubuntu 24.04 x86_64 整包 `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f` 启动 Debian 13.8 的原生 GTK Panel。通过 GTK 文件对话框选取 27 字节附件，发送后从会话文件打开 Save As。第一次输入唯一文件名并取消，目的地无文件。第二次确认后回读相同字节，目的目录无暂存文件。宿主退出后回收了自有 Core。 / The Ubuntu 24.04 x86_64 archive at `cda5c86359d014ddb00f0dbe8d9a3cd09da0152f` opened the native GTK Panel on Debian 13.8. The fixture attached and sent 27 bytes through the GTK dialog, then opened Save As from the conversation files. It entered a unique filename and cancelled, leaving the destination absent. The second attempt wrote identical bytes and left no staging file. Quitting the host reaped its owned Core.

| 项目 / Item | SHA-256 |
| --- | --- |
| Linux archive | `3ce04debe052d4b2a7573e68e75507a0999c073ba4735aca42c26966676c2f46` |
| Packaged Core | `46cf0946c8eb4195c92e72f820e8385254fa7b36fa37ca0d575bdb36f1cf7ed7` |
| Fixture and saved file | `063f36dc757821978b4fe896ec965cb74d9a02316ced716badd1835ad601e973` |
| GTK transcript | `54c4b88bd0c0d45e088647b7d41e8ec0c2ba1954aa042a54552f3784f350c0c0` |

`same-source-stage-dir` 下的 `debian-save-v13.exit` 记录退出 `0`。 / `debian-save-v13.exit` under `same-source-stage-dir` records exit `0`.

## Windows-test 最终整包 / Final Windows-test archive

`zou` Session 1 用最终 ZIP 连接独立 loopback Core。真实 Chat 归档 44 字节附件后，Remote 原生会话文件打开两次 Windows Save As。第一次取消，原路径无输出且按钮恢复。第二次向系统文件名控件提交选定目的地，关闭后读回字节一致，无临时文件。关闭了测试进程和监听端口。 / Under `zou` in Session 1, the final ZIP connected to an isolated loopback Core. A real Chat archived a 44-byte attachment. Two system Save As attempts verified cancellation, recovery of the Save button, byte-identical output at the chosen path and removal of staging files. Fixture processes and listeners closed.

| 项目 / Item | SHA-256 |
| --- | --- |
| Fixture and saved file | `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3` |
| Windows transcript | `f1c4d66579eb7ba94973d1895444b0797dbb9d02b3b30639fdb250dfb86f771b` |

[最终整包与 Core / Final ZIP and Core](2026-12-01-nsh-s6-final-package-receipt.md)
