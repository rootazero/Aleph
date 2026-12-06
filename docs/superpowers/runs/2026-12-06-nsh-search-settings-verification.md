# NSH 搜索设置验收 / NSH Search settings verification

## 功能对照 / Feature comparison

历史基点 `4cc118298` 的搜索页由 Tauri 加载的 Leptos Panel 提供。NSH 对照基点为 `673504549d`。本分支使用共享 Settings 侧栏、目录与详情布局、表单控件和设置作用域 SDK。Core 继续管理配置、授权、凭据、默认服务和运行时回退。 / The Tauri shell at `4cc118298` loaded the Search page from the Leptos Panel. The NSH comparison starts at `673504549d`. This branch uses the shared Settings sidebar, list and detail layout, form controls, and Settings-scoped SDK. Core retains ownership of configuration, authorization, credentials, the default provider, and runtime fallback. [设计 / Design](../specs/2026-12-06-nsh-search-settings-design.md)

| 路径 / Flow | 历史与 NSH 基点 / Historical and NSH baseline | 恢复版 / Restored |
| --- | --- | --- |
| 目录 / Directory | 历史双栏、目录过滤、预设和自定义入口。基点为单列表单。 / Historical split view, catalog filter, presets, and custom entry. The baseline uses a single-column editor. | 宽窗 5:7 并排，窄窗进入详情后可返回原目录。预设来自协议表，复用中英界面及主题。 / A 5:7 split on wide windows and list-to-detail navigation with Back on compact windows. Presets come from the protocol catalog, with English and Chinese labels and the shared theme. |
| Search / 搜索 | 历史预设包含密钥、地址、Google Engine ID、SearXNG Engines，支持测试、默认和删除确认。基点保存时回传全局字段。 / Historical presets expose keys, endpoints, Google Engine ID and SearXNG Engines, with test, default and removal confirmation. The baseline sends global fields on save. | 九种预设及注册类型的自定义实例。草稿探测与持久验证分开，默认切换由 Core 复核，局部保存保留其他字段和已存密钥。 / Nine presets plus custom instances backed by registered types. Draft probes and saved verification are separate, Core rechecks default eligibility, and patches preserve other fields and stored keys. |
| 全局 / Global | 历史页提供启用、结果数、超时。基点还提供 PII 设置。 / Historical controls include enable, result count and timeout. The baseline also includes PII settings. | 独立详情保留历史滑块范围、Core 支持的精确数值输入和五项 PII 开关。 / Dedicated detail keeps the historical slider ranges, exact numeric inputs within Core's supported ranges, and five PII switches. |
| Fetch / 抓取 | 历史页提供 Crawl4AI 连接和 Firecrawl 共享凭据。基点共用通用表单。 / Historical Fetch settings expose Crawl4AI and shared Firecrawl credentials. The baseline uses a generic form. | Crawl4AI 独立编辑与验证。Firecrawl 抓取有独立验证位，共用 Search 的地址与凭据并可跳转到其设置。 / Crawl4AI has separate editing and verification. Firecrawl Fetch has its own verification state, shares the Search endpoint and credential, and links to its Search settings. |
| 回执 / Receipts | 基点通过字符串检查重启提示。 / The baseline checks for a restart by comparing strings. | 显示 Core 的结构化 `reload_impact`。写后读回失败可原地重试读回。旧 Gateway 在各自的 Search 或 Fetch 分区显示只读设置。 / Displays Core's structured `reload_impact`. A failed post-write read can be retried in place. Legacy Gateways display read-only settings independently per section. |

Core 的 Jina 和 DuckDuckGo 使用固定上游。新增这两种实例时，表单按类型显示可以生效的连接字段；已有 Base URL 仍可查看。 / Core uses fixed upstream endpoints for Jina and DuckDuckGo. The creation forms show the effective connection fields for each type, and any existing Base URL remains visible.

## 实测对比 / Measurements

同一台 macOS 机器与 NSH 0.8.0 headless runner，1320 × 844 的原生渲染视口，相同的 Brave 配置、已存密钥和 Search/Fetch RPC fixture。每次使用全新 Panel，先预热 10 次，再记录 30 次 `performance.now()`。入页计时从点击 Settings 的 Search 行到同一 Brave 条目可交互，编辑从点击该条目到输入同一 URL，保存从点击 Save 到 Search 读回和保存提示。P95 为升序第 29 个样本。计时与 Rust 构建有并行，尾延迟受机器负载影响。 / Both samples use the same macOS machine, NSH 0.8.0 headless runner, 1320 × 844 native viewport, configured Brave instance, stored key, and Search/Fetch RPC fixture. Each run opens a fresh Panel. Ten warmups precede 30 samples measured with `performance.now()`. Entry runs from selecting Search in Settings to the same interactive Brave row. Edit runs from selecting the row through entering the same Base URL. Save runs from pressing Save through Search readback and the saved notice. P95 is sample 29 in ascending order. Rust compilation ran concurrently, so tail latency reflects shared machine load.

