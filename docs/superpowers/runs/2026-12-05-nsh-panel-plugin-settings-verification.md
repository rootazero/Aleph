# NSH Panel 插件设置验收 / NSH Panel plugin settings verification

## 版本与环境 / Versions and environment

历史交互参考 `4cc118298` 的 `interfaces/webchat/src/platform/wide/views/settings/plugins.rs`。实测基线是 `f9e798497`，候选产品代码截至 `677569035`。两边在同一台 arm64 Mac（Mac15,10，macOS 27.2.1）使用 NSH 0.8.0 (`9a8afff`)、相同的 Cargo dev 构建参数及 `wasm-bindgen` 0.2.129。每端使用独立的 Gateway 数据目录。候选 Core 将已存在的 Capability 设置方法挂到 Desktop IPC 和 Gateway Web v1 的共用允许列表，沿用 Core 的管理员授权和修订检查。

The interaction reference is `interfaces/webchat/src/platform/wide/views/settings/plugins.rs` at `4cc118298`. The measured baseline is `f9e798497` and candidate production code is `677569035`. Both ran on the same arm64 Mac (Mac15,10, macOS 27.2.1) with NSH 0.8.0 (`9a8afff`), matching Cargo dev profile settings, and `wasm-bindgen` 0.2.129. Each host used an isolated Gateway data directory. Candidate Core mounts the existing Capability settings methods on the shared Desktop IPC and Gateway Web v1 allowlist. Core still enforces administrator authorization and revisions.

| 对照项 / Comparison | `4cc118298` 历史交互 / Historical behavior | `f9e798497` 当前基线 / Baseline | 候选 / Candidate |
| --- | --- | --- | --- |
| 设置框架 / Settings frame | 共享 Web Panel 导航与正文样式 / Shared Web Panel navigation and content | NSH 共用框架，插件区为平铺表单 / Shared NSH frame with inline plugin forms | 复用现有 NSH 导航、正文、主题和字号，插件控件随语言切换 / Shared NSH navigation, content, theme, and typography with localized plugin controls |
| 安装与浏览 / Install and browse | 安装框内输入 Git URL 或市场名称，浏览、搜索和同步索引 / One dialog for Git URL or marketplace name, catalog browse, search, and sync | 输入与目录在主设置页 / Source and catalog inline | 原生安装框，输入焦点、Return、Escape、取消及失败后保留输入 / Native dialog with input focus, Return, Escape, cancellation, and retry with retained input |
| 清单 / Inventory | 版本、使用信息、运行状态及操作 / Version, usage, runtime state, and actions | 运行与激活信息分散在多张卡片 / Runtime and activation scattered across cards | 分开显示运行原因、导入诊断和激活限制，按精确 Capability 实例更新 / Separate runtime reasons, import diagnostics and activation restrictions, with exact Capability writes |
| 市场 / Marketplaces | 注册后同步，保留成功注册，展示内置保护 / Sync after registration, keep saved registrations, show built-in protection | 独立手动同步，保护原因缺失 / Separate manual sync and missing protection reason | Core 回执驱动注册后同步，保留已注册项，展示来源类型与保护原因 / Receipt-driven sync, saved registrations, source type, and protection reason |
| 写入 / Writes | UI 按名称更新视图 / UI refreshed by name | 两条安装路径的回读条件不同 / Different reconciliation conditions by install path | 两条路径用精确 selector 回读，未知结果先刷新再操作 / Both install paths reconcile the exact selector and require refresh after an uncertain result |

## 实机与回归 / Live and regression checks

