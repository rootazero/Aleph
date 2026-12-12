# Agent 执行权限重构验收 / Agent execution permissions verification

基线 `ddc1ca9d0c`，隔离分支 `codex/agent-execution-permissions`。Core 裁决 `9728e3f27b`，Panel 双入口 `e0315bbfe9`，TUI 读回 `cdc8ededa7`。本轮沿用 Global、Agent、Channel 三份策略来源。Core 在合并结果上应用会话的 Plan、Ask、Auto、Full 档位。 / Baseline `ddc1ca9d0c` on isolated branch `codex/agent-execution-permissions`. Core decisions are at `9728e3f27b`, Panel controls at `e0315bbfe9`, and TUI readback at `cdc8ededa7`. Core uses the three existing policy sources and applies the session tier to the merged policy.

## 架构对照 / Architecture comparison

| 项目 / Project | 本地源码证据 / Local source evidence | Aleph 实现 / Aleph implementation |
|---|---|---|
| Codex `3ce49efb` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs` 的权限选择器与行内命令写同一线程设置，供随后回合使用。审批授予另有作用域。 / The picker and inline command update thread settings for subsequent runs. Approval grants have their own scope. | 两种操作共用 Core 会话字段和确认路径，回合启动时读取档位。 / Both controls use one acknowledged session update. The turn reads the tier at startup. |
| Pi `8d91521bf` | `packages/coding-agent/examples/extensions/plan-mode/index.ts` 注册 `/plan`，切换活动工具集合并拦截后续调用。内置命令表没有等价的执行档位选择器。 / The `/plan` extension combines active tools with a hook for later calls. The stock command table has no corresponding picker. | 命令经过既有 Core 工具授权流程，Capability 所有者提供作用域和可用性。 / Commands use existing Core authorization, with capability scope and availability supplied by owners. |
| DeepSeek Harness `da0d9842` | `packages/client/ui-permission-presets/src/client/index.ts` 的 Web 选择器发送相同的 `/permission <preset>`，显示会话投影。 / Its web picker sends the shared slash command and follows the session projection. | Panel 两种输入调用共用 setter，从 Core 确认和读回。 / Both Panel inputs use the same setter and confirmed Core readback. |

对照来自本地检出源码和测试断言。 / Comparison is from local source and test assertions.

## 行为与验收 / Behavior and verification

| 范围 / Scope | 原状态 / Baseline | 当前结果 / Result |
|---|---|---|
| Core 裁决和审批原因 / Core decisions and reasons | 212 项批准筛选通过。新增回归中，配置默认 Ask 被解释为 `tier_raised`。 / 212 approved baseline cases passed. The new regression reproduced a configured default Ask labeled `tier_raised`. | 同一类型化裁决提供动作和原因，配置默认 Ask 用 `policy_ask`。只有退出 Plan 会解除拒绝时，拒绝说明才归因于 Plan。`catalog_read` 的既有三层合并结果仍是 Deny，并有回归覆盖。 / One typed decision carries the action and reason. Configured default Ask reports `policy_ask`. Plan is named when leaving it would lift the denial. The legacy composed Deny for `catalog_read` has regression coverage. |
| Panel 选择器和 `/tier` / Panel picker and `/tier` | 新增宽窄布局用例 0/2，通过已有选择器的基线用例 1/1。 / The two new responsive cases failed. One existing picker baseline passed. | 专项 7/7，全量 `nsh test` 689/689，`nsh check` 通过，Web 宿主 53/53，样式守卫 4/4。覆盖 1100、390 px，两入口、草稿首发、忙碌队列、拒绝和跨会话异步回包。 / 7/7 focused, 689/689 full, type check passes, 53/53 web host and 4/4 style guard. Covers both widths, first send, busy queues, failures, and late responses across conversations. |
| TUI `/tier` 与状态栏 / TUI `/tier` and status bar | 三个旧测试构造缺少可选 `facts` 字段。补齐后，回归复现读回 Plan 时状态栏仍是 Ask。 / Three old test fixtures lacked optional `facts`. With those fixtures fixed, readback reproduced the stale Ask display. | 628 通过、2 忽略。正向写入回执须确认同一会话。刷新应用 Plan 和清除覆盖，旧响应无法覆盖较新的档位。 / 628 passed, 2 ignored. A positive ack must identify the session. Refresh applies Plan and a cleared override. An older response cannot replace a newer tier. |
| 本机真实 Gateway / Local live Gateway | 独立的 `ALEPH_HOME`、模拟 Provider、两个本机 Desktop IPC 会话订阅者。 / Isolated home, mock provider, two local Desktop IPC subscribers. | Auto → Plan → 全局 Ask 往返通过。活动回合保持 Auto，下一轮解析出 Plan。非法档位和其他身份会话请求分别被拒绝。客户端重绘由 Panel/TUI 套件覆盖。 / Auto → Plan → inherited Ask passed. The active turn retained Auto. The next captured Plan. Core rejected an invalid tier and a foreign session request. Client redraw is covered by Panel and TUI suites. [实录 / Transcript](2026-12-12-agent-execution-permissions/gateway-tier-wire.txt) |
| 架构守卫 / Architecture checks | 同一套仓库 CI 脚本。 / Existing repository CI. | Repository contracts 通过，Agent text ablation 3/3，Capability wiring 无新增断线，Harness 文件、行数、依赖预算 3/3。 / Repository contracts passed, agent text ablation 3/3, no newly severed capability wires, and Harness inventory, line budget, and dependency checks 3/3. |

Core 原生筛选 215/215，额外的入口和授予用例在隔离目录串行运行 83/83。先前补充用例并行时发生过 SQLite 锁，串行用例集保持一致。已知失败 `browser::live::issuer::tests::permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps` 在原始基线及候选都复现于 `src/browser/live/issuer_tests.rs:253`，该用例单独记录。全仓格式在候选与 Task 1 格式回执中匹配 84 条路径，本轮改动文件与该集合无交集。 / The targeted native Core selection passed 215/215. The additional entry point and grant selection passed 83/83 serially in an isolated home after an earlier parallel run hit a SQLite lock. The exact browser issuer test reproduced at `src/browser/live/issuer_tests.rs:253` on baseline and candidate and is recorded separately. The workspace format check reports the same 84 paths as Task 1. Changed files are outside that set.

独立审阅核对了 Core 类型化裁决与审批规则兼容。Core 和 Panel 实现子代理分别达到运行时限，验证、审阅和提交由主会话接续完成。 / Independent review checked Core decision typing and approval rule compatibility. The Core and Panel implementation workers reached their runtime limits. The parent session finished validation, review, and commits.

## 匹配器实测 / Matcher measurements

在 macOS release 探针中复用基线策略源码、regex 限制和工作区依赖版本。每项 31 个样本。稳定态每个样本 2,000 次查找。装配或装配加查找每个样本 64 次。表中热缓存指进程共享 regex 缓存已预热，每次仍重新建候选匹配器。独立进程每个样本启动一个新进程，计时从构建开始，到首次查询完成。每种候选对照了 264 个常规匹配和 16 个边界案例，验证精确命中、确定性 glob 顺序、旧合并结果和受限编译的回退一致。技能预授权与派生策略由原生补充用例覆盖。 / The release probe uses baseline policy source and regex bounds with workspace dependency versions on macOS. Each row has 31 samples, with 2,000 settled lookups or 64 constructions per sample. The shared process cache is warm in the first table. The candidates are built for each setup cohort. The fresh-process cohorts each time construction plus one lookup. Each candidate matched 264 ordinary and 16 edge cases, covering exact hits, deterministic glob ties, legacy composition and bounded fallback. Native supplemental cases cover derived policies and skill pregrants.

| 样本 / Cohort | 现有实现 / Existing p50 / p95 (ns) | 逐规则编译 / Ordered regex p50 / p95 (ns) | 集合编译 / RegexSet p50 / p95 (ns) |
|---|---:|---:|---:|
| 0 glob，热缓存装配及 1 次查询 / warm build + 1 | 3 / 3 | 13 / 14 | 3,841 / 10,845 |
| 1 glob，热缓存装配及 1 次查询 / warm build + 1 | 182 / 183 | 231 / 235 | 85,390 / 155,434 |
| 1 glob，热缓存装配及 8 次查询 / warm build + 8 | 1,466 / 3,632 | 379 / 384 | 82,986 / 119,181 |
| 8 glob，热缓存装配及 1 次查询 / warm build + 1 | 3,464 / 3,579 | 1,707 / 3,643 | 55,776 / 83,537 |
| 8 glob，热缓存装配及 8 次查询 / warm build + 8 | 11,762 / 16,074 | 2,375 / 2,409 | 48,444 / 57,332 |
| 32 glob，热缓存装配 / warm build | 0 / 0 | 6,154 / 13,625 | 153,498 / 206,592 |
| 64 glob，稳定态单次查询 / one settled lookup | 15,095 / 21,064 | 809 / 930 | 64 / 64 |
| 64 glob，独立进程装配及首次查询 / fresh build + first | 5,627,000 / 5,805,375 | 5,651,916 / 5,958,042 | 493,500 / 635,708 |

现有实现不做候选装配。表中的 `0 ns` 指探针按样本摊算后的整数结果。 / The existing matcher has no separate candidate setup, and `0 ns` is the integer per-operation benchmark result.

七个原生用例中的成功短路径有 1 次无策略查询，Capability join 有 6 次。单规则 Scoped 服务装配一次，执行中有 9 次 glob 查询。另一个 Scoped 列表夹具装配三次，有 42 次默认值和 3 次精确名查询，glob 为 0。两个回合解析夹具停在装配之前。样本刻画了几条真实调用路径，生产频率未测量。 / In the seven native fixtures, the direct success path made one lookup without a tool policy and Capability join made six. A one-rule scoped service made nine glob lookups for one build. The other scoped fixture made 42 default and three exact lookups for three built policies, with no glob lookup. Two turn-resolution fixtures stopped before service construction. These are observed paths. Production frequencies were not measured. [查询计数 / Lookup counts](2026-12-12-agent-execution-permissions/native-lookup-counts.tsv)

逐规则方案在八次查询的 8-glob 热样本中位数快 4.95 倍，单规则仅查一次时更慢。RegexSet 在独立进程的 64-glob 样本中位数快 11.40 倍，每轮重建的热样本更慢。按批准的低查询量标准，本轮保留原匹配器。探针的倍数是备选实现的局部结果。源代码差异按相对 `ddc1ca9d0c` 的 `git diff --numstat` 统计，范围为 `src/` 和 `interfaces/`，含测试。 / Ordered compilation improved the eight-lookup, eight-glob warm median by 4.95× and cost more on the one-rule, one-lookup cohort. RegexSet improved the fresh-process median with 64 globs by 11.40× and cost more to rebuild on the warm cohort. The approved low-lookup criterion keeps the existing matcher. These ratios are local prototype measurements. Source lines use `git diff --numstat` against `ddc1ca9d0c` under `src/` and `interfaces/`, including tests.

| 文件范围 / Source area | 产品代码净变动 / Production net | 测试净变动 / Test net | 全部增加 / Added | 全部删除 / Removed | 合计净变动 / Total net |
|---|---:|---:|---:|---:|---:|
| Core | −14 | +113 | 267 | 168 | +99 |
| Panel | +72 | +226 | 353 | 55 | +298 |
| TUI | +21 | +33 | 116 | 62 | +54 |
| 合计 / Total | +79 | +372 | 736 | 285 | +451 |

本轮实证未达到整体性能 100 倍和总代码减半目标。 / This round's measurements and source count fall short of the 100× overall performance and 50% source reduction goals.

## 文档校对 / Reference corrections

`FEATURE_LOCATOR` 的旧锚点指向 `run_loop.rs` 和旧 WebChat 选择器。当前入口分别是 `turn_permissions.rs` 和共享 Panel。参数闸的跳过条件是精确工具名配置。`is_destructive` 同时使用工具声明和名称规则。`SECURITY` 的权限概览遗漏了会话 Plan，而且把独立 RPC 准入与作用域门禁混写。`resolve_turn_permissions` 的旧注释把档位生效写成下一次工具调用，真实 Gateway 验证的边界是下一轮。 / `FEATURE_LOCATOR` pointed at the old run-loop and WebChat picker locations. The current entry points are `turn_permissions.rs` and shared Panel. An exact configured tool name is required to skip the tier argument gate. `is_destructive` uses declared facts and name rules. `SECURITY` omitted the session-only Plan tier in its overview and grouped independent RPC admission with scoped enforcement. The old resolver comment placed the change at the next tool call. Live Gateway verification placed it at the next turn boundary.

## 复现 / Reproduction

从仓库根目录运行。Matcher 提取固定 Git 基线的策略源码与锁文件。独立 Cargo 目标按探针清单缩小锁文件，离线运行需要工作区依赖已缓存。真实 Gateway 探针以本机构建的 `aleph-server` 路径为参数，用新建的隔离目录和本机模拟 Provider。 / Run from the repository root. The matcher runner extracts the pinned source and workspace lock. Cargo narrows the lock for the standalone manifest, and offline execution requires cached workspace dependencies. The live Gateway probe takes a locally built `aleph-server` path and uses a new isolated directory and a local mock provider.

```sh
root=docs/superpowers/runs/2026-12-12-agent-execution-permissions
python3 "$root/bench/reproduce.py"
RUST_MIN_STACK=33554432 cargo build --locked -p alephcore --bin aleph-server
python3 "$root/gateway-tier-wire.py" /path/to/aleph-server
RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib -- --test-threads=1 \
  --skip browser::live::issuer::tests::permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps \
  permission exec_tier gate_chain scoped::dispatch configured_ask_default_reports_policy \
  legacy_composed_glob_stays_denied typed_permission_action_matches_legacy
