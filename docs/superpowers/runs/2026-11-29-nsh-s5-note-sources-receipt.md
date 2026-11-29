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

## Memory 写入决定 / Memory write decisions

NSH Memory Nebula 的 **Show write decisions** 打开只读列表，复用旧 Curated 面板的 `memory.trace` 参数 `agent_id: "main"`、空 `target` 和 `max_results: 20`。Core 按调用者范围解析分区。关闭面板、断线或切换模块时回收结果。/ The read-only list uses the original Curated panel's base agent, empty subject filter and 20-row limit. Core resolves the caller's partition. Closing the list, disconnecting or leaving Memory clears the view.

165 项 NSH 测试、45 项 Web host 测试、类型检查和 Web 打包通过。390 px 直连 TLS 和受信反代均对真实 Core 发起一次按需查询，从隔离 SQLite 夹具读回 `over_budget` 和 `written`，外部分区记录未出现在 RPC 结果或页面中。关闭后两条记录都从面板移除。/ Both browser transports fetched on demand and showed the two fixture rows from the caller's partition. The foreign row was absent from the reply and UI. The fixture seeded diagnostic rows directly, so this run covers ledger reads rather than the write producer.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Existing Core | `071278ff72d6973e0faf9b267a2b559bb83c5af9d20fc8527601febcdedd6466` |
| Web `index.html` | `9c0694ecace5e0d01205db794756b8c41ff891c8482db24dc9fc6d9d1e6f99b8` |
| `/tmp/aleph-s5-write-ledger-direct/web-report.json` | `9128d5db078acf587d5a16c8cd5f3599bdfba8ac6915d6951ea7f7530723979b` |
| `/tmp/aleph-s5-write-ledger-proxy/web-report.json` | `d3b4793604a1f79712a0400f6d6191dc2b22c344bd5e0633e344364034ddab5b` |

## Curated Memory 条目和预算 / Curated Memory entries and budget

Memory Nebula 的 **Curated memory** 按需读取 `memory.curated.list`。Web v1 接入已有的只读方法，Core 仍按调用者分区解析 `agent_id: "main"`。列表直接显示 Core 给出的字符数、配额和旧格式状态。/ The candidate reads the existing Core snapshot on demand. The Gateway selects the caller's partition and provides the entry counts, budget and legacy-format flag.

166 项 NSH 测试、45 项 Web host 测试、类型检查和 Web 打包通过。390 px 直连 TLS 和受信反代从真实 Core 读回一个 4 字符的中文条目，Core 返回含分隔符的占用 7 字符。两条路径均验证外部分区条目隔离、关闭后内容消失。/ Both real browser transports verified the four-character entry, seven billed characters including the separator, foreign-partition isolation and cleanup on dismissal.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `8e9c81035ff04c6ccc127d1ec7a10c7988579c97cf43484e782e17e8091bca5f` |
| Web `index.html` | `7be005e7926bcdb18adf6654ec4ff16a69a6114ff829f995b84fa5bf47667d08` |
| `/tmp/aleph-s5-curated-direct/web-report.json` | `65e9e423614daa8d5a9d421e0227208ce50022764ffed487a6209c14bfdc21be` |
| `/tmp/aleph-s5-curated-proxy/web-report.json` | `9722d3cc53de6cf5b2cc46ddb44817d40215178689f697d2008244ae5c946110` |

## Curated Memory 编辑和删除 / Curated Memory editing and removal

NSH Panel 复用原 Panel 的 `memory.curated.replace` 与 `memory.curated.remove`。每次提交都带选中条目的原文，删除需要确认。Core 负责分区权限、匹配和预算判定，Panel 用 Core 回执更新列表。/ The candidate uses the existing replacement and removal methods with the selected entry's original text. Removal requires confirmation. Core resolves partition access, entry matching and budget, and its reply updates the list.

167 项 NSH 测试、45 项 Web host 测试、类型检查和 Web 打包通过。390 px 直连 TLS 与受信反代均验证超预算返回 `-32602` 且文件保持原样，正常替换后 `MEMORY.md` 内容与分隔符完全匹配，确认删除后文件为空。外部分区文件字节保持一致。/ Both 390 px TLS transports verified a rejected over-budget write, the exact replacement bytes and separator, an empty file after confirmed removal, and unchanged bytes in the foreign partition.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `9add6ae506549dc83b9ae2e0864b5c55196bb1a969a426bdb33364bca51aa756` |
| Web `index.html` | `13eaa7d6d9aed32c7920a775cef31e16cb8976f03df7291267bd92d9e7d90e56` |
| `/tmp/aleph-s5-curated-mutation-direct/web-report.json` | `c6134f89bb11a87a723748dc97449190be1982c40994af13da845df9098173a7` |
| `/tmp/aleph-s5-curated-mutation-proxy/web-report.json` | `63b2c8d677e5c0b7f3fdc4b10997f9abf60371f5f968a02e62fb83e4e2c19984` |

Profile 来源与原生桌面输入仍待验收。/ Profile sources and native input remain open.
