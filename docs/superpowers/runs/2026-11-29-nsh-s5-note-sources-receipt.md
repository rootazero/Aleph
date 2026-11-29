# NSH Memory 笔记来源 / Memory note sources

**2026-11-29 · S5 · NSH 0.7.2 · Core 与候选 Web 包 / Core and candidate Web package**

Memory Nebula 和 Vault 共用的笔记详情新增 **Show sources**。打开后用笔记的实际分区和路径调用 `memory.trace`，参数为 `kind: "note"`、`exact_partition: true` 和 `max_results: 20`。界面展示 Core 记录的来源路径、事实标注、原始证据及不完整和截断状态。关闭或切换笔记会丢弃旧结果。Web v1 接入原有 Core 处理器，RPC 走 Query lane。/ The shared note detail opens recorded provenance on demand using the exact partition and note path. It displays source paths, fact annotations, evidence excerpts and completeness indicators. Closing the view or switching notes discards the previous result. Web v1 uses the existing Core handler on the Query lane.

`just panel-tsx-test` 通过 164 项 NSH 测试、类型检查和 45 项 Web host 测试。回归检查了按需请求、精确分区、来源与证据渲染和切换 Agent 后的清理。`cargo build --locked --bin aleph-server` 与 `just panel-tsx-web` 通过。/ The regression tests verified on-demand invocation, exact partition selection, rendering and cleanup on Agent change. Both builds passed.

用 `qa/nsh_s2_shell/run.py --web-only --nebula normal` 在 390 px Chromium 通过 Gateway 直连 TLS 和受信反代各验收一次。个人分区 `main__u-owner` 与组织分区 `main` 中选择同一路径 `reference/nebula-000`。两个请求分别使用精确分区，显示各自的可用或缺失来源。切换时旧来源消失，页面没有呈现外部分区夹具。/ Both real browser transports verified exact partition requests for the same note path, their distinct source statuses and removal of the previous source row. The foreign fixture stayed absent from the page.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core `target/debug/aleph-server` | `071278ff72d6973e0faf9b267a2b559bb83c5af9d20fc8527601febcdedd6466` |
| Web `index.html` | `33fb3c4696448bb7b868cc59edc8ec1d49bf33be44f18a8a04840b7afadd04c1` |
| `/tmp/aleph-s5-note-sources-direct/web-report.json` | `144367bb58469a4117c794268ddac923e3c6bb08ccdfc1cceaeef69c0fc744bf` |
| `/tmp/aleph-s5-note-sources-proxy/web-report.json` | `2e7dbce89f3822949bfb1114559e7351f78f830c9133bde1e958ea100ab507fe` |

## Vault 原始记录反向追溯 / Vault raw-record reverse trace

原始记录详情复用 `MemoryProvenance`。按 **Show provenance** 后用记录的 `agent_id` 和 ID 请求 `kind: "raw"`，展示引用笔记与原始证据。关闭、切换或离开记录时清理结果。/ The raw-record detail reuses `MemoryProvenance` and sends `kind: "raw"` for the displayed record's exact partition and ID. It shows citing notes and raw evidence, then clears them when the record closes or changes.

`just panel-tsx-test` 通过 164 项 NSH 测试、类型检查和 45 项 Web host 测试。`just panel-tsx-web` 通过。390 px 双 TLS 路径使用 `--memory-raw --nebula normal`，同时复验笔记来源。Core 为组织记录返回一条引用与摘要，为切换后的个人记录返回摘要和零条引用。夹具中的外部分区引用未显示。/ Both transports also reran the note-source checks. Core returned one citation and an excerpt for the organization record, followed by an excerpt and zero citations for the personal record. The foreign fixture stayed absent.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Web `index.html` | `dfba3d02962d541aad9f86d6eb63eff33af3269022452e87d1048cd0ba00b75a` |
| `/tmp/aleph-s5-raw-provenance-direct-final/web-report.json` | `0f1101c383e80f808de1d3d790ef45c5a36d936cb89ea29ee085f9eb8fbe851a` |
| `/tmp/aleph-s5-raw-provenance-proxy-final/web-report.json` | `1d0175999d43857f66bf859f3b887b376fca5ba09cde8212b33a7e7002973095` |

Profile 来源、写入审计和原生桌面输入仍待验收。/ Profile sources, the write ledger and native desktop input remain open.