cargo test --locked -p aleph-tui --lib
nsh check interfaces/panel
nsh test interfaces/panel
node --test interfaces/panel/web/host.test.mjs
cargo test --locked -p aleph-panel-ui --test style_guard
```

若要重放原生查询计数，在 `9728e3f27b` 的临时工作树应用 [计数补丁](2026-12-12-agent-execution-permissions/native-lookup.patch)，通过 `cargo test --locked -p alephcore --lib --no-run` 构建，然后将 Cargo 输出的测试二进制和临时工作树路径依次传给 [计数脚本](2026-12-12-agent-execution-permissions/native-lookup-counts.py)。 / For the native lookup tally, apply the [instrumentation patch](2026-12-12-agent-execution-permissions/native-lookup.patch) in a temporary worktree at `9728e3f27b`, build with `cargo test --locked -p alephcore --lib --no-run`, then pass the reported test executable and worktree path to the [counting script](2026-12-12-agent-execution-permissions/native-lookup-counts.py).

[热缓存样本 / Warm samples](2026-12-12-agent-execution-permissions/matcher-warm.txt) · [独立进程样本 / Fresh-process samples](2026-12-12-agent-execution-permissions/matcher-first.txt) · [设计 / Design](../specs/2026-12-12-agent-execution-permissions-design.md) · [计划 / Plan](../plans/2026-12-12-agent-execution-permissions.md)
