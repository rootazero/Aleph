# S6 候选 Canvas 目录 / Candidate Canvas library

日期 / Date: 2026-12-01. 隔离构建基线 / Isolated build baseline `1523b1c6c4024b82212ac528ecb6b4ddff13484b`, with the wide Chat and Canvas library changes. 合入前逐字节核对 Chat、Canvas 目录和文字协议入口。 / The integrated Chat, Canvas library, and Core RPC allowlist files matched the verified fixture source byte for byte.

宽屏 Chat 的 Canvas 目录使用已有 Core `canvas.list`、`canvas.create` 和 `canvas.apply`。改名携带 Core 版本和幂等键，过期版本由 Core 拒绝，刷新后读回最新标题。图形编辑器和素材读取继续使用旧工作区。 / Wide Chat's Canvas library uses the existing Core methods. Rename carries the revision and idempotency key, and a stale revision is rejected by Core. The legacy workspace continues to serve the graphical editor and assets.

真实 Chromium 在宽屏验证创建、改名、刷新读回和独立成员列表隔离。第二个窗口通过相同主体复现过期版本，收到 `-32031`，再读回已提交标题。390 px 保留 Chat 入口，未调用 Canvas RPC。 / Chromium verified creation, rename, reload, and separate member list isolation at wide width. A second window for the same subject received `-32031` for a stale revision and read back the committed title. The 390 px cases retained Chat and issued no Canvas RPCs.

| TLS / Width | Exit | Report SHA-256 |
| --- | ---: | --- |
| Native / 390 | 0 | `5525cc257147754204b0510119f68f06cd475d5df6311ed2c32156b5f9b279e6` |
| Native / 1100 | 0 | `08b0359895805bc115d655b3911eb23232e57b1216da1358db67f62d360ff67d` |
| Trusted proxy / 390 | 0 | `f916ac5841e5199518cd5b3dabdd2688b455db5e0c725a608c0b963daf3994d7` |
| Trusted proxy / 1100 | 0 | `3c4701633abf324ef8ace79bf06f9c3d1eb06654617bc496274a06f28424c483` |

| 产物 / Artifact | SHA-256 |
| --- | --- |
| Core | `1187f404279fc89c25763af8f79837c65e78c06854bf8fb17994ef92f79a843e` |
| NSH Web `index.html` | `0b7f6fb42109b4659f3bbcedadd0dc155e161ce413ad4f36283457e8537b8bcf` |

源码与浏览器回执位于本地忽略证据目录 `canvas-library-dir` 所指路径。 / Source and browser transcripts are in the ignored evidence directory identified by `canvas-library-dir`.
