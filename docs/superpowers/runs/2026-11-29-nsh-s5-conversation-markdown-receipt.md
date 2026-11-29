# NSH S5 会话文件 Markdown 预览 / Conversation file Markdown preview

**2026-11-29 · 候选入口 / Candidate entry** `/v1/panel/` → Chat → Conversation files

旧 Panel 的 `PreviewTarget::Text` 按媒体类型区分 Markdown 和纯文本。NSH 在同一会话文件面板用 Core `artifacts.read_text` 的 `mime_type` 做相同区分。Markdown 在 NSH `TextView` 中渲染，HTML 和 MDX 关闭。纯文本维持原样，Core 截断提示保留。/ The candidate follows the original Panel’s MIME-based distinction. It reads the selected artifact through the existing session-scoped RPC, renders Markdown in NSH `TextView` with HTML and MDX disabled, preserves literal text, and retains the truncation indication. [原入口 / Original entry](../../../interfaces/webchat/src/components/artifacts/preview.rs) · [候选组件 / Candidate component](../../../interfaces/panel/modules/chat/ConversationFiles.tsx)

- `just panel-tsx-test` 通过 164 项 NSH 测试、类型检查与 45 项 Web 宿主测试，`just panel-tsx-web` 完成打包。/ 164 NSH tests, type checking, 45 Web host tests and Web packaging passed.
- 实际 Chromium 390 × 844 测试覆盖直连 TLS 和受信反代。两条路径均核对三项会话文件、列表无下载 URL、纯文本显示、Markdown 标题与加粗文本、指定会话和文件 ID 的真实 Core 回执，以及原始 Markdown 字节归档。/ Both 390 × 844 Chromium runs checked three scoped rows, absence of download URLs, literal text and formatted Markdown, the real Core reply for the requested session and artifact, and the original bytes archived by Gateway.
- 直连 / Direct `/tmp/aleph-s5-markdown-preview-direct2/web-report.json` · SHA-256 `1105550c738a04ed1156c50537af8de81f8d4d3a1ba60dbc0f32b3cd7fd1b998`.
- 受信反代 / Trusted proxy `/tmp/aleph-s5-markdown-preview-proxy2/web-report.json` · SHA-256 `e0f70b1d836a6eec83a3a7541550612f06503df64915c5bb9baaa33b98e4cd6d`.
- Core SHA-256 `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` · Web index SHA-256 `8e53614383853889e6d8efdef84e085db8ba904956b4a4716b078fec1426ceec`.

图片预览、下载和原生包验收仍待完成。/ Image preview, downloads and native-package evidence remain open.
