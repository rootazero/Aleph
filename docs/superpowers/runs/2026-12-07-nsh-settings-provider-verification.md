# NSH Providers 恢复验收 / NSH Providers restoration verification

历史界面取自 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 `interfaces/webchat/src/platform/wide/views/settings/providers/`。性能和回归基线为 `afe3b2f12b`。macOS 和 Gateway Web 使用同一套 NSH TSX，目录、配置、验证、默认项和订阅状态由 Rust Core 返回。 / The historical UI comes from the pre-Capability Providers views. The regression and performance baseline is `afe3b2f12b`. macOS and Gateway Web run the same NSH TSX. Rust Core supplies the directory, configuration, verification, default, and subscription state. [差距分析与实施计划 / Gap analysis and plan](../plans/2026-12-07-nsh-settings-provider-restore.md)

| 历史入口 / Historical entry | 现行实现 / Current implementation |
| --- | --- |
| `mod.rs`、`picker.rs`、`provider_row_card.rs` | Providers 标题、预设与别名搜索、键盘选取、订阅和已配置目录、默认与已验证徽章。宽屏自动选中配置，窄屏由目录进入详情。 / Providers title, preset and alias search, keyboard selection, subscription and configured directories, and independent default and verified badges. Wide screens select a configured row automatically. Compact screens open details from the directory. |
| `detail_panel.rs` | 直接编辑协议、端点、密钥和启用状态，保存有序模型和高级参数。提供连接测试、模型发现、默认项、删除和订阅操作。原 NSH 只读详情及二次 Edit 入口由同一详情表单接替。 / Inline protocol, endpoint, key and enablement editing, ordered models, advanced settings, connection tests, discovery, default selection, deletion and subscription actions. One form replaces the former NSH summary and secondary Edit entry. |
| 逐模型覆盖 / Per-model overrides | 支持历史模型限制、输入类型、推理、价格，以及基线的逐模型显示名称与端点。更新保留编辑器未展示的已存配置。 / Supports historical limits, input modalities, reasoning, pricing, and the baseline’s per-model display name and endpoint. Updates retain saved configuration outside the editor’s fields. |

采样参数使用 `clear_sampling` 表达显式清除，旧客户端省略 `top_p` 或 `top_k` 时继续保留已存值。保存、删除和默认项操作通过 RPC 回读核对。 / `clear_sampling` expresses an explicit reset. Omitting `top_p` or `top_k` still preserves saved values for older clients. Save, delete and default operations confirm the result through RPC readback. [共享布局 / Shared layout](../../../interfaces/panel/shell/ModelSettingsLayout.tsx) · [Providers](../../../interfaces/panel/shell/GatewayProviders.tsx) · [模型覆盖 / Model overrides](../../../interfaces/panel/shell/ProviderModelOverrides.tsx) · [协议 / Protocol](../../../shared/protocol/src/providers/wire.rs)

## 生产 UI 源码行数 / Production UI source lines

| TSX 或 TS 文件 / TSX or TS file | `afe3b2f12b` | 候选 / Candidate |
| --- | ---: | ---: |
| `GatewayProviders.tsx` | 538 | 610 |
| `ProviderModelOverrides.tsx` | 0 | 112 |
| `ModelSettingsLayout.tsx` | 116 | 188 |
| `ListFilter.tsx` | 71 | 82 |
| `GatewayGeneration.tsx` | 400 | 397 |
| `GatewayReranking.tsx` | 355 | 354 |
| `GatewayEmbeddingProviders.tsx` | 417 | 414 |
| 合计 / Total | 1,897 | 2,157 |

以同一组路径统计物理行数。增加的代码覆盖历史条件表单、模型顺序、逐模型字段、回读验证及预设键盘操作。Generation、Rerank 和 Embedding 复用字段组件。 / Physical line counts cover the same paths. Added code covers the historical conditional forms, ordered models, per-model fields, readback confirmation, and keyboard handling in the preset picker. Generation, Rerank, and Embedding share the field component.

## Web 与 macOS 对照 / Web and macOS comparison

基线与候选使用相同 Gateway 二进制、隔离配置、测试记录和 1100 × 760 窗口。每个宿主和页面各执行 10 次打开、10 次保存。Providers 保存同一字段 `base_url`，每次写入可区分的环回地址。Web 通过重新打开详情核对持久值，macOS 读取实际配置文件。打开时间截至目录数据可见，保存时间截至成功反馈。p95 使用最近秩。Web RPC 计数取中位数，计数窗口延长至界面就绪或保存反馈出现后 250 ms。 / Baseline and candidate used the same Gateway binary, isolated configuration, fixture records and 1100 × 760 window. Each host ran ten opens and ten saves per page. Providers saved the same `base_url` field with distinct loopback URLs. Web reopened details to confirm persistence, and macOS checked the written configuration. Timing ends when directory data is visible or the save receipt appears. The table reports nearest-rank p95 and median Web RPC counts through 250 ms after the corresponding UI signal. [复跑方法 / Replay instructions](../../../qa/nsh_prefs/README.md)

