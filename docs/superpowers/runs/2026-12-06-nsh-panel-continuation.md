# NSH Panel 续作验证 / NSH Panel continuation verification

## 目标与状态 / Goal and status

本轮从 `main` 的 `4c86ef2a588ee0b7c5a13c1c84dce49a00d192b1` 建立隔离 worktree。恢复轨迹确认真正的续作点是共享 NSH Panel 的「策略」与「安全」设置：上一轮停在设计稿，安全保存已由用户选定“一次提交”。本轮补齐策略继承、组操作、重置、审批审计和安全整快照 Core 提交，同时保留 Voice 与 Canvas 的 Core/宿主协议边界结论。性能提升 100 倍、生产代码减半、边界审计和方案复审均以实测结果报告，不预设可达。

This run starts from `main` at `4c86ef2a588ee0b7c5a13c1c84dce49a00d192b1` in an isolated worktree. The recovered trail identifies Policies and Security settings as the actual continuation point: the prior run stopped at design, and the user selected a single-commit Security save. This run restores policy inheritance, group actions, reset, approval audit metadata and one-snapshot Core persistence, while retaining the Core/host contract conclusions for Voice and Canvas. The 100× performance target, 50% production-code reduction, boundary audit and design re-review are measured goals, not assumed outcomes.

状态 / Status **已归档，差异待提交 / Evidence archived, changes uncommitted**。验收覆盖范围与仍缺的证据见下文。 / Coverage and remaining evidence gaps are recorded below.

## 环境与固定条件 / Environment and fixed conditions

| 项目 / Item | 值 / Value |
| --- | --- |
| 工作区 / Worktree | `.worktrees/panel-continuation` |
| 分支 / Branch | `feat/nsh-panel-continuation` |
| 基线 / Baseline | `4c86ef2a588ee0b7c5a13c1c84dce49a00d192b1` |
| Node / npm | `v26.13.1` / `12.2.3` |
| 初始依赖与构建缓存 / Initial dependencies and build cache | 新 worktree 中均不存在；安装与首次构建成本单独记录。 / Neither exists in the new worktree; installation and cold-build costs are recorded separately. |
| `npm ci` | 94 包，约 1 分钟；npm 报告 1 个 high severity vulnerability，未自动修改依赖。 / 94 packages in about one minute; npm reports one high-severity vulnerability, with no automatic dependency rewrite. |
| 基线自动回归 / Baseline automated regressions | `just panel-tsx-test`：332/332；`node --test interfaces/panel/web/host.test.mjs`：52/52。冷构建后首次命令遇 600 秒工具超时，缓存后完整通过，非断言失败。 / 332 Panel and 52 Web host tests pass. The first cold command hit a 600-second tool timeout; the cached rerun passed completely. |

## 完成条件 / Completion conditions

1. 从上一轮活动工作区轨迹恢复已完成项与未完成项，不重复已经合入 `main` 的工作。 / Recover completed and open items from the prior active-worktree trail without repeating work already merged into `main`.
2. 策略 default 与 overrides 明确定义继承；恢复组级 allow/deny、dirty/Reset、保存反馈，Core 保持部分更新与先持久化后替换 live config。 / Define policy default/override inheritance, restore group allow/deny, dirty/Reset and save feedback, and preserve Core partial updates and persist-before-publish.
3. `security_config.update` 在同一 Core 配置锁内读取当前值、完成全部校验和一次原子写替换；任一字段失败不得留下其他字段的半保存。 / Read, validate and atomically replace the complete Security snapshot under one Core config lock; no field may partially commit when another field fails.
4. 审批恢复剩余时间、agent 归属和允许决策；`expires_at_ms=0` 表示永久等待，审计 actor 由 Core 从认证调用方派生，不信任 Panel 自报的 `resolved_by`。 / Restore approval countdown, agent ownership and offered decisions; `expires_at_ms=0` means no deadline, and Core derives the audit actor from the authenticated caller rather than trusting a Panel-reported `resolved_by`.
5. 对 Voice 逐条消息朗读、实时逐段字幕和 Canvas HTML 文件保存给出可定位到具体 RPC、事件和宿主席位的契约结论；只有现有协议能够完整支持时才补 UI。 / Identify the exact RPC, event and host ownership for per-message Voice playback, live partial captions and Canvas HTML file saving. Add UI only where the existing protocol supports the complete behavior.
6. 对本轮策略、安全和审批逐动作运行；静态连线、自动回归和真实产品证据分开记录。 / Exercise this run's policy, security and approval actions, keeping static wiring, automated regressions and running-product evidence separate.
7. 性能数据使用同构建、同数据的交替测量，至少五次有效样本并报告样本数、中位数、范围、错误率和实际限制因素；界面比较还须固定视窗。 / Use paired measurements with the same build and data, at least five valid samples, and report count, median, range, error rate and the measured limiting factor; UI comparisons also fix the viewport.
8. 源码行数按同一路径与规则分别统计生产、测试和文档；不得通过删除功能或测试制造“减半”。 / Count production, test and documentation lines separately using identical paths and rules. Do not manufacture a reduction by removing behavior or tests.
9. 验证发现的问题按“使错误不可表达 → 静态检查 → 自动代理验收 → 书面规则”的顺序选择最低成本永久防线。 / Address verification findings with the lowest-cost durable guard in this order: make the error unrepresentable, static checks, automated agent verification, then written rules.

