# Agent 执行权限兼容重构 / Agent Execution Permission Refactor

## 目标 / Intent

在 Rust Core 中统一工具名权限的裁决和原因，并复用现有 Capability 发现、调用与审批链。保留 Global → Agent → Channel 三层配置。Ask / Auto / Full 是三种全局执行档位，Plan 是现有的只读会话档。Panel 对话输入框的权限选择器与 GUI `/tier` 操作同一会话的执行档位。批准、拒绝、派生回合与恢复继续遵守各自的权限边界。

Use one Rust Core decision for tool-name permission and its explanation, through the existing Capability discovery, invocation, and approval paths. Keep the Global → Agent → Channel policy hierarchy. Ask / Auto / Full are the three global execution tiers. Plan remains the read-only session tier. The Panel composer selector and GUI `/tier` operate on the same conversation tier. Approval, denial, derived turns, and continuation retain their existing authority boundaries.

## 方案 / Approaches

| 方案 / Approach | 影响 / Trade-off |
|---|---|
| **兼容重构，用户已选 / Compatibility refactor, selected** | 保留当前合并产生的授权，集中决策与理由，并针对已测得的 glob 开销做优化。/ Preserve authorization produced by today's merge, centralize decisions and reasons, and optimize measured glob costs. |
| 各层独立裁决后取最严格 / Compose each layer's resolved result | 能消除已复现的 glob 误拒绝，也会放宽一部分现有配置的实际授权，需要单独的迁移策略。/ Would eliminate a reproduced glob over-denial and widen effective authority for some existing configs, requiring a separate migration decision. |

基线探针用无副作用的 `catalog_read` 验证了这个区别。Global 和 Agent 都允许 `catalog_*`，各有更严格的默认值，Channel 保持默认。三个来源各自求值均为 Allow，现行合并结果为 Deny。兼容路线保留现行结果，并把它纳入差分验收。/ The synthetic `catalog_read` probe illustrates the distinction. Global and Agent allow `catalog_*` and have stricter defaults. Channel has its ordinary defaults. The three local decisions are Allow, while today's merged decision is Deny. The selected approach preserves this result and covers it in parity verification.

## 会话切换对标 / Session-switching comparison

| 本地参考 / Local reference | 实际路径 / Observed source behavior | Aleph 取舍 / Aleph design choice |
|---|---|---|
| Codex `3ce49efb21` | `/permissions` 打开选择器，命令参数和点选提交线程设置。协议规定更新用于后续回合。/ Bare `/permissions` opens the picker. Inline arguments and picker selections submit thread settings. The protocol applies them to subsequent turns. | 命令打开现有选择器，区分会话设定和回合权限快照。/ Open the existing selector and distinguish the conversation setting from a turn's authorization snapshot. |
| DeepSeek Harness `da0d984253` | Web 选择器提交同一个 `/permission <preset>`，会话投影提供当前值。/ The Web picker submits the same `/permission <preset>` and the session projection provides the current value. | 复用一个会话写入入口和一个确认读回。Aleph 的档位只需写一个字段。/ Share one session writer and confirmed readback. Aleph's tier needs a single field update. |
| Pi `8d91521bf` | 内置斜杠命令表未见执行权限选择。`/plan` 扩展示例切换活动工具集合，并在调用钩子判断。/ The built-in command table has no execution tier picker. The `/plan` extension example toggles the active tool set and checks calls through a hook. | 保留 Core 的工具调用校验。/ Keep tool enforcement in Core. |

以上核验覆盖参考源码及现有测试断言。/ The comparison is based on local source and existing test assertions.

## 设计 / Design

