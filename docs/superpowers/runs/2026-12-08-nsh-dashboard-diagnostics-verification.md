# NSH Dashboard 诊断页恢复验收 / NSH Dashboard diagnostics verification

## 对照范围 / Comparison scope

历史界面取自 Capability 重构前的 Tauri Panel `4cc118298`。性能基线使用本轮开始时的 NSH Panel `9790458dbc`。两个版本的源代码和运行工件保存在独立 worktree 中。 / The historical UI reference is the pre-Capability Tauri Panel at `4cc118298`. Measurements use the NSH Panel at `9790458dbc` as the baseline. The source and runtime artifacts live in isolated worktrees.

| 对照 / Reference | 观察 / Observation | Aleph 实现 / Aleph implementation |
| --- | --- | --- |
| 历史 Agent Trace / Historical Agent Trace | 状态色点、等宽内容、尾部耗时、变速和逐步回放。 / Status dots, monospaced content, trailing duration, speed and step controls. | 使用 Rust 事件投影，补回行呈现和详情，按需读取 operator 历史，保留实时流和手输 Task ID。 / Use the Rust event projection, restore rows and detail, and read operator history on demand. Live streaming and manual task-ID entry remain available. |
| 历史 Subagents / Historical Subagents | 全局汇总、深度 sparkline、分支线、状态符号、热度、节点元数据和转录详情。 / Global rollup, depth sparkline, branches, lifecycle glyphs, heat, node metadata and transcript detail. | 重用 Rust 统计与排序筛选。全局统计来自获准快照，会话组保留各自深度分布。展开、选择和打开转录各有独立操作。 / Reuse Rust statistics, sorting and filtering. Global totals come from the admitted snapshot, with depth distribution in each conversation. Separate expansion, selection and transcript activation. |
| Noop 与 NSH 示例 / Noop and NSH examples | 稳定 ID 维持列表选择，树用方向键，宽屏并排，窄屏进入详情。 / Stable row identity, tree navigation with arrow keys, wide split view and compact drilldown. | 两个页面复用 Panel 列表与详情容器、按钮、导航行和主题，按页面实际可用宽度切换。 / Both pages share Panel list/detail layout, actions, navigation rows and theme. The page's available width drives the layout. |
| Rust Core 和 Protocol v1 / Rust Core and Protocol v1 | `trace.get` 已挂载，`trace.list` 已注册并带 operator 权限及跨主体审计。 / `trace.get` was mounted and `trace.list` already had operator admission and cross-principal auditing. | 将现有 `trace.list` 挂到 v1 方法表。转录继续通过 `chat.history` 逐会话授权。 / Mount the existing `trace.list` on the v1 method table. Transcript history retains per-session admission through `chat.history`. |

源码入口 / Source entry points. [Agent Trace](../../../interfaces/panel/modules/AgentTrace.tsx) · [Subagents](../../../interfaces/panel/modules/Subagents.tsx) · [Panel layout](../../../interfaces/panel/shell/panelLook.tsx) · [Protocol v1](../../../src/gateway/server/connection/mod.rs).

## 代码与原生产物 / Code and native artifacts

下表按 `git diff --numstat` 计入两个页面、共享 UI、Rust 投影和 Gateway 相关文件，产品净变化扣除方法表文件内新增的 24 行回归用例。原生体积取自标准 Linux 构建使用的嵌入工件。Web 体积是发布目录中 109 个文件的合计，涵盖原件及各自预压缩副本。 / Source counts use `git diff --numstat` across both pages, the shared UI, the Rust projection and Gateway files. The net production count excludes the 24 regression lines added in the v1 method-table file. Native byte counts come from the embedded artifacts used by the standard Linux build. Web size sums the 109 files in each package directory, including original assets and precompressed copies.

| 指标 / Metric | `9790458dbc` | 本轮 / This round | 差值 / Change |
| --- | ---: | ---: | ---: |
| Agent Trace 源码行 / Source lines | 189 | 382 | +193 |
| Subagents 源码行 / Source lines | 289 | 464 | +175 |
| 两页及依赖的产品代码净变化 / Net production source change across both views and dependencies | — | — | +440 |
| 原生 JS / Native JS (B) | 2,074,297 | 2,103,404 | +29,107 |
| 原生字节码 / Native bytecode (B) | 10,932,618 | 11,088,466 | +155,848 |
| Web 发布目录 / Web package directory (B) | 22,950,766 | 22,972,707 | +21,941 (+0.096%) |

## 验证工件与方法 / Verification artifacts and method

隔离工作树中的 `.superpowers/dashboard-round2/evidence/` 保存截图、可访问性树、逐条 IPC 和 RPC 收据以及 JSON 采样。`native-abba-clear/` 的四次运行使用真实 Linux Wayland 窗口，每次覆盖 1100 与 390 像素。两版都在基线 Gateway 上完成有数据的 Trace 回放和实际子代理转录，每次运行捕获两条 `trace.get`、两条 `subagent.tree` 和两条 `chat.history`。 / The isolated worktree's `.superpowers/dashboard-round2/evidence/` directory contains screenshots, accessibility trees, IPC and RPC receipts, and raw samples. The four `native-abba-clear/` sessions run in real Linux Wayland windows at 1100 and 390 pixels. Both versions replay a populated trace and open a real child transcript on the baseline Gateway. Each run records two requests each for `trace.get`, `subagent.tree` and `chat.history`.

