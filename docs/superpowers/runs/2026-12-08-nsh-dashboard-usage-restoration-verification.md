# Dashboard 用量第二轮验收 / Dashboard Usage Second-Pass Verification

历史界面以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为准。改动前 NSH 基线是 `9790458dbc`。本轮使用同一个 NSH 页面呈现原生和 Web 视图。 / The visual reference is the pre-Capability snapshot. The NSH baseline is `9790458dbc`. Native and Web use the same NSH page.

## 历史差异与工程取舍 / Historical gaps and implementation choices

| 项目 / Area | 改动前 / Before | 恢复后 / After |
| --- | --- | --- |
| 导航 / Navigation | 6 个 Dashboard 入口，概览由其他入口打开。 / Six Dashboard entries, with Home reached separately. | 桌面和窄屏菜单均按历史顺序提供 7 项，保留用量深链接和窄屏返回。宽栏显示实际的 Shell 连接状态。 / Both menus provide all seven historical destinations, with the Usage deep link, compact back action and live connection status in the wide rail. |
| 通道和槽位 / Lanes and slots | 槽位在前，通道在末。 / Slots first and lanes last. | 通道、运行槽位、团队用量依次呈现。通道保留 70% 与 90% 分段色和可选桌面保留读数。全局容量为零、可见空闲与权限省略有各自的显示规则。 / Lanes, slots and team usage follow the historical order, with threshold colors, optional Desktop reserve, and distinct handling of zero capacity, visible idle data and scoped omissions. |
| 团队用量 / Team usage | 按钮列表和纵向读数。 / A button list and stacked readings. | 共用团队选择器、五项汇总、五类 Token 占比、七列 Agent 表格及窄屏明细。保留手动刷新和排队会话跳转。 / Shared team selector, five summary metrics, five token shares, seven Agent columns and compact labeled rows, with manual refresh and queued-session navigation. |
| 数据路径 / Data path | 既有四个 Core RPC。 / Four existing Core reads. | 同一组 RPC 和 scoped `PanelSdk`，保留并行读取和运行事件合并，团队报告仍由 Core 计算和授权。 / The same reads and scoped SDK retain parallel loading and coalesced run updates. Core still computes and authorizes team reports. |

Noop 的共享侧栏行和独立用量汇总对应 Panel 导航和 Core 聚合的边界。NSH Gallery 的 Charts 通过标签和数字表达图表数据，本页的进度条同样保留可读的数值及标签。 / Noop's shared sidebar rows and separate usage rollup map to the Panel navigation and Core aggregation boundary. NSH Gallery's Charts show the value and label alongside the graphic, which the Usage meters also expose. [设计 / Design](../specs/2026-12-08-nsh-dashboard-usage-restoration-design.md)

## 同源测量 / Matched measurements

Apple M4、macOS 27.2.1、NSH 0.8.0。两版使用 1100×820 的同一无头夹具，先预热一次，再从 Runtimes 切到 Usage。计时从动作发出到四个读请求的数据呈现，采用毫秒分辨率。P95 按最近秩计算。 / Both builds used one 1100×820 headless fixture, with an initial warmup and repeated Runtimes-to-Usage transitions. Timing covers the action through displayed results from the four reads, with millisecond resolution and nearest-rank P95.

| 测量 / Metric | 改动前 / Before | 恢复后 / After |
| --- | ---: | ---: |
| 无头打开 P50 / P95，20 次每版 / Headless open P50 / P95, 20 per build | 1 / 1 ms | 1 / 1 ms |
| 手动刷新 Core RPC 数，21 次每版 / Headless Core RPCs per manual refresh, 21 per build | 4 | 4 |
| Chromium 打开至团队读数 P50 / P95，20 次每版 / Chromium open to team report P50 / P95, 20 per build | 55.5 / 67.6 ms | 55.8 / 60.8 ms |
| Chromium 手动刷新 RPC 数，20 次每版 / Chromium Core RPCs per manual refresh, 20 per build | 4 | 4 |
| `UsageMetrics.tsx` 源码行数 / Source lines | 271 | 387 |
| `Overview.tsx`、`Sidebar.tsx`、`UsageMetrics.tsx` 合计 / Combined source lines | 635 | 760 |

