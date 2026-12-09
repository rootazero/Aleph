# 插件 Tool Capability 收敛验收 / Plugin Tool Capability convergence verification

基线为 `bbd4b4fb4c243a434c717d9093c004abfe4525c3`，实现位于 `codex/capability-plugin-system`。首批覆盖 WASM 和获批的 Pi 命令 Tool。安装包保有生命周期和作用域，包内每项可独立组合的 Tool 通过 Capability 契约发布。本文对应已批准的首批设计。 [设计 / Design](../specs/2026-12-09-plugin-capability-convergence-design.md) · [计划 / Plan](../plans/2026-12-09-plugin-capability-convergence.md)

The baseline is `bbd4b4fb4c243a434c717d9093c004abfe4525c3`, and implementation is on `codex/capability-plugin-system`. The first batch covers WASM Tools and approved Pi command Tools. The package owns lifecycle and scope. Each independently composable Tool is published through its Capability contract.

## 参考实现 / Reference implementations

| 参考 / Reference | 空间组合 / Spatial composition | 时间组合 / Temporal composition | 对 Aleph 的取舍 / Aleph integration |
| --- | --- | --- | --- |
| Claude Code Plugins | Manifest 命名空间和有优先级的配置作用域。 / Manifest namespaces and ordered configuration scopes. | 安装、会话加载和贡献重载分开。 / Installation, session loading, and contribution reload are separate. | 复用已有适配与包作用域，Tool 通过 Core 的规范注册发布。 / Reuse adapters and package scopes. Publish Tools through Core's canonical registry. |
| Pi Extensions 与 Durable | 用户和项目包，资源筛选和来源去重。 / User and project packages, resource filtering, and source deduplication. | `session_shutdown` 结束旧 runtime，Durable 任务观察者可跨会话重新挂载。 / `session_shutdown` ends an old runtime. Durable task views can remount across sessions. | 原生 Pi 审批保留在现有宿主，命令以精确实例和注册回执发布。 / Keep native approval in the existing host. Publish commands with exact instance identity and registration receipts. |
| DeepSeek Harness | Loader entry tree、realm 和条目范围，同作用域冲突在注册期校验。 / Loader entry tree, realms, and entry scope, with registration-time collision checks. | Contribution 与 disposer 按 owner 生命周期回收。 / Owners withdraw contributions through lifecycle disposers. | 沿用 Rust Core 的作用域键、Cold 声明和代际租约，停用与替换复用已有撤销。 / Reuse Core scope keys, Cold declarations, and leases for withdrawal and replacement. |

本机指定的 `/Volumes/TBU4/Github` 缺失。Claude Code 依据官方文档，Pi 依据已安装的 `pi-coding-agent` 1.8.0 和源代码 `c63b40f4ae6695eabd902e5fb5114a7d1ed64047`，DeepSeek Harness 依据 `da0d9842537f4ce472691d53ad9467eaa5a0b0a8`。该 DeepSeek Harness 检出缺少早期 Aleph 文档提到的 `packages/capability/`。 / The requested local reference directory was absent. The comparison used Claude's official docs, installed Pi 1.8.0 plus the pinned Pi checkout, and the pinned DeepSeek Harness checkout. That DeepSeek Harness checkout has no `packages/capability/` directory mentioned in older Aleph notes. [Claude](https://code.claude.com/docs/en/plugins/overview) · [Pi](https://docs.pi.dev/latest/extensions) · [Pi source](https://github.com/earendil-works/pi/tree/c63b40f4ae6695eabd902e5fb5114a7d1ed64047) · [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness/tree/da0d9842537f4ce472691d53ad9467eaa5a0b0a8)

## 实现与回归 / Changes and regressions