## 实现与验证约束 / Implementation and verification constraints

- 策略保存按历史语义过滤与 default 相同的 override，组操作和 Reset 只修改草稿，未展示的动态/MCP/glob override 原样保留。安全保存在 canonical lock 内从同一 TOML 文档选择 host、计算 `needs_restart`、应用所有 section 并一次原子写。
- Policy saving filters overrides equal to the default using the historical semantics. Group actions and Reset modify only the draft, while unlisted dynamic/MCP/glob overrides survive. Security chooses the host, computes `needs_restart`, applies every section and atomically writes once from the same TOML document under the canonical lock.
- 两轮独立审查发现并推动了永久审批 sentinel、稳定重试 key、锁内 host 和正则权威修正；对应 App 回归覆盖相同失败载荷复用 key、编辑后换 key、Core 拒绝后草稿保留、永久审批仍可决定。
- Two independent review rounds drove fixes for the permanent-approval sentinel, stable retry keys, lock-scoped host selection and regex authority. App regressions cover key reuse for the same failed payload, a new key after editing, draft retention after Core rejection and decidable permanent approvals.
- 真实 Chrome 158.0.8127.108 在 1100×760 下通过全部 12 项。策略验收覆盖实际 Core 工具 `search` 的继承、Reset 和两次组操作。安全验收覆盖 Reset、整快照保存、仅改 PII 规则时的重启提示、Core 拒绝非法正则后 TOML 逐字节相等，以及合法规则的 UI 和 TOML 回读。截图与报告位于 `qa/nsh_prefs/evidence/2026-12-06-policy-security/`。
- Real Chrome 158.0.8127.108 passed all 12 checks at 1100×760. Policy checks cover inheritance for the Core tool `search`, Reset and both group actions. Security checks cover Reset, saving a full snapshot, the restart notice for a PII-only edit, byte-identical TOML after a Core regex rejection, and valid-rule read-back in both the UI and TOML. Reports and screenshots are in `qa/nsh_prefs/evidence/2026-12-06-policy-security/`.
- 按用户决定，本轮差异保持未提交。干净 `main` 在固定工具链下的格式检查失败，归档日志去重后为 17 个文件、43 个差异块。
- The user chose to keep the changes uncommitted. The format check fails on clean `main` under the pinned toolchain. Its captured output shows 43 diff hunks across 17 files.
- 首次 Core lib-test 编译与 NSH 并行争用内存后失败：`memory allocation of 2097152 bytes failed`，rustc 约占 13.5GB，页面文件接近上限。这不是测试失败；后续使用 `CARGO_BUILD_JOBS=1` 串行验证，不修改系统页面文件。
- The first Core lib-test compilation ran alongside NSH compilation and failed with `memory allocation of 2097152 bytes failed`; rustc used about 13.5GB and the page file was near its limit. This was not a test failure. Later verification is serial with `CARGO_BUILD_JOBS=1`, without changing system page-file settings.