| 宿主 / Host | 页面 / Page | 打开 / Open p50 / p95 (ms) | 打开 RPC / Open RPC | 保存 / Save p50 / p95 (ms) | 保存 RPC / Save RPC |
| --- | --- | ---: | ---: | ---: | ---: |
| Web | Providers | 9.5 / 294.6 → 36.5 / 293.1 | 3 → 2.5 | 51.8 / 103.3 → 72.3 / 223.2 | 3 → 3 |
| Web | Generation | 12.7 / 52.8 → 20.8 / 63.7 | 4 → 4 | 110.1 / 125.4 → 64.8 / 117.4 | 2 → 2 |
| Web | Rerank | 16.0 / 40.8 → 14.3 / 44.7 | 2 → 1.5 | 61.4 / 111.0 → 54.6 / 91.2 | 2 → 2 |
| Web | Embedding | 30.1 / 36.0 → 32.4 / 41.2 | 3 → 3 | 50.5 / 85.7 → 56.3 / 259.3 | 2 → 2 |
| macOS | Providers | 209.3 / 395.1 → 285.1 / 430.1 | — | 330.1 / 527.0 → 260.8 / 485.7 | — |
| macOS | Generation | 186.8 / 285.9 → 185.1 / 241.2 | — | 284.9 / 467.1 → 303.7 / 678.2 | — |
| macOS | Rerank | 243.8 / 331.3 → 328.8 / 540.1 | — | 290.9 / 425.5 → 234.9 / 400.8 | — |
| macOS | Embedding | 259.7 / 294.3 → 217.4 / 342.3 | — | 357.3 / 437.4 → 270.9 / 367.1 | — |

两个宿主的基线和候选各通过 40 次打开及 40 次持久化保存。Providers 在两个宿主上的打开中位数均上升，macOS 保存中位数下降，Web 保存中位数上升。报告和截图保存在隔离工作区的 `graphify-out/provider-{baseline,candidate}-web*` 与 `graphify-out/provider-{baseline,candidate}-desktop*`。 / Both baseline and candidate passed 40 opens and 40 persisted saves per host. Providers' median open time increased on both hosts, while the median save time fell on macOS and rose on Web. The reports and captures are in `graphify-out/provider-{baseline,candidate}-web*` and `graphify-out/provider-{baseline,candidate}-desktop*` in the isolated worktree.

## 功能验证 / Behavior checks

- `nsh test interfaces/panel --jobs 1` 完整通过 414 项，`nsh check interfaces/panel` 通过，Web 宿主 Node 测试通过 52 项。同环境基线通过 413 项。候选前两次默认并发回放在既有语言切换用例超时，第二次另有一项 Skills 超时。串行全量回放通过这两项，Providers 和窄屏用例三次均通过。 / The full `nsh test interfaces/panel --jobs 1` run passed all 414 tests, `nsh check interfaces/panel` succeeded, and all 52 Web host Node tests passed. The baseline passed all 413 tests in the same environment. Both default-concurrency candidate runs timed out in an existing language-switch test, and one also timed out in a Skills test. Both tests passed in the serial run. The Providers and compact layout tests passed in all three runs.

- Rust Providers 处理器测试 41 项通过，覆盖采样参数省略、显式清空、数值优先级和连接验证快照。Provider 协议测试 8 项通过。 / All 41 Rust Providers handler tests passed, covering omitted and explicitly cleared sampling values, numeric precedence, and the saved snapshot used for connection verification. All eight Provider protocol tests passed.
- Web 的 `--effects` 在夹具 Gateway 和从本分支构建的 `aleph-server` 上各通过 9 项检查，包括配置写入和回读、环回端点探测、模型顺序、中英文与深色设置、重连授权和撤销。独立的 `--model-effects` 通过 6 项检查。 / Web `--effects` passed nine checks with both the fixture Gateway and `aleph-server` built from this branch. Checks covered writes and readback, loopback probes, model ordering, English and Chinese settings, dark mode, reconnect authorization, and revocation. The separate `--model-effects` run passed six checks.
- 宿主计时对照使用同一个隔离 Gateway 夹具。订阅状态、登录和退出由 Panel 的模拟 RPC 用例覆盖。真实厂商账户及外部 OAuth 跳转未实测。 / Both host timing comparisons used the same isolated Gateway fixture. The Panel exercises subscription status, login, and logout with mocked RPCs. Live vendor accounts and external OAuth redirects were outside the replay.

## 图谱 / Code graph

Providers、共享设置控件、Gateway 合约和 QA 共 21 个文件，刷新后包含 626 个节点与 1,486 条边。产物位于隔离工作区的 `graphify-out/provider-settings/graphify-out/graph.json`。全仓更新两次均完成 AST 提取，运行约 30 分钟后仍未写出新图，已停止这两次运行。本次验收使用上述范围图谱。 / The refreshed graph covers 21 files across Providers, the shared settings controls, Gateway contracts, and QA, with 626 nodes and 1,486 edges. It is stored at `graphify-out/provider-settings/graphify-out/graph.json` in the isolated worktree. Both full-repository attempts completed AST extraction and were stopped at about 30 minutes without producing a fresh graph. This run uses the scoped graph described above.