- 同一注册修订发布 Tool 记录和已安装的项目包位置。项目包停用或没有 Tool 时仍遮蔽同 ID 的全局包。卸载期间目录投影保留提交前状态，实时准入拒绝停止中的代际。卸载直接检查授权项目的主目录与本地目录。成功时撤销项目 Tool 和更新遮蔽状态合为一次提交。清理失败时已停止的 Tool 撤销，原有遮蔽保留。 / One registry revision carries Tools and installed project placements. A disabled or Tool-less project package still shadows a same-ID global package. During uninstall the catalog retains the pre-commit state, and live admission rejects a stopping generation. The uninstall scans both managed directories of the authorized project. Success combines Tool withdrawal and the resulting placement in one commit. If cleanup fails, stopped Tools are withdrawn and the existing placement remains. [Registry](../../../src/tools/registry.rs) · [Lifecycle](../../../src/extension/lifecycle.rs)
- Agent 从 `ProjectionHost` 获得一次快照，按逻辑名应用 Agent 与 slash-skill 限制，并共享所选实例的不可变描述符。派发校验快照中的注册身份，允许同一 Cold owner 首次晋升到 Ready，拒绝使用旧描述符调用重载后的新注册。基线中的双来源匹配在 canonical-only 夹具中选到零个 Tool。 / Agent captures `ProjectionHost` once, applies Agent and slash-skill rules to the logical name, and shares the selected instance's immutable descriptor. Dispatch checks the captured registration identity, allows the same Cold owner to promote to Ready, and rejects calls that present an old descriptor after replacement. The baseline's two-source join selected zero Tools in the canonical-only fixture. [Agent](../../../src/gateway/execution_engine/run_loop/inner.rs) · [Dispatch](../../../src/tools/scoped/dispatch.rs) · [Adapter](../../../src/tools/adapters/mcp_adapter.rs)
- 移除 Agent 专用的整表兼容元数据转换、活跃 Tool 枚举、再次关联规范名与重复的 Pi `ToolRegistration`。独立执行器、Skill 和 MCP 路径继续读取兼容视图。Pi 关闭准入时同步处理发布回执，派发和结果交付使用精确注册与进程代际校验。 / Removed Agent's compatibility metadata conversion, active Tool enumeration, second canonical-name join, and duplicate Pi `ToolRegistration`. Independent executor, Skill, and MCP paths continue to read compatible views. Pi handles its publication receipt synchronously when closing admission. Dispatch and result delivery check the exact registration and process generation. [Extension view](../../../src/extension/mod.rs) · [MCP converter](../../../src/gateway/execution_engine/tool_refresh.rs) · [Pi process](../../../src/gateway/native_plugin/process.rs)

独立审阅复现了卸载与全局回退之间的断点、旧请求调用新注册的可能性，以及 Pi 停止后的发现窗口。修复后复审确认三条路径均无剩余阻塞项。 / Independent review reproduced an uninstall-to-fallback gap, the possibility of an old request invoking a new registration, and a discovery window after Pi stops. The follow-up review found no remaining blockers in these three paths.

## 实测 / Measurements

Mac15,10，14 核，36 GiB，macOS 27.2.1，`rustc 1.99.1 (58cf8f9c3 2026-10-13)`。使用同机 Cargo 调试构建与冻结的测量夹具，按顺序交替执行基线和候选。 / Mac15,10, 14 cores, 36 GiB, macOS 27.2.1, and `rustc 1.99.1 (58cf8f9c3 2026-10-13)`. Paired runs use the same host, Cargo debug profile, and fixed fixtures, with alternated build order.

| Rust 物理行 / Physical Rust lines | 基线生产 / Before production | 候选生产 / After production | 生产差 / Production delta | 测试差 / Test delta |
| --- | ---: | ---: | ---: | ---: |
| 测量候选改动的 31 个 Rust 文件 / 31 Rust files changed in the measured candidate | 23,293 | 23,591 | +298 | +817 |
| 计划中的 13 个聚焦文件 / 13 focused files | 14,649 | 14,955 | +306 | +716 |
| Capability、插件、Tool 及计划指定的 Gateway 路径 / Capability, plugin, Tool, and selected Gateway paths | 83,136 | 83,514 | +378 | +806 |

