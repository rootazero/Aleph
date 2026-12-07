# NSH 重排序设置验收 / NSH Reranking settings verification

历史界面取自 `4cc118298`。同机 NSH 性能基线为 `4c75f446a0`。设置页使用共享 Panel 布局、NSH 原生控件和现有设置作用域 SDK。 / The historical UI comes from `4cc118298`. The benchmark uses `4c75f446a0` as the NSH baseline on the same machine. The page uses the shared Panel layout, native NSH controls and the existing Settings-scoped SDK.

| 对照 / Reference | 实现 / Implementation |
| --- | --- |
| Tauri Panel `4cc118298` | 恢复六种带颜色标识的预设、详情页固定标题、独立的新增表单、配置与参数分组、密钥显隐、就绪与验证徽标，以及含结果数和最高分的测试回执。 / Restores six color-coded presets, a fixed detail header, a dedicated creation form, configuration and parameter groups, key visibility, active and verified badges, and the result count and top score. |
| Noop 设置与密钥编辑 / Noop Settings and secret editor | 复用设置分组和空白密钥输入。已有密钥用存储状态提示，只能显隐本次输入的值。 / Uses shared groups and an initially empty key field. Stored-key presence is shown separately and the visibility toggle applies to the current input. |
| NSH Gallery 与桌面迁移 ADR / NSH Gallery and Desktop migration ADR | 用共用的目录、固定详情标题和独立滚动区承载表单。预设和自定义均使用同一表单逻辑。 / Composes the form with the shared directory, fixed detail header and independent scrolling. Preset and custom configurations share the form logic. |
| Aleph Gateway 与 Memory / Aleph Gateway and Memory | `get/update/test` 保留 Core 验证。自定义名称保存于 `memory.rerank.custom_name`。Memory 激活时从 Vault 取得密钥，vLLM 支持带 Bearer 认证的端点。 / Core retains verification in `get/update/test`. The custom name is stored in `memory.rerank.custom_name`. Memory resolves its key from Vault at activation, and vLLM supports bearer-authenticated endpoints. |

[NSH apps](https://nsh.dev/apps/) · [NSH ADR](../../research/NSH_ADR-001~009.md) · [协议 / Protocol](../../research/NSH_PROTOCOL_V1.md) · [迁移报告 / Migration feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) · [Core contract / Core 契约](../../reference/memory/RETRIEVAL.md#6-reranker-optional-configured--重排序按需配置)

Graphify 分别刷新了 Panel 图谱（2,326 个节点、6,323 条边）与 Memory 图谱（5,502 个节点、14,539 条边），用于查找共享组件和 Core 调用链。工作树全库图谱基于 `673504549d2d49912beb8cf693c05491c3e692bc` 的图谱增量更新，共 170,730 个节点、397,935 条边。 / The refreshed Panel graph (2,326 nodes, 6,323 edges) and Memory graph (5,502 nodes, 14,539 edges) were used to locate shared components and Core call paths. The worktree-wide graph was incrementally refreshed from the graph at `673504549d2d49912beb8cf693c05491c3e692bc` and contains 170,730 nodes and 397,935 edges.

## 性能对照 / Performance comparison

Apple M3 Max，macOS 27.2.1，NSH 0.8.0 的无头原生渲染 runner，1320 × 844。使用同一 vLLM 设置夹具和同一工作负载。每版预热 10 次，记录 30 次全新 Panel 样本。入页从点击 Settings → Reranking 到超时输入可用，编辑清空并输入 `6000`，保存到读回及成功提示出现。P95 取升序第 29 个样本。读写通过主机 RPC 夹具，本机其他构建有并行。 / Apple M3 Max, macOS 27.2.1, NSH 0.8.0 headless native renderer, 1320 × 844. Both versions run the same vLLM fixture and workload. Ten warmups precede 30 fresh Panel samples. Entry ends when the timeout field is available, edit replaces the timeout with `6000`, and save ends on confirmed readback. P95 is sample 29 in ascending order. RPC replies are injected by the host fixture, with other local builds running concurrently.

| 同一路径 / Same flow | 基线中位数 / Baseline median | 恢复版中位数 / Restored median | 基线 P95 / Baseline P95 | 恢复版 P95 / Restored P95 |
| --- | ---: | ---: | ---: | ---: |
| 入页 / Open | 1.99 ms | 2.24 ms | 2.30 ms | 2.57 ms |
| 编辑 / Edit | 0.54 ms | 0.60 ms | 0.71 ms | 0.82 ms |
| 保存并读回 / Save and read back | 21.38 ms | 20.12 ms | 21.57 ms | 21.60 ms |
| 完整流程 RPC / RPCs per flow | 3 | 3 | – | – |

两版各发送两次 GET 和一次 UPDATE。功能专属 UI 的物理行数为历史版 971 行、NSH 基线 355 行、恢复版 400 行。历史统计包含 `mod.rs`、`detail_panel.rs` 和 `add_custom.rs`，NSH 统计包含 `GatewayReranking.tsx`。 / Both versions make two GETs and one UPDATE. Feature-specific UI spans 971 physical lines in the Tauri baseline, 355 in the NSH baseline and 400 in the restored version. The historical count covers `mod.rs`, `detail_panel.rs`, and `add_custom.rs`. The NSH count covers `GatewayReranking.tsx`.

## 原生验收 / Native verification

macOS NSH Shell 通过真实 Desktop IPC 连接隔离 Gateway。1180 × 800 宽窗核对预设与详情，730 × 760 窄窗验证返回目录和重选自定义项。回环 vLLM 端点仅接受指定 Bearer 密钥。草稿测试、保存后测试、重启后测试均返回三条结果，最高分为 `0.875`。草稿探测前后 Core 保留原配置，保存后读回名称、有序模型和密钥存在标记。重启后读回验证状态，RPC 和 TOML 均不包含密钥。两次 Gateway 正常退出，退出码均为 `0`。 / The macOS NSH Shell used real Desktop IPC against an isolated Gateway. The preset and detail panes were checked at 1180 × 800, and Back and custom reselection at 730 × 760. The loopback vLLM endpoint required the expected Bearer token. Draft, saved and post-restart probes all returned three results and a top score of `0.875`. The draft probe preserved the original config. Readback confirmed the name, ordered models, key presence and persisted verification across restart. Both RPC and TOML omitted the secret, and both Gateway processes exited with code `0`.

完整 Panel 检查通过 376 条 NSH 测试、TypeScript 检查和 52 条 Web host 测试。固定标题确认区调整后，重新通过全部 257 条 `App.test.tsx` 用例。Rust `rerank` 过滤套件通过 35 条，覆盖配置兼容、密钥与验证状态、Memory 凭据注入和重排序回退。格式检查在 Panel Rust 目录定义中报出与基线相同的五处差异。 / The full Panel gate passed 376 NSH tests, TypeScript checking and 52 Web host tests. After the confirmation panel was placed under the fixed header, all 257 `App.test.tsx` cases passed again. The Rust `rerank` selection passed 35 tests covering configuration compatibility, credentials and verification state, Memory credential injection, and reranking fallback. Rustfmt reported the same five differences in the Panel's Rust catalog as on the baseline.

## 验证命令 / Verification commands

```sh
just panel-tsx-test
cargo test --locked -p alephcore --lib rerank
nsh build interfaces/panel -o interfaces/panel/out-bundle
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
```
