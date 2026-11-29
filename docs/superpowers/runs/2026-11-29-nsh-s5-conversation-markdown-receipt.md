# NSH S5 会话文件 Markdown 预览 / Conversation file Markdown preview

**2026-11-29 · 候选入口 / Candidate entry** `/v1/panel/` → Chat → Conversation files

旧 Panel 的 `PreviewTarget::Text` 按媒体类型区分 Markdown 和纯文本。NSH 在同一会话文件面板用 Core `artifacts.read_text` 的 `mime_type` 做相同区分。Markdown 在 NSH `TextView` 中渲染，HTML 和 MDX 关闭。纯文本维持原样，Core 截断提示保留。/ The candidate follows the original Panel’s MIME-based distinction. It reads the selected artifact through the existing session-scoped RPC, renders Markdown in NSH `TextView` with HTML and MDX disabled, preserves literal text, and retains the truncation indication. [原入口 / Original entry](../../../interfaces/webchat/src/components/artifacts/preview.rs) · [候选组件 / Candidate component](../../../interfaces/panel/modules/chat/ConversationFiles.tsx)

- `just panel-tsx-test` 通过 164 项 NSH 测试、类型检查与 45 项 Web 宿主测试，`just panel-tsx-web` 完成打包。/ 164 NSH tests, type checking, 45 Web host tests and Web packaging passed.
- 实际 Chromium 390 × 844 测试覆盖直连 TLS 和受信反代。两条路径均核对三项会话文件、列表无下载 URL、纯文本显示、Markdown 标题与加粗文本、指定会话和文件 ID 的真实 Core 回执，以及原始 Markdown 字节归档。/ Both 390 × 844 Chromium runs checked three scoped rows, absence of download URLs, literal text and formatted Markdown, the real Core reply for the requested session and artifact, and the original bytes archived by Gateway.
- 直连 / Direct `/tmp/aleph-s5-markdown-preview-direct2/web-report.json` · SHA-256 `1105550c738a04ed1156c50537af8de81f8d4d3a1ba60dbc0f32b3cd7fd1b998`.
- 受信反代 / Trusted proxy `/tmp/aleph-s5-markdown-preview-proxy2/web-report.json` · SHA-256 `e0f70b1d836a6eec83a3a7541550612f06503df64915c5bb9baaa33b98e4cd6d`.
- Core SHA-256 `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` · Web index SHA-256 `8e53614383853889e6d8efdef84e085db8ba904956b4a4716b078fec1426ceec`.

## PNG 与 JPEG 预览 / PNG and JPEG preview

Core `artifacts.read_image` 在读取前复用会话可见性检查，单次最多读取 256 KiB。它检查 PNG/JPEG 的格式和声明尺寸，每边最多 4,096 像素，总计最多 8 Mi 像素。Panel 从同一会话的 RPC 回执渲染图片，关闭预览时清除图片。/ Core reuses the session visibility check before reading at most 256 KiB. It checks the PNG or JPEG format and declared dimensions, capped at 4,096 pixels per side and 8 Mi pixels in total. The Panel renders the image from the scoped RPC response and clears it when the preview closes.

- `just panel-tsx-test` 通过 168 项 NSH 测试、类型检查和 45 项 Web 宿主测试，`just panel-tsx-web` 完成打包。Core artifact handler 与 store 各通过 15 项测试，覆盖跨会话读取拒绝、损坏文件、SVG 和超限数据。/ Panel checks and Web packaging passed, along with 15 Core artifact handler and 15 artifact store tests.
- 两次 390 × 844 Chromium 运行都核对真实 Core 请求的会话与文件 ID、回执中的原始 PNG 字节、浏览器解码和关闭后的清理。列表和预览均未发放下载 URL。/ Both Chromium runs checked the exact session and artifact IDs, PNG bytes, browser decoding, cleanup on close, and the absence of download URLs.
- 直连 / Direct `/tmp/aleph-s5-conversation-image-direct/web-report.json` · SHA-256 `d86d99a571cc2fd26404bf6af28e1dec075abaa38798540eb24de4c0af304547`.
- 受信反代 / Trusted proxy `/tmp/aleph-s5-conversation-image-proxy/web-report.json` · SHA-256 `015cdafd41e46290853be1b7b78ee83bed4f5489da7cf2e2c86f02641f210ccc`.
- Core SHA-256 `552b57cad82c760ba2cbde65b29eb68851e53557bac7e3f1d0dd77d61623a50c` · Web index SHA-256 `bed39818405e8321355175b644afdd211cf5a7878928d196509a8cf6c743175d`.

第二轮双路径验收沿用同一 Core 和 Web 包，核对四个文件的归档字节、PNG 与 JPEG 各自的文件 ID 和 MIME、浏览器解码为 1 × 1，以及返回列表或关闭后清理。/ On the same build, both paths also checked the four archived files byte for byte, each raster response’s ID and MIME type, 1 × 1 browser decoding and teardown.

- 直连 / Direct `/tmp/aleph-s5-conversation-jpeg-direct/web-report.json` · SHA-256 `5b36d44a3c2ab6374ccc57158d4133e543f99ec0953cf25379ffdabd4dbb87dc`.
- 受信反代 / Trusted proxy `/tmp/aleph-s5-conversation-jpeg-proxy/web-report.json` · SHA-256 `62c5598d78d9d2ecf4b0f6fb1fc6d94c613eaf69bcf7475a846c8b4437f01636`.

## macOS 原生预览 / macOS native preview

在 macOS 27.2.1 arm64 上，从同一真实 Core 的 Sessions 打开包含四个已归档附件的会话。通过原生窗口依次预览 PNG 和 JPEG，再分别返回文件列表。测试将截图内嵌的显示器 ICC 配置转换为 sRGB，两个预览的中央裁剪区域各有 1,318,896 个匹配像素，返回后均为 0。测试核对了 Web 和桌面会话的主体，Gateway 正常退出。/ On macOS 27.2.1 arm64, Sessions opened the conversation with four archived attachments from the same real Core. Native window actions opened each raster preview and returned to the file list. After converting the capture’s embedded display ICC profile to sRGB, the central crop contained 1,318,896 matching pixels for each preview and zero after each return. The Web and desktop subjects matched and the Gateway exited successfully.

- 本地调试宿主 / Local debug host SHA-256 `f7b55d25722169ba711f3c43b9a26fbfe85a3dba6afe15314d5b836f6755b627`。
- 原生报告 / Native report `/tmp/aleph-s5-native-image-proof8/report.json` · `05a9df8ef9491d222d5c3b831c411e689feaeb7008ec8daf8e836bfaa68b569c`。
- 预览截图 / Preview captures `native-png.png` · `1f2402b22b94e1f1b8d1c33e41b2cb13dccea9fa51c9c03dbbd59d746803c644`，`native-jpg.png` · `04f4fbc8a205abe0316d72251d3d6f4feaaae2b43e1bcc72fc2e436055323917`。
- 两次返回截图相同 / Both return captures share SHA-256 `3950adc090ed479e26ca901c87647b60d621056943e39bd043435c5b465430b5`。

下载、GTK 与 Windows 原生图片预览，以及签名安装包验收仍待完成。/ Downloads, native image preview on GTK and Windows, and signed installer verification remain open.