1. **裁决 / Decision.** 保留 `ToolPermissionsConfig` 的持久化形状和当前合并优先级。以 `effective_permission` 的优先级返回动作及供调用方解释的类型化依据，区分档位硬拒绝、显式精确规则、显式 glob、配置默认值和档位收紧。保留现有拒绝解释的因果关系。只有退出 Plan 会改变结果时，才把拒绝解释为 Plan 限制。两者均会拒绝时，报告仍生效的配置。理由可以引用合并后的规则，且只有实际可追溯时才指出具体配置层。确定性排序和审批规则 ID 沿用现有行为。配置默认 Ask 应显示配置来源。/ Retain serialized `ToolPermissionsConfig` and current merge precedence. Use the `effective_permission` ordering to return an action and typed evidence for explaining it, distinguishing a tier denial floor, an explicit exact rule, an explicit glob, a policy default, and tier tightening. Preserve the causal behavior of current denial messages. Attribute denial to Plan only when leaving Plan would change the decision. Cite the surviving policy when both deny. Report the merged rule and name a particular layer only when its contribution is traceable. Keep deterministic ties and approval rule IDs. Explain configured default Ask as policy.
2. **接线 / Wiring.** 复用 `resolve_turn_permissions`、`ScopedToolService` 和现有 Capability 调用边界。让 Agent 工具可见性、实际调用、快路径和审批理由读取同一套裁决。独立 RPC（如 `tools.invoke`）沿用各自的入口约束，保持现有调用契约。作用域和 Availability 继续由 Capability 所有者管理。保留 Plan 与 /btw 的限制、参数/工具自身审批、命令策略、运营者与渠道限制、技能预授权有效期及子代理剥离。现有审批路由和授予作用域保持兼容。/ Wire through `resolve_turn_permissions`, `ScopedToolService`, and the existing Capability invocation boundary. Use the decision for Agent tool visibility, dispatch, fast paths, and approval reasons. Independent RPCs such as `tools.invoke` retain their own admission contracts. Capability owners retain scope and availability. Preserve Plan and /btw, argument and tool-declared approvals, command policy, role and channel constraints, and the lifetime and delegation rules for skill pregrants. Keep approval routing and grant scope compatible.
3. **会话切换 / Session switching.** Panel 选择器与 `/tier` 共用同一份 Core `session_tiers` 目录、档位状态和确认写入流程。`/tier plan|ask|auto|full` 使用所选档位，`/tier default` 与选择器的「跟随默认」均清除该会话覆盖。不带参数的 `/tier` 打开同一个选择器，显示当前选中项和继承状态。已落库会话走现有 `sessions.patch`、确认读回和 `stream.session_updated`。草稿沿用首次发送时写入档位的路径，两种操作共用该草稿值。失败时保留最近确认的状态和可重试的用户输入。切换无需重启，在下一次回合的权限解析中生效，沿用现有忙碌条件和回合审批快照。TUI `/tier` 沿用同一 Core 会话字段，并从现有会话更新读回同步已有会话的档位。/ The Panel selector and `/tier` use one Core `session_tiers` catalog, one selected value, and one confirmed update path. `/tier plan|ask|auto|full` selects a tier. `/tier default` and the selector's default item both clear the session override. Bare `/tier` opens the same selector with the current choice and inheritance state. Existing sessions use `sessions.patch`, confirmed readback, and `stream.session_updated`. Both surfaces share the draft value and its existing first-send persistence path. Retain the last acknowledged choice and retryable user input when a write fails. Changes require no restart and apply at the next turn's authorization resolution, with existing busy conditions and turn approval snapshots. TUI `/tier` uses the same Core field and refreshes a persisted conversation's tier through the existing update readback.
4. **性能与清理 / Performance and cleanup.** 用同一合成输入对照受限的预编译匹配。测量零 glob、精确命中、首次查询和策略装配，以及正常回合中实际每次装配的查询数。按实测查询量检验冷装配成本能否摊销，并保留低查询量路径。沿用已有 regex 边界与无效模式处理，在合并和派生策略后验证。迁移调用方后删除重复裁决和仅为旧入口服务的内部逻辑。/ Compare bounded compiled matching on identical inputs. Measure zero-glob policies, exact hits, first queries, construction, and the number of lookups per build through ordinary turns. Use observed lookup counts to check the break-even point and retain a low-query path. Keep existing regex bounds and invalid-pattern handling and verify merged and derived policies. Remove duplicate decision code and obsolete internal paths after their callers migrate.
5. **故障边界 / Failure boundaries.** 配置 JSON、渠道元数据与审批回复在现有入口校验，内部传递类型化结果。构建者可修复有复现及回归测试支撑的接线或解释错误。若错误修复需要改变旧配置的授权结果，提交明确的兼容性证据和独立决策。/ Validate configuration JSON, channel metadata, and approval replies at their current boundaries and pass typed outcomes internally. The builder may correct reproduced wiring or explanation errors with regression coverage. A fix that changes effective authority for existing configs requires a separate decision with compatibility evidence.

## 验收 / Verification