## Voice 与 Canvas 契约边界 / Voice and Canvas contract boundaries

- 现役 `voice.turn.synthesize` 只接收所属语音回合的 `turn_id` 与 `text`，字幕回调来自同一 VoiceTurn；没有给任意历史会话消息合成/逐条朗读的授权入口，也没有实时 partial-caption 协议。本轮不伪造 session/turn，不新增未经设计的语音 RPC。
- The active `voice.turn.synthesize` accepts only the owning voice turn's `turn_id` and `text`, and captions belong to that VoiceTurn. There is no authorized arbitrary-history-message synthesis/per-message playback entry or live partial-caption protocol. This run neither fabricates sessions/turns nor adds an undesigned voice RPC.
- Canvas 图形/图像选区通过 `PanelModel.saveNativeCanvasExport` 由宿主保存 PNG/SVG；HTML 帧在桌面通过 `BrowserPanelButton` 打开同一 Gateway 的隔离浏览器 Panel。HTML 内容不能冒充 PNG/SVG 原生导出，本轮保持这条宿主边界。
- Canvas geometry/image selections are saved by the host as PNG/SVG through `PanelModel.saveNativeCanvasExport`. Desktop HTML frames open the same Gateway's isolated browser Panel through `BrowserPanelButton`. HTML content is not mislabeled as a native PNG/SVG export; this host boundary remains unchanged.

## 当前自动回归 / Current automated regressions

| 验证 / Verification | 结果 / Result | 证据 / Evidence |
| --- | --- | --- |
| `nsh test interfaces/panel` | **337/337 通过，0 失败，2m55s / 337 passed, 0 failed, 2m55s** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/nsh-test.log` |
| `nsh check interfaces/panel` | **通过 / Pass** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/nsh-check.log` |
| `node --test interfaces/panel/web/host.test.mjs` | **52/52 通过 / 52 passed** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/web-host-test.log` |
| `node --check qa/nsh_prefs/web-settings-restoration.cjs` | **通过 / Pass** | 真实回放脚本语法检查 / Replay-script syntax check |
| `cargo check --lib --tests` | **通过，25m16s / Pass** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/core-check.log` |
| `cargo build --bin aleph-server` | **通过，19m09s / Pass** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/server-build.log`、`aleph-server 26.9.1` |
| 真实 Chrome + 隔离 Core / Real Chrome + isolated Core | **12/12 通过 / Passed** | `qa/nsh_prefs/evidence/2026-12-06-policy-security/web-report.json` |

Core 单体 lib-test 在内存耗尽后停在编译阶段。表中 `cargo check` 和 `cargo build` 对应包含 PII 重启修复的最终源码，Chrome 使用这次重新构建的 server。Web 包使用 LLVM 23.1.7 的 `clang` 编译 WASM C 依赖。

The Core lib-test build exhausted available memory during compilation. The `cargo check` and `cargo build` entries above cover the final source with the PII restart fix, and Chrome used that rebuilt server. The Web package used `clang` from LLVM 23.1.7 for its WASM C dependencies.

在 Windows Bash 中复现真实回放，给 `--out` 传入一个新目录。 / To reproduce the live replay in Windows Bash, pass a new directory to `--out`.

```sh
ALEPH_BROWSER_LIVE_CHROME_PATH='C:/Program Files/Google/Chrome/Application/chrome.exe' \
  python qa/nsh_prefs/windows-settings.py \
    --server target/debug/aleph-server.exe \
    --web 'interfaces/panel/out-web/Aleph Panel' \
    --node-modules node_modules --out qa/nsh_prefs/evidence/local-policy-security-replay
```

## 代码量与性能结论 / Code-size and performance findings

同一路径、同一 `main` 基线，Rust 以首个 `#[cfg(test)]` 分隔生产与内联测试，TSX 测试单列。当前九个变更生产文件的同规则结果为：生产代码 2,609 → 2,613 行，增加 4 行（+0.15%）；这些文件的内联测试 1,102 → 1,264 行，`App.test.tsx` 6,972 → 7,156 行。没有达到“生产代码减半”，也没有删除功能或测试制造指标。