- Desktop 通过真实 NSH Shell 和 Unix Desktop IPC 驱动。从安装框获得初始焦点，验证 Escape、焦点还原、Return 提交、失败后纠正输入、唯一市场名称和指定市场安装。操作精确插件实例的 Capability 开关，复核 `1.0.0 → 2.0.0`、移除、同名目录项 `g:qa-panel-other`，并采集英文浅色和中文深色截图与 AX 树。宽窗为 `1180 × 800 pt`，窄窗宽 `590 pt`。 / The live NSH Shell used Unix Desktop IPC. The driver verified initial focus, Escape, focus restoration, Return, retry after refusal, bare-name install, and explicit catalog install. It exercised the exact Capability switch, version `1.0.0 → 2.0.0`, removal, and the same-name offer `g:qa-panel-other`. It captured English light and Chinese dark screenshots and AX trees at `1180 × 800 pt` and `590 pt` wide. [原生驱动 / Native driver](../../../qa/nsh_s2_shell/plugin_settings_desktop.py)
- Gateway `/v1/panel/` 加载真实 NSH Web 资源，验证注册与同步、内置市场保护、取消、焦点、精确 Capability、更新后重载、同名市场项，以及本地 `file://` Git 仓库恢复安装，确认 `g:qa-panel-git`。 / The real Gateway `/v1/panel/` loaded NSH Web assets. It verified registration and sync, built-in protection, cancellation, focus, exact Capability writes, reload after upgrade, same-name marketplace offers, and retry with a local `file://` Git repository, yielding `g:qa-panel-git`. [Web 驱动 / Web driver](../../../qa/nsh_s2_shell/plugin_settings.py)
- 通用设置巡检通过全部 25 个页面、20 次暖切换及 5 次冷启动。巡检用的是共享控件前景色修复前的构建，插件工作流和深色截图已在最终构建重跑。 / The Settings census passed all 25 page routes, 20 warm cycles and five cold launches before the shared control foreground fix. The plugin workflow and dark-mode capture were repeated on the final build. [巡检脚本 / Census](../../../qa/nsh_prefs/settings_routes.py)
- `just panel-tsx-test` 通过 292 个 Panel 测试、NSH 类型检查和 51 个 Web host 测试。工作树全量 graphify 快照生成 170,864 节点、396,937 条边，随后对 `interfaces/panel` 刷新并查询，生成 1,824 节点、3,879 条边。 / `just panel-tsx-test` passed 292 Panel tests, NSH type checking, and 51 Web host tests. The full worktree graphify snapshot produced 170,864 nodes and 396,937 edges. Refreshing and querying `interfaces/panel` produced 1,824 nodes and 3,879 edges.

## 配对测量 / Paired measurements

每端每版本每项 5 次预热、30 次计入统计。夹具有两个自定义市场、两个同名条目及一个内置受保护市场，搜索词为 `qa-panel-plugin`。打开设置页量至已注册市场操作可见。搜索量至匹配请求得到响应且结果控件可用。安装量从确认按下到新实例可操作，按回读校验 selector。p95 采用最近秩，RPC 数仅计采样窗口内插件和 Capability 设置方法。Web 使用 Playwright，Desktop 使用 AX 轮询，两者的驱动开销分别计在各自结果中。 / Each build and host ran five warmups and 30 recorded observations per operation. The fixture has two custom marketplaces and two same-name offers plus one protected built-in marketplace. The query is `qa-panel-plugin`. Route latency ends when the registered marketplace action appears. Browse ends when the matching query replies and its offer control is available. Install runs from confirmation to the new controllable row and validates the reconciled selector. p95 uses nearest rank. RPC counts include plugin and Capability settings calls within each interval. Playwright and AX polling contribute their respective automation overhead.

| 操作 / Operation | 基线中位数 / Baseline median (ms) | 候选中位数 / Candidate median (ms) | 基线 p95 / Baseline p95 (ms) | 候选 p95 / Candidate p95 (ms) | RPC 基线 → 候选 / Baseline → candidate |
| --- | ---: | ---: | ---: | ---: | ---: |
| Desktop 进入设置 / Route | 114.55 | 115.41 | 218.25 | 195.46 | 3 → 3 |
| Desktop 目录检索 / Browse | 122.43 | 132.41 | 131.75 | 137.40 | 1 → 1 |
| Desktop 确认安装 / Install | 116.27 | 142.72 | 123.20 | 156.25 | 4 → 3 |
| Web 进入设置 / Route | 27.48 | 28.10 | 29.67 | 30.35 | 3 → 3 |
| Web 目录检索 / Browse | 53.22 | 59.95 | 58.89 | 62.68 | 1 → 1 |
| Web 确认安装 / Install | 57.79 | 60.47 | 59.47 | 61.88 | 4 → 3 |

两端确认安装窗口的 RPC 减少 25%。安装可操作的中位数仍分别增加 22.8% 和 4.6%，目录检索中位数分别增加 8.2% 和 12.7%。原生进入设置的 p95 下降 10.4%，六项中位数均上升。 / Install confirmation used 25% fewer RPCs on both hosts. Median time to an actionable installed row rose by 22.8% on Desktop and 4.6% on Web. Median catalog search time rose by 8.2% and 12.7%, respectively. Desktop route p95 fell by 10.4%. All six medians increased.

## 源码与产物 / Source and assets