| 同一路径 / Same flow | 基点中位数 / Baseline median | 恢复版中位数 / Restored median | 基点 P95 / Baseline P95 | 恢复版 P95 / Restored P95 |
| --- | ---: | ---: | ---: | ---: |
| 进入 Search / Enter Search | 6.42 ms | 5.12 ms | 35.54 ms | 60.70 ms |
| 打开已配置服务 / Edit configured provider | 4.32 ms | 4.81 ms | 49.42 ms | 80.54 ms |
| 保存并读回 / Save and read back | 27.69 ms | 23.29 ms | 58.24 ms | 80.87 ms |
| 每次完整流程 RPC / RPCs per complete flow | 4 | 4 | / | / |

两版各发起两次 Search GET、一次 Fetch GET 和一次 Search UPDATE。对比只涵盖两版共有流程，使用 NSH 原生渲染和注入的主机 RPC。 / Each version makes two Search GETs, one Fetch GET, and one Search UPDATE. The comparison covers the flows common to both versions and uses native NSH rendering with injected host RPC.

| 物理代码行 / Physical source lines | 历史 Tauri / Historical Tauri | NSH 基点 / NSH baseline | 恢复版 / Restored |
| --- | ---: | ---: | ---: |
| 功能专属 UI / Feature UI | 2,596 | 286 | 667 |
| Search / Fetch RPC 生产代码 / RPC production code | / | 1,256 | 1,438 |

UI 统计历史 Search 目录下 8 个生产视图、对照基点的 `GatewaySearch.tsx`、本分支的 `GatewaySearch.tsx` 与 `searchSettings.ts`。RPC 统计 6 个 Search handler 文件和 Fetch handler 文件，去掉尾部测试模块。表外还有 51 行共享 handler 辅助代码、11 行协议预设和 5 行 Panel 预设导出。 / The UI count covers the eight historical Search production views, the baseline `GatewaySearch.tsx`, and the restored `GatewaySearch.tsx` and `searchSettings.ts`. The RPC count covers six Search handler files and the Fetch handler, excluding their trailing test modules. The change also adds 51 lines in shared handler helpers, 11 in protocol presets, and 5 in the Panel preset export.

## 实机验收 / Native verification

在 macOS 启动独立 `aleph-server` 和带 TSX Panel 的 `aleph-nsh-shell`，使用临时配置和 Unix socket。1180 × 800 的原生窗口通过系统辅助功能驱动。SearXNG 和 Crawl4AI 的 HTTP 响应由本机受控 fixture 提供。 / On macOS, separate `aleph-server` and `aleph-nsh-shell` processes used a temporary configuration and Unix socket. System accessibility drove the 1180 × 800 native window. A controlled HTTP fixture supplied the SearXNG and Crawl4AI responses.

| 验收路径 / Check | 实测结果 / Observed outcome |
| --- | --- |
| Desktop IPC 合约 / Desktop IPC contract | Search 和 Fetch 均声明支持局部更新。SearXNG 草稿探测成功，读回仍为未验证。 / Search and Fetch both advertised patch support. A SearXNG draft probe succeeded and readback still showed the saved instance as unverified. |
| 原生 Search / Native Search | Settings → Search → `office`，将 Engines 保存为 `bing`，以已存配置验证后设为默认。三步均通过真实 IPC 读回确认。 / Settings → Search → `office` saved `bing` as Engines, verified the saved connection, and set the provider as default. IPC readback confirmed all three actions. |
| 原生 Fetch / Native Fetch | 从同一页面新增 Crawl4AI，保存后显示重启提示，以已存配置测试并读回 `verified: true`。 / The same page added Crawl4AI, displayed the restart notice after saving, and returned `verified: true` after testing the saved connection. |

```sh
nsh build interfaces/panel -o interfaces/panel/out-bundle
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-nsh-shell --features tsx-panel
```

Firecrawl 共享凭据及其验证失效由 Panel 夹具和 Core 回归测试覆盖。实机验收使用本地 HTTP fixture，未调用商业服务。 / Panel fixtures and Core regression tests cover Firecrawl credential sharing and verification invalidation. Native verification used a local HTTP fixture and made no calls to commercial services.

## 自动回归 / Automated regression

Search 的 11 条与 Fetch 的 10 条 Core 测试通过，搜索工厂 4 条与回退 2 条测试通过。NSH 的 6 条 Search 定向用例覆盖窄窗目录、九种预设、局部写入、读回重试、默认服务资格、中英文及独立的旧版 Fetch／Search 合约。`just panel-tsx-test` 验证了全部 375 条 NSH 测试、类型检查和 52 条 Web host 测试。 / Eleven Search and ten Fetch handler tests passed, along with four factory and two fallback tests. Six focused NSH cases cover the compact directory, nine presets, patches, retried readback, default eligibility, English and Chinese, and independent compatibility with legacy RPC responses. `just panel-tsx-test` passed all 375 NSH tests, type checking, and 52 Web host tests.

```sh
cargo test --locked -p alephcore --lib gateway::handlers::search_config
cargo test --locked -p alephcore --lib gateway::handlers::fetch_config
cargo test --locked -p alephcore --lib search::factory
cargo test --locked -p alephcore --lib search::registry::tests::test_registry_fallback
nsh test interfaces/panel/App.test.tsx --filter 'Gateway Search'
just panel-tsx-test
```