Chromium 使用复用连接和实际 Core，在相同的 1280×900 视口交替测量两版。高频测试在默认 Core 配额下出现读数不可用，因此为两个独立计时进程设置了相同的测试配额 `gateway.rate_limit.rpc_default.max_requests = 1000`。原始样本保存在 `browser-benchmark.json`。两版 P50 接近，无头结果接近计时器分辨率。恢复的字段和布局增加 125 行实现代码，较基线增加 19.7%。 / Chromium alternated builds at 1280×900 using warm connections to live Core. Repeated reads returned unavailable data at the standard quota, so both separate timing processes used the same fixture quota. Raw samples are in `browser-benchmark.json`. Medians are close, and the headless timing is near the timer's resolution. The restored fields and layouts add 125 implementation lines, 19.7% above baseline.

## 验证范围 / Verification scope

| 入口 / Surface | 结果 / Result |
| --- | --- |
| Panel 全量套件 / Panel suite | 最终布局通过 `just panel-tsx-test`，NSH 573 项、Web 宿主 53 项及 `nsh check interfaces/panel` 全部通过。 / The final layout passed all 573 NSH tests, all 53 Web host tests and the NSH type check. |
| Dashboard 自动测试 / Dashboard automation | 最终布局通过 26 项，覆盖导航、书签、用量顺序、权限、零容量、窄屏、旧响应、刷新、事件合并和队列跳转。 / All 26 Dashboard tests passed on the final layout, including routes, bookmarks, section order, permissions, zero capacity, compact layout, stale results, refresh, event coalescing and queue navigation. |
| Web Chromium，真实 Core / Web Chromium with live Core | 1280×900 和 390×844 验证读数、刷新、换队和不可见团队。宽屏检查七列表格，窄屏检查菜单返回并重进。 / Both sizes verified readings, refresh, team changes and absence of the unshared team. Wide mode verified the table and compact mode exercised back and re-entry. |
| macOS 原生，真实 Core / macOS native with live Core | `aleph-nsh-shell --features tsx-panel` 从候选 bundle 构建。通过系统辅助功能导航、读取指标和刷新。 / The shell was built from the candidate bundle and exercised through macOS accessibility, including navigation, live values and refresh. |
| 历史对照 / Historical comparison | 从 `4cc118298` 编译存档 Leptos/Wasm 和 Tailwind。用隔离的旧协议夹具回放同一批 Core 读数并截图。 / Built the archived Leptos/Wasm view and Tailwind and captured it with the same Core readings replayed through an isolated legacy fixture. |

真实 Core 验证使用本地配置的测试 Provider、两个可见团队、一个未共享团队和 SQLite 中可重现的用量记录。现有无 Provider 启动路径的 `teams.usage` 缺少完整依赖，页面将其显示为团队用量不可用。普通成员通道拒绝在自动测试中验证，并核对 Core 的 `AUTH_REQUIRED` 响应码。 / Live Core verification used a local configured fixture provider, two visible teams, one unshared team and reproducible SQLite usage rows. The existing no-provider startup path lacks the full `teams.usage` dependencies and the view shows that report as unavailable. The automated test covered a member's lane denial, with the `AUTH_REQUIRED` code checked against Core. [权限路由 / Admission](../../../src/gateway/server/connection/dispatch.rs) · [团队汇总 / Team rollup](../../../src/gateway/handlers/teams/snapshot.rs)

本地证据在隔离工作区的 `graphify-out/usage-evidence/`，包括历史和当前 Web 截图、macOS 截图、测试结果和基准样本。 / The isolated worktree's `graphify-out/usage-evidence/` contains the historical and current Web screenshots, native capture, test results and benchmark samples. [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md)