行数使用固定路径清单与 Rust AST 的测试区间分类，含注释与空行。请求路径移除了整表转换和重复关联。卸载原子提交及代际校验使改动范围的生产代码净增 298 行。新增测试覆盖这些边界。其后校正的独立集成夹具再减少 3 行测试代码。 / Counts use fixed path lists and Rust AST test spans, including comments and blank lines. The request path drops the full metadata conversion and repeated join. Atomic uninstall and generation checks bring the changed files to a net increase of 298 production lines. Added tests exercise these boundaries. The subsequent standalone integration fixture correction removes three test lines.

Agent 对照负载覆盖 100 和 1,000 个逻辑名、三个作用域及零、稀疏、全选。每轮各预热 15 次，记录每格 75 个样本，验证模型名称和所有者，计时含最终模型 Tool 定义生成。工作树的 `graphify-out/plugin-baseline/probe-baseline.patch` 保留基线测试夹具，`graphify-out/plugin-delivery/` 保留最终机器输出、逐轮范围及二进制摘要。候选代码提交为 `b1077f4093`。 / The Agent matrix covers 100 and 1,000 logical names, three scopes, and empty, sparse, and full selection. Each round warms up 15 times and records 75 samples per cell while checking model names and owners. Timings include final model Tool definition construction. The worktree retains the baseline fixture patch and the final machine output, per-round ranges, and binary digests at the paths above. The candidate code commit is `b1077f4093`.

### Agent Tool 投影 / Agent Tool projection

单位为毫秒。每格报告五个进程各自 P50、P95 的中位数。18 个场景共 13,500 个计时样本，模型名和所有者检查全部通过。P50 速度比为 3.02–25.31 倍，P95 为 2.77–24.60 倍。 / Times are milliseconds and each cell reports the median of five per-process percentiles. All model name and owner checks passed over 13,500 timed samples in 18 cases. Speedups ranged from 3.02× to 25.31× at P50 and 2.77× to 24.60× at P95.

| 逻辑名 / Names | 作用域 / Scope | 返回 / Selected | 基线 P50 / Before | 候选 P50 / After | 基线 P95 / Before | 候选 P95 / After |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100 | Global | 0 | 1.147 | 0.055 | 1.282 | 0.059 |
| 100 | Global | 10 | 1.364 | 0.184 | 1.745 | 0.199 |
| 100 | Global | 100 | 2.689 | 0.743 | 3.030 | 0.830 |
| 100 | Project A | 0 | 1.216 | 0.149 | 1.448 | 0.163 |
| 100 | Project A | 10 | 1.526 | 0.277 | 1.799 | 0.316 |
| 100 | Project A | 100 | 3.619 | 0.855 | 4.087 | 1.018 |
| 100 | Project B | 0 | 1.218 | 0.149 | 1.409 | 0.174 |
| 100 | Project B | 10 | 1.582 | 0.277 | 1.752 | 0.330 |
| 100 | Project B | 100 | 3.456 | 0.861 | 4.028 | 1.059 |
| 1,000 | Global | 0 | 13.142 | 0.519 | 14.123 | 0.574 |
| 1,000 | Global | 100 | 17.467 | 4.216 | 19.459 | 5.531 |
| 1,000 | Global | 1,000 | 30.289 | 10.015 | 32.353 | 11.699 |
| 1,000 | Project A | 0 | 13.696 | 1.503 | 14.876 | 1.785 |
| 1,000 | Project A | 100 | 20.629 | 4.983 | 22.488 | 5.691 |
| 1,000 | Project A | 1,000 | 41.086 | 9.949 | 45.408 | 11.436 |
| 1,000 | Project B | 0 | 14.197 | 1.442 | 16.016 | 1.741 |
| 1,000 | Project B | 100 | 19.036 | 5.085 | 19.774 | 5.927 |
| 1,000 | Project B | 1,000 | 41.357 | 10.336 | 45.797 | 12.437 |

1,000 个 Global 全选的 P50 五轮范围为 30.015–31.250 → 8.423–10.723 ms，P95 为 30.617–34.900 → 10.486–12.905 ms。其余轮次范围见本工作树的 `graphify-out/plugin-delivery/summary.txt`。 / For the 1,000-name Global full case, per-round P50 ranged from 30.015–31.250 to 8.423–10.723 ms. P95 ranged from 30.617–34.900 to 10.486–12.905 ms. The worktree retains all per-round ranges.