两版计数范围均为插件专用视图与状态模型，包含注释和空行，基线没有独立模型文件。历史插件页面作为第三列参考。共享 TSX 的 Capability 与 Settings 接线净增 16 行，Core 共用入口净增 2 行。这些行单列于插件专用范围之外。 / Both builds count the plugin-only view and data model including comments and blank lines. The baseline has no separate model. The historical plugin page is a third reference. Shared TSX Capability and Settings wiring grew by 16 lines, and the Core mount by two lines. Those changes are outside the plugin-only count.

| 指标 / Metric | 历史 / Historical | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: | ---: |
| 插件专用生产行 / Plugin-only production lines | 1,144 | 195 | 569 |
| NSH `bundle.js` 字节 / bytes | — | 1,286,082 | 1,312,392 |
| NSH `bundle.nshc` 字节 / bytes | — | 6,919,849 | 7,075,827 |

候选插件代码比历史页面少 50.3%，比精简但功能不足的 NSH 基线多 374 行。 / Candidate plugin code uses 50.3% fewer lines than the historical page and adds 374 lines over the slim NSH baseline with fewer behaviors.

| 产物 / Artifact | 基线 / Baseline | 候选 / Candidate |
| --- | --- | --- |
| Core SHA-256 | `902eeaa0254542024c1ae09a7ee709e4ef7765ffc4aabff114baf6e869f9ef26` | `2cbf653839c6da9349e193d6b26dbde86e2968159e21502833da2996243e74ab` |
| Desktop Shell SHA-256 | `f1cd9604a97634b2ec7d630d47172594005429a39557d1640fa74aa023659011` | `8d72512c281362c29f62245c6a608b32b8a1009b1e6585906dcf7108be9061cf` |
| Web `index.html` SHA-256 | `a8ee830e00e2351100b17a3e9c4ae280f563aa2bdf3b9f151ce4a18e7b9c8cbf` | `46f56195bc016103d9994e2d2541db1dd6e1230819cf26bba39e5f0753debd04` |

## 复现与边界 / Reproduction and limits

按各自检出构建 `just panel-tsx-bundle`、`just panel-tsx-web`、`CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p alephcore -p aleph-nsh-shell --features tsx-panel --bin aleph-server --bin aleph-nsh-shell`。编译同一套 [`winlist.swift`](../../../qa/nsh_s2_shell/winlist.swift) 与 [`session_restart_ax.swift`](../../../qa/nsh_s2_shell/session_restart_ax.swift) 辅助程序。在候选检出使用相应构建的变量。 / Build each checkout with `just panel-tsx-bundle`, `just panel-tsx-web`, and the Cargo command above. Compile the same linked Swift helpers. Run the drivers from the candidate checkout with paths to the respective build.

```sh
python3 qa/nsh_s2_shell/plugin_settings_desktop.py \
  --server "$server" --shell "$shell" --web "$web" \
  --winlist "$winlist" --ax "$ax" --out "$native_out" --mode "$mode"
ALEPH_PLUGIN_QA_MODE="$mode" python3 qa/nsh_s2_shell/plugin_settings.py "$server" "$web" "$web_out"
```

`mode` 取 `baseline`、`candidate` 或 `verify`。目录会留下原始 `desktop.json` / `browser.json`、Gateway 日志，以及验收模式的截图。桌面另保留 AX 树。此次运行的本机证据在 `/tmp/aleph-plugin-settings-build.GsdnLOAf`。关键子目录为 `native-baseline-2`、`native-contrast-bench`、`native-contrast`、`web-baseline-2`、`web-contrast-bench`、`web-contrast`、`native-settings-census`。 / Set `mode` to `baseline`, `candidate`, or `verify`. The output directories hold raw `desktop.json` or `browser.json`, the Gateway log, and screenshots in verification mode. The native driver also saves AX trees. This run's local artifact root and key directory names are listed above.

Core 清单未投影持久的市场来源。当前设置会话依据精确回执记录已装目录项及更新来源。重新打开设置或遇到预先安装的同名市场包时，Core 仍可能返回来源歧义。目录安装可显式选择市场。Windows 与 Linux 实机在本轮范围之外。 / Core inventory has no durable marketplace provenance. The current Settings session uses exact receipts to mark installed offers and target updates. Core can still reject an ambiguous update for an existing same-name marketplace installation after Settings remounts. Catalog installation lets the user select the marketplace explicitly. This run covers macOS and Chromium Web.