Web 交错测试通过同一个 HTTPS Gateway 与同一份已填充数据库运行 A/B 与 B/A 顺序。每个样本开新页面，保留首轮，并从实际渲染的内容判定终点。新版 Trace 增加显式选择事件的一步，转录增加显式打开的一步。`web-abba-baseline-core/` 的 96 个样本用于验证同一旧 Core 上的 UI，采样时同时有五个 Cargo 和五个 Rust 编译器进程，目录路由留给最终 Core 验证。 / Web samples alternate A/B and B/A against the same HTTPS Gateway and seeded database. Each sample opens a fresh page, retains the first round and uses rendered content as its endpoint. The new Trace adds explicit event selection, and the transcript now opens on its own action. The 96 samples in `web-abba-baseline-core/` validate both UIs on the baseline Core. Five Cargo and five Rust compiler processes were present during sampling. Directory coverage requires the final Core run.

[浏览器及原生复跑指南 / Browser and native reproduction](../../../qa/nsh_s2_shell/DIAGNOSTICS.md).

## 浏览器交错测量 / Interleaved browser measurements

`web-abba-final-core/` 保存 Chromium 158.0.8127.18 的 192 个样本。16 个组合各 12 次，覆盖两个版本、两种宽度和两种角色。夹具含 64 个任务，每任务 8 步，并通过真实子代理执行写入两条已完成的会话分支。两包共用最终 Gateway。采样开始和结束均有同机的一组 Cargo 与 rustc 进程。下表单位为毫秒，各格为 `中位数 / P95`。 / The `web-abba-final-core/` run contains 192 samples on Chromium 158.0.8127.18, with 12 per stratum across both builds, widths and roles. The fixture holds 64 tasks with 8 steps each and two completed branches produced through subagent execution. Both packages share the final Gateway. One Cargo and one rustc process were present at the start and end of sampling. Cells show `median / P95` in milliseconds.

| 路径 / Flow | 宽度 / Width | 首批内容 基线 → 本轮 / First content, baseline → final | 详情可用 基线 → 本轮 / Usable detail, baseline → final |
| --- | ---: | ---: | ---: |
| Operator · Trace 回放 / Replay | 1100 | 158.4 / 1046.4 → 167.9 / 239.0 | 158.4 / 1046.4 → 255.7 / 408.4 |
| Operator · Trace 回放 / Replay | 390 | 147.2 / 228.7 → 167.8 / 293.0 | 147.2 / 228.8 → 265.3 / 429.7 |
| Operator · Subagents 转录 / Transcript | 1100 | 77.4 / 237.8 → 86.1 / 156.8 | 176.5 / 427.2 → 241.8 / 396.6 |
| Operator · Subagents 转录 / Transcript | 390 | 91.3 / 223.5 → 95.6 / 162.7 | 167.9 / 359.9 → 235.3 / 454.0 |
| Member · Subagents 转录 / Transcript | 1100 | 117.4 / 303.8 → 134.4 / 237.1 | 217.0 / 484.0 → 285.0 / 550.9 |
| Member · Subagents 转录 / Transcript | 390 | 139.7 / 252.1 → 148.3 / 373.4 | 242.2 / 1405.5 → 312.9 / 765.1 |
| Member · Trace 拒绝 / Denial | 1100 | 91.5 / 179.5 → 95.2 / 184.9 | — |
| Member · Trace 拒绝 / Denial | 390 | 96.2 / 139.0 → 94.9 / 235.0 | — |

相同的回放和转录路径保留 8 个步骤行和 2 个子代理行。手输回放每次发出一次 `trace.get`。转录路径每次发出一次 `subagent.tree`、`sessions.list` 与 `chat.history`，两版均为 3 次 RPC。新版明确选择 Trace 事件和明确打开转录各增加一步，实测详情中位数均上升。目录按需发出分页请求。同步编译和少量尾部样本限制了对 P95 变化的解释。 / The comparable replay and transcript paths show eight step rows and two subagent rows. Manual replay uses one `trace.get`. The transcript path uses one each of `subagent.tree`, `sessions.list` and `chat.history`, for three RPCs in both builds. Explicit event selection and transcript activation add one action each, and the measured median time to usable detail rises on all comparable paths. The directory requests pages on demand. Concurrent compilation and a small tail sample limit P95 interpretation.

## 真实宿主验证 / Production-host checks