### 生命周期、Zahir 与 Gateway / Lifecycle, Zahir and Gateway

| 指标 / Metric | 基线 / Before | 候选 / After |
| --- | ---: | ---: |
| Mount、unmount、reload、runtime 刷新次数，各五轮 / Rebuilds per transition across five rounds | 各 / each 2 | 各 / each 1 |
| Zahir describe，1,000 nested 全选 P50 / P95 | 22.957 / 23.634 ms | 23.021 / 24.216 ms |
| Zahir attach，1,000 nested 全选 P50 / P95 | 3.132 / 3.227 ms | 3.176 / 3.376 ms |
| Pi 原生启动，中位数 [范围] / Native startup, median [range] | 1,986.969 [1,952.591–2,260.832] ms | 1,977.450 [1,965.941–1,993.216] ms |
| Pi 原生命令调用，中位数 [范围] / Native invoke, median [range] | 1.084 [1.082–1.224] ms | 1.111 [1.045–1.201] ms |
| Pi 原生停止，中位数 [范围] / Native stop, median [range] | 13.318 [12.460–14.105] ms | 12.950 [11.617–13.332] ms |
| Gateway Agent 回合，中位数 [范围] / Agent round through Gateway, median [range] | 119 [116–128] ms | 118 [116–123] ms |

生命周期验收以重建次数为准，五轮测试进程总耗时为基线 0.05–0.41 s、候选 0.06–0.24 s。Pi 与 Gateway 每版各五次，区间有重叠，Agent 投影的倍数只适用于投影路径。 / Lifecycle verification counts rebuilds. Whole test-process times ranged from 0.05 to 0.41 s before and from 0.06 to 0.24 s after. Pi and Gateway ran five times per build, and their ranges overlapped. Agent projection speedups apply to the projection path.

## 验证 / Verification

最终定向 Rust 套件通过 489 项、忽略 2 项，有 3 项在冻结基线与候选中均失败。MCP 默认暴露表的固定清单缺 `code_worker_status`，`closed_registry_is_refused` 的回放断言及 `canonical_code_worker_keeps_the_turn_and_workspace_after_admission` 的 Code Worker 断言在两版失败。另以独立筛选运行 14 项核心回归，全部通过，覆盖同修订卸载与回退、未索引项目的本地回退、包位置修订、旧代拒绝、同 owner Cold 晋升、失败重载回滚和 Pi 停止。 / The final focused Rust run passed 489 tests and ignored 2. Three assertions fail on both the frozen baseline and the candidate. The pinned default MCP exposure list omits `code_worker_status`. The replay assertion in `closed_registry_is_refused` and the Code Worker assertion in `canonical_code_worker_keeps_the_turn_and_workspace_after_admission` also fail on both. A separate filter passed all 14 core regressions, covering atomic uninstall and fallback, local fallback for a project absent from the index, placement-only revisions, rejection of a replaced generation, same-owner Cold promotion, reload rollback, and Pi stop.

补充筛选覆盖 watcher、投影和 Cold 路径，通过 78 项，忽略 3 项。两项 channel 失败可在冻结基线复现。全库试跑中涉及 Capability 和插件的首批 6 项失败逐项串行复跑，两个产物均失败。隔离 home 后，watcher、投影和 Skill 路径等 24 项在两版通过，另有 1 项 Tool 用量源码审计在两版失败。 / The supplemental watcher, projection, and Cold filter passed 78 tests and ignored 3. Its two channel failures reproduce on the frozen baseline. The first six Capability and plugin failures from the full-suite attempt failed on both builds in targeted serial runs. With isolated homes, 24 watcher, projection, and Skill cases passed on both builds, and one Tool usage source audit failed on both builds.