### 当前基线 / Current baseline

在 macOS 上用 release 探针链接当前策略源码，并使用工作区锁文件中的 regex、regex-automata、Serde、Schemars、Tracing 和 TOML 版本。查询每个样本 2,000 次，合并每个样本 500 次，各 31 个样本。工具名轮转覆盖匹配与默认值。以下仅测策略函数。/ A macOS release probe links the current policy source and uses the workspace lock's regex, regex-automata, Serde, Schemars, Tracing, and TOML versions. Each row uses 31 samples, with 2,000 calls per query sample and 500 per merge sample. Rotating synthetic tool names exercises matching and defaults. These measurements cover policy functions.

| Glob 条数 / Glob rules | 精确命中 p50 / p95 | 家族匹配或默认值 p50 / p95 | 三层合并 p50 / p95 |
|---:|---:|---:|---:|
| 0 | 8 / 9 ns | 2 / 2 ns | 0.153 / 0.255 µs |
| 8 | 8 / 14 ns | 1.427 / 2.180 µs | 4.508 / 6.578 µs |
| 32 | 8 / 22 ns | 7.651 / 10.425 µs | 18.250 / 21.764 µs |
| 64 | 11 / 28 ns | 16.628 / 25.361 µs | 40.161 / 62.476 µs |

独立探针中的工具规则单测通过 25/25。原生 Core 按 `permission exec_tier gate_chain scoped::dispatch` 筛选通过 212 项，另有浏览器 Capability 测试 `permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps` 在改动前和单跑时均失败。显式排除该浏览器失败后，同一筛选通过 212/212。/ The standalone probe passed 25/25 policy tests. The native Core filters `permission exec_tier gate_chain scoped::dispatch` passed 212 tests and selected one browser Capability test, `permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps`, which also failed in isolation before changes. The same selection passed 212/212 with that browser test explicitly excluded.

### 变更验收 / Change acceptance

- 用独立基线与候选对照 exact、glob、默认动作、同一层例外、重叠和未命中、不同输入顺序、三层组合、非法规则、档位和预授权。用确定性差分或属性测试固定授权行为。用作用域调用验证工具展示、确认原因、执行拒绝、取消、无审批方、子代理与恢复。不依赖外部服务完成核心测试。/ Compare baseline and candidate for exact, glob, defaults, same-layer exceptions, overlap and misses, insertion order, three-layer composition, invalid rules, tiers, and pregrants. Lock behavior with deterministic differential or property tests. Exercise visibility, reasons, denied execution, cancellation, no approver, children, and continuation through scoped calls. Keep core checks self-contained.
- 用 Panel 同一会话验证选择器 → `/tier` → 选择器的双向同步，覆盖裸命令、非法档位、跟随默认、有附件、首次发送、服务器拒绝、会话切换和窗口重连。命令只更新会话档位，验证没有发出 `chat.send`。用同一已落库会话验证 TUI `/tier` 与 Panel 的确认读回。/ Exercise selector → `/tier` → selector synchronization in one Panel conversation, including bare commands, invalid tiers, inherited defaults, attachments, first send, server refusal, session switches, and reconnects. Verify that the command performs the tier operation without issuing `chat.send`. Exercise confirmed readback between TUI `/tier` and Panel for one persisted conversation.
- 报告同机同编译口径的 p50、p95、样本数、装配成本与受影响生产行数，区分微基准和真实入口验证。以 `FEATURE_LOCATOR.md` §5.2、§5.12 与 `SECURITY.md` 校对现有习惯、入口及兼容语义。/ Report same-machine, same-build p50, p95, sample count, preparation cost, and affected production lines. Distinguish microbenchmarks from checks through real entry points. Correct current entry points and compatibility semantics in `FEATURE_LOCATOR.md` §5.2, §5.12, and `SECURITY.md`.
- 图谱是路径导航，结论以源码和复现为证。对标点为 Codex 的审批和有效范围分层、Pi 的嵌套拦截接线、DeepSeek Harness 的结构化审批结果。具体数据结构、测试夹具与基准实现由构建者根据对照结果决定。/ Use graphs for navigation and source plus reproductions for evidence. Reference points are Codex's approval and execution scopes, Pi's nested interception, and DeepSeek Harness's structured approval outcomes. The builder chooses data structures, fixtures, and benchmark implementation based on comparison results.