最终 Gateway SHA-256 为 `5ea1436d77f5f93832b4ecd0a1636305a1276054c078827491dcff739afedbca`。它使用 `cargo build --locked -j 1 --config profile.dev.package.alephcore.debug=0 --config profile.dev.package.alephcore.codegen-units=64 -p alephcore --bin aleph-server` 构建，命令行覆写仅用于隔离工作树的验证构建。 / The final Gateway has SHA-256 `5ea1436d77f5f93832b4ecd0a1636305a1276054c078827491dcff739afedbca`. It was built with `cargo build --locked -j 1 --config profile.dev.package.alephcore.debug=0 --config profile.dev.package.alephcore.codegen-units=64 -p alephcore --bin aleph-server`. These command-line overrides apply only to the isolated verification build.

最终原生可执行文件的 SHA-256 为 `2c17f2b9879e4eaa5452d92a4f228d1fe360a6d90d544f444cd45c5050db9f9e`。原生运行时，活动显示修复已联入工件并由驱动直接断言，随后提交于 `6b60634c14`。该提交也是正式 Web 采样的检出。 / The final native executable has SHA-256 `2c17f2b9879e4eaa5452d92a4f228d1fe360a6d90d544f444cd45c5050db9f9e`. The native artifact included the activity fix that its driver checked directly. The fix was then committed as `6b60634c14`, the checkout recorded for the formal Web run.

| 验证 / Check | 实测结果 / Observed result |
| --- | --- |
| Linux NSH，最终 Gateway / Linux NSH, final Gateway | `native-abba-polished/` 四轮 ABBA，每轮在 1100 与 390 像素验证回放与实际子会话转录，共八个窗口场景。每轮记录 `trace.get`、`subagent.tree`、`chat.history` 各两次成功往返。新版两种宽度均可读到第 7 步详情，完成的子代理没有当前活动提示。 / Four ABBA runs in `native-abba-polished/` validate replay and a real child transcript at 1100 and 390 pixels, for eight window scenarios. Each run records two successful round trips for each of `trace.get`, `subagent.tree` and `chat.history`. The final build shows Step 7 details and suppresses current activity on completed subagents at both widths. |
| TLS Chromium，目录 / TLS Chromium, directory | operator 的目录能按复合游标翻页，两页各 20 项且互不重叠。Task ID 回放读到 8 条实际持久事件。 / Operator directory paging returns two disjoint 20-row pages with the compound cursor. Replay by task ID returns eight persisted events. |
| TLS Chromium，权限和审计 / TLS Chromium, authorization and audit | member 的 `trace.list` 与 `trace.get` 均返回 `-32000`，无追踪数据。operator 读取 member 的实际完成任务后，`security.db` 能按调用者、run 和 session 对应到两种 `scoped_content_read`。 / Both member calls return `-32000` without trace data. After operator reads of the actual completed member run, `security.db` contains both scoped audit events for the matching caller, run and session. |
| 回归覆盖 / Regression coverage | `Clear live trace` 保留已选历史，转录仅在明确打开时读取，每次携带 `limit: 50`。旧 Web 工件会显示三处过期的「思考中」，重建的 Web 和原生工件均通过原断言。完成后的子代理保留最近使用的工具。 / Clearing live trace retains the history selection. A transcript read occurs on explicit activation and uses `limit: 50`. The prior Web artifact showed three stale thinking indicators. Both rebuilt hosts pass the regression assertion. Completed subagents retain their latest tool. |

首轮最终 Gateway 的浏览器脚本错误地从目录行查找 `session_id`。按 DTO 修正为通过目录的 Task ID 和完成状态、回放的 session 及审计库的同一 run/session 分别核验，`web-smoke-final-core-contract/` 全部通过。 / The first browser run against the final Gateway looked for `session_id` on directory rows. The corrected check uses task ID and completed status in the directory, session in the replay response, and the same run/session in the audit store. The `web-smoke-final-core-contract/` run passes.

## 可复跑验证 / Reproduction

`just panel-tsx-test` 通过 NSH 回归 582/582、`nsh check` 和 Web 宿主测试 53/53。Rust Panel 库测试 21/21。另单跑 Subagents 的运行中到完成的活动转换。定向诊断用例涵盖目录复合游标、拒绝、实时流与回放切换、树筛选与全局统计、回到触发按钮、方向键，以及迟到转录。Linux 无头驱动派发树方向键的原始输入，用例据此验证焦点和激活。 / `just panel-tsx-test` passed 582 of 582 NSH cases, `nsh check` and 53 of 53 Web host cases. The Rust Panel library passed 21 of 21 tests. The Subagents activity transition also passed in isolation. Focused cases cover the compound directory cursor, denial, live/replay transitions, tree filtering and global totals, return focus, arrow keys and stale transcript replies. The Linux headless driver delivers raw direction keys for the focus and activation case.

Gateway 连线检查通过。Core 的目录权限、回放、翻页和审计通过实际编译的 Gateway 验证。文档连线审计在基线和本分支均报 684 项失败、24 条提示，完整输出逐字节相同。 / The Gateway wiring audit passed. The compiled Gateway exercised directory authorization, replay, paging and auditing. The documentation wiring audit reported 684 failures and 24 advisories in both checkouts, with byte-identical output.