| 全库 Rust / Full Rust library | 通过 / Passed | 失败 / Failed | 忽略 / Ignored |
| --- | ---: | ---: | ---: |
| 冻结基线及测量夹具 / Frozen baseline with probe fixtures | 21,576 | 91 | 38 |
| 最终候选 / Final candidate | 21,583 | 90 | 38 |

按完整测试名逐项比较，候选的 90 个失败项均在基线上失败。基线额外失败的 `plugin_transitions_rebuild_runtime_view_once` 捕捉了旧路径的两次重建，候选通过。全库门禁仍为失败。 / Comparison by full test name found all 90 candidate failures on the baseline. The additional baseline failure in `plugin_transitions_rebuild_runtime_view_once` captures the old path's two rebuilds and passes on the candidate. The full-library gate remains red.

`plugin_visibility` 通过 1 项，`session_ui_readiness` 通过 20 项。可见性夹具现按项目实例记录验证作用域，并调用 Gateway 使用的初始化入口，使 Agent 和 Skill 消费路径覆盖同项目、其他项目及全局请求。`paired_shell_gateway` 在 macOS 构建成功，该测试目标仅在 Linux 运行。 / `plugin_visibility` passed one test and `session_ui_readiness` passed 20. The visibility fixture now checks the discovered instance records and initializes the manager through the same entry point as Gateway. Its Agent and Skill checks cover the owning project, a different project, and global requests. `paired_shell_gateway` compiled on macOS and its tests run on Linux. [可见性集成 / Visibility integration](../../../tests/plugin_visibility.rs)

| 最终 Gateway 场景 / Final Gateway scenario | 候选通过断言 / Candidate assertions passed |
| --- | ---: |
| `scope` | 44 |
| `visibility` | 55 |
| `composition` | 52 |
| `command` | 30 |
| `subagent` | 17 |
| `native-approval` | 145 / 5 rounds |

`native-approval` 的基线五轮也各通过 29 条。测试经过真实 Gateway、真实 Pi 运行时和本地 mock 模型，覆盖已审批的 Tool 回合、精确实例、摘要变更、重载回滚、撤销和停用。`visibility` 的停用场景允许空 Skill 列表省略标签，仍检查两个同名包均未进入模型请求。 / The native baseline likewise passed 29 assertions per round. The QA uses the real Gateway and Pi runtime with a local mock model to cover approved Tool calls, instance routing, digest changes, rollback, withdrawal, and disable. The disabled visibility case accepts omission of an empty Skill index and still verifies neither same-ID package reaches the model request.

最终 `cargo clippy --locked -p alephcore --all-targets --features test-helpers` 通过，警告主位置均在本次未修改的行。 / Clippy passed for all targets with `test-helpers`. The primary locations of its warnings were on unchanged lines.

最终 `cargo fmt --all -- --check` 报告 97 处基线已有差异，`git diff --check` 通过。插件、Capability、Tool 与相关 Gateway 路径图谱刷新覆盖 273 个源文件，包含 10,086 个节点、29,030 条边、279 个社区。产物为 `graphify-out/plugin-delivery-scope/graphify-out/graph.json`。全仓库抽取一小时后仍未导出，停止该进程。 / The workspace formatter reports 97 existing baseline hunks. The patch whitespace check passes. The refreshed scoped code graph covers 273 source files with 10,086 nodes, 29,030 edges, and 279 communities. The full-workspace extraction was stopped after one hour without an export.

## 文档校对 / Reference reconciliation

`PLUGIN_SYSTEM.md` 补记实际存在的 `cold`、`starting`、`plugins.callAgent`，并用实际的 Hook 同步、派生视图和 mounted Tool 入口替换过期的 MCP 通知说明。实例键使用 `PluginInstanceKey`，包 ID 保持现有字符串协议。`FEATURE_LOCATOR.md` 标出生产者、快照、Agent 与独立 MCP 入口。 / The plugin reference now lists the implemented states and RPC, describes the actual Hook, derived projection and mounted Tool entry points, and identifies the typed instance key and the existing string ID protocol. The feature locator links the publishers, snapshot, Agent and separate MCP entry points. [插件系统 / Plugin system](../../reference/PLUGIN_SYSTEM.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md)