Using identical paths and the same `main` baseline, Rust is split at its first `#[cfg(test)]`, while TSX tests are counted separately. Across the nine changed production files, production code moves from 2,609 to 2,613 lines: +4 lines (+0.15%). Inline tests in those files move from 1,102 to 1,264 lines, and `App.test.tsx` from 6,972 to 7,156. The 50% production-code reduction is not achieved; no behavior or tests were removed to manufacture the metric.

上一轮固定构建有 720 个有效样本，测得 P95 倍率 0.914×–1.228×。下面两项摘自[上一轮验收](2026-12-05-nsh-panel-ui-restoration-verification.md#实测记录--measurement-results)。本轮整快照写入尚缺同负载前后计时，100× 目标没有实测支持。

The previous fixed-build run collected 720 valid samples and measured P95 ratios of 0.914×–1.228×. Two of those measurements are shown below. This run has no paired timings for full-snapshot writes, so the 100× target has no measured support.

| 上一轮场景 / Previous-run scenario | 基线 P95 / Baseline P95 | 恢复版 P95 / Restored P95 | 倍率 / Ratio |
| --- | ---: | ---: | ---: |
| Chrome，1,000 会话过滤 / filter 1,000 sessions | 87.59 ms | 71.32 ms | 1.228× |
| Windows，100 会话下切换到 Chat / switch to Chat with 100 sessions | 527.21 ms | 577.00 ms | 0.914× |

## 剩余限制 / Remaining limits

- Core 单体 lib-test 因内存耗尽未运行，包括后期 `u64::MAX` 原子失败和审批 actor 审计测试；它们已通过 `cargo check --lib --tests`。真实 Chrome 已验证 Core 正则拒绝不产生半写，但不能替代未执行的单元测试。
- The monolithic Core lib tests, including the late `u64::MAX` atomic-failure and approval-actor audit cases, did not run because of memory exhaustion; they compile under `cargo check --lib --tests`. Real Chrome verifies no partial write after Core regex rejection, but does not replace those unexecuted unit tests.
- 审批的 agent、倒计时、永久等待和稳定重试由 337 项 NSH 行为测试覆盖；本轮没有制造一个真实执行审批来完成桌面点击回放。Voice 与 Canvas 仅确认现有协议边界，没有新增缺失协议。
- Approval agent, countdown, permanent waiting and stable retry are covered by the 337 NSH behavior tests. This run did not create a real execution approval for a desktop click replay. Voice and Canvas work is limited to the existing-protocol boundary findings; no missing protocol was invented.
- Chrome 的通用设置验收记录了 `policies.terminal` 与 `memory.dreaming.graph_recompute` 的重载失败提示。12 项完成表示回放断言通过，结果中仍有这两个子系统的重载失败。
- The general settings replay recorded reload failures for `policies.terminal` and `memory.dreaming.graph_recompute`. The 12 checks passed their assertions, including that reported outcome.
- 按用户决定，所有差异保持未提交。
- The changes remain uncommitted as the user decided.

- 历史 Tasks、Agent Trace、Workspace 和 Browser Settings 的完整逐动作实机验收仍缺。NSH 自动化覆盖了 Cron 状态与历史、Session Wakeups 的创建到停止、Heartbeat 的历史切换、Workspace 路径和 Browser 驱动可用性。
- Full live action-by-action receipts remain open for the historical Tasks, Agent Trace, Workspace and Browser Settings pages. The NSH suite covers Cron state and history, the Session Wakeups lifecycle, Heartbeat history selection, the Workspace path, and Browser driver availability.

## 决策与证据 / Decisions and evidence

逐条决策、理由、证据和结果追加到 `2026-12-06-nsh-panel-continuation-decisions.tsv`。真实测试命令、数据表、提交和剩余限制将在对应工作完成后补入本文，未完成项不写成已完成。

Append each decision, rationale, evidence and outcome to `2026-12-06-nsh-panel-continuation-decisions.tsv`. Add exact test commands, data tables, commits and remaining limits as work completes. Open items are not reported as complete.
