# Auto 会话模式路由 / Auto session mode routing

设计提案，基线 `1da04e12d6`。本文描述目标行为。当前版本仍默认 Work。[功能定位 §5.16](../../reference/FEATURE_LOCATOR.md#516-会话模式--session-modes) · [模式系统](../../reference/MODE_SYSTEM.md) · [架构红线](../../reference/REDLINES.md)

Proposal against `1da04e12d6`. This document describes the target behavior. The current default is Work.

## 用户目标 / Intent

用户可以直接交代任务，也可以固定偏好的工作方式。Auto 是默认选择。Chat 是基础模式。每轮只在 Chat、Work、Code、Design 中选一个执行。保留四种模式已有的工具、提示词和授权规则。本轮不重做 Agent 工作流，不增加研究或交易模式。

Users can start with a task or pin a mode. Auto is the default choice. Chat is the base mode. Each turn runs in one of Chat, Work, Code, and Design. Preserve their tools, prompts, and authorization rules. Rewriting those workflows or adding research and trading modes is out of scope.

| 同一会话中的消息 / Messages in one session | 会话选择 / Selection | 预期执行 / Expected execution |
| --- | --- | --- |
| 帮我修登录报错 / Fix the login error | Auto | Code |
| 继续 / Continue | Auto | Code |
| 把修复整理成周报 / Write a weekly report on the fix | Auto | Work |
| 这句话是什么意思 / What does this sentence mean? | Auto | Chat |
| 为登录页出两版视觉稿 / Make two visual proposals for the login page | Auto | Design |

## 共用运行层和模式职责 / Shared runtime and mode responsibilities

按用户给出的内核与应用分工，Zahir 提供作用域内的能力发现、解析和租约复验。薄 Harness 负责执行回合。两者都无需理解什么叫办公或设计。Core 在它们之上组合各模式的能力。Auto 负责选择，执行始终交给已有模式。

In the user's kernel and application analogy, Zahir provides scoped discovery, resolution, and lease checks. The thin Harness runs the turn. Neither needs to understand office work or design. Core composes the capabilities for each mode above them. Auto selects an existing mode to execute.

| 模式 / Mode | 主要交付目标 / Primary outcome |
| --- | --- |
| Chat | 对话、解释、问答，意图不清时先对话澄清。 / Conversation, explanation, and clarification when intent is uncertain. |
| Code | 开发、调试、测试和交付软件。 / Develop, debug, test, and ship software. |
| Design | 视觉方案、原型、设计预览和基于元素的反馈。 / Visual proposals, prototypes, previews, and element feedback. |
| Work | Office 办公任务，包括文档、表格、汇报、排期和沟通。 / Office tasks such as documents, spreadsheets, reports, schedules, and correspondence. |

模式声明以 `src/config/types/policies/session_mode.rs` 现有目录为起点。每个模式提供稳定 ID、面向模型的用途说明、提示词和已有工具策略。路由候选和客户端目录从同一来源投影。新增用途时由模式提供声明，共用运行层无需增加分类分支。保留已有工具的可发现性。以交付物区分“解释编译器”“修改编译器”和“把编译结果做成汇报”。不要把办公模式作为剩余任务的默认归宿。

Build on the catalog in `src/config/types/policies/session_mode.rs`. Each mode supplies a stable ID, purpose, prompt, and existing tool policy. Project routing candidates and client choices from that source. New purposes belong to the modes. Keep shared execution independent of those categories and preserve tool discovery. Distinguish explaining a compiler, modifying it, and preparing a report about build results by the requested outcome.

## 方案选择 / Approaches

用户选定每轮结合上下文判断，并允许优先使用同一提供商的辅助模型。下面其余细节是设计建议。

The user chose contextual routing on each turn and allowed a same-provider auxiliary model. The remaining details are proposals.

| 方案 / Approach | 取舍 / Tradeoff |
| --- | --- |
| 每轮先调用同提供商辅助模型，未配置时用会话模型。已选。 / Preflight with a same-provider auxiliary model or the session model if absent. Selected. | 首次执行前即可准备正确的工具。每轮增加一次模型请求，需测等待时间、费用与准确率。 / The first execution sees the right tools. Measure the extra call's latency, cost, and accuracy. |
| 始终用会话模型预判 / Always preflight with the session model | 只用一个模型，大模型也要单独处理路由请求。 / A single model handles both requests even when it is expensive. |
| 首轮选定后保持，或主模型按需切换 / Pin after the first turn or let the main model switch on demand | 前者会错过话题切换。后者先看到旧工具，切换要重建当轮上下文。 / Pinning misses topic changes. A late switch starts with the previous tools and requires a context rebuild. |

[openwork 路由](https://github.com/different-ai/openwork/blob/c1499a132329a93dcccb2e02b7927e701ecac957/ee/apps/gateway/src/auto-router/decide.ts#L115-L148) 按轮复用模型选择。[open-design 运行入口](https://github.com/nexu-io/open-design/blob/5898d2fe6b4fe3696dac5b813a52a2ddeabbff45/apps/daemon/src/routes/runs.ts#L1518-L1537) 优先使用显式 Agent。两者都不能证明 Aleph 的模式分类效果。

Openwork reuses a model choice within a turn. Open-design honors the requested agent before checking availability. Neither establishes Aleph's mode accuracy.

## 会话选择与执行 / Selection and execution

1. 保留 `SessionMode` 的四个执行值。新增会话选择类型，区分 `Auto` 和 `Fixed(SessionMode)`。缺少会话选择表示继承。配置、RPC 和 `session_mode` 仍存小写字符串。缺少全局设置时取 `auto`。保留已写入的 `work`，无法可靠区分用户配置和旧版写回。`/mode default` 清除覆盖，`/mode auto` 显式选择 Auto。
2. Core 依次检查团队固定 Work、本次显式选择、会话覆盖、全局默认。保持既有校验、活动轮次互斥和首发写入。仅保存用户选择。`session_set_mode` 仍在用户要求时修改下一轮。无效请求返回错误。未知历史值按现有逻辑告警并继承。
3. 仅新的人类输入在选择 Auto 时请求路由。固定模式、团队、纯本地命令、直达工具、后台任务、子代理和同轮恢复不新增推理。无独立用户输入的执行继承父轮已有结果。独立后台任务缺少具体模式时沿用旧默认 Work。直达命令在 Auto 下以 Chat 记账，保持原执行检查。排队输入在成为独立轮次后才判断。合入活动轮次的补充输入沿用当轮结果。
4. 在准备工具前固定结果，供工具分区、Code 专属服务、动态提示词、子代理和运行快照共同使用。复用 `RunEnvelopeSnapshot.session_mode` 和 `src/gateway/resume_coordinator.rs` 的恢复映射，避免重复存储。按现有运行身份保存执行模式，恢复从原快照读回。旧快照无结果时优先保留已有具体模式，否则用 Chat。新轮次不复用旧决定。取消终止后续执行，过期结果不得写回。

1. Keep the four executable `SessionMode` values. A separate selection type holds `Auto` or `Fixed(SessionMode)`. An absent override inherits. Keep lowercase wire and storage IDs. An absent global setting defaults to `auto`. Preserve explicit `work`, including indistinguishable legacy writes. Reset clears the override. Selecting Auto pins the routing policy.
2. Core resolves team Work, request, session, then global choice. Preserve validation, busy checks, and first-send persistence. Store only the selection on the session. `session_set_mode` still changes future turns on request. Reject invalid inputs. Warn and inherit on unknown stored IDs.
3. Route only fresh user turns in Auto. Skip inference for manual modes, teams, local commands, direct tools, background work, children, and resumes. Children inherit. Independent background jobs without a concrete choice keep Work. Record Chat for direct commands in Auto and retain their checks. Route queued input on admission. Merged input keeps the active decision.
4. Freeze the result before tool preparation. Use it for tool partitioning, Code services, dynamic prompts, children, and the run snapshot. Resume from the original `RunEnvelopeSnapshot.session_mode` via the resume coordinator. For older snapshots prefer an existing concrete choice, then Chat. Cancel pending work and discard stale results.

## 路由能力 / Routing capability

- 将 `mode.route` 接入现有可调用 Capability 契约。由 Core 在已授权的运行上下文内调用。通过现有描述符发现和替换。沿用 `Zahir::describe`、`Zahir::resolve` 与运行时挂载机制，在调用前复验作用域和租约。撤销后拒绝旧引用。模式目录只投影现有能力，不建立第二份授权表。限制调用来源，避免把读历史、写会话或递归调用自身的权限暴露给模型。客户端只提交选择。路由响应仅能给出四个执行值，不能改变权限、工作目录、模型绑定或工具策略。
- 复用 `src/orchestrator/harness_bridge/llm.rs` 的实际模型绑定规则。先恢复会话固定值并校验本次覆盖。路由与执行共享提供商实例和配置代次。辅助模型必须在该提供商实例的当前可选目录中，并通过调用时的资格校验。`default_aux_model` 只提供候选 ID。遵循 `src/providers/presets/mod.rs` 的自定义端点规则。即使摘要功能支持目录外模型，路由也不向它发送上下文。禁止借用摘要专属覆盖和跨提供商故障转移。没有合格辅助模型时直接使用当前模型。无法确定安全绑定时跳过路由并报告原因。原本无效的执行绑定继续报错。
- 路由模型只读当轮用户文本、同会话最近一组可见问答、上次执行模式，以及已有附件的类型和用户确认的设计描述。限制长度，先保留当前任务。遵守上下文可见性和记忆设置。排除隐藏指令、工具输出、文件内容、图像字节和其他会话。仅附件且线索不足时用 Chat。将所有输入作为数据，禁止工具调用。模型按主要交付目标判断。Rust 只负责边界校验，不用词表猜意图。
- 每个符合条件的轮次最多一次路由请求。使用可取消的独立超时，受剩余轮次预算限制。超时、服务不可用、非法值或无把握时回到 Chat。保留失败原因，不重试路由。记录用量、耗时和结果来源，区分执行模型用量。日志不含用户正文。取消不会触发 Chat 执行。

Core invokes a discoverable, replaceable `mode.route` Capability within an authorized run. Use the current runtime mount and `Zahir` scope and lease checks. Reject revoked references. Keep the existing authorization authority. Restrict invocation to trusted Core callers. Clients submit preferences. The router can return only a concrete mode. It cannot change permissions, workspace, execution model, or tool policy.

Reuse the effective model binding after restoring pins and validating overrides. Keep the same provider instance and configuration generation. Treat the preset auxiliary ID as a candidate. Require a selectable entry for this instance and recheck eligibility before dispatch. Respect custom endpoint restrictions. Use the session model if the auxiliary entry is absent or ineligible. Exclude summary-specific overrides and cross-provider failover. Skip routing when the provider cannot be established safely. Preserve execution binding errors.

Send bounded current text, the latest visible exchange in the same session, the previous effective mode, attachment types, and confirmed design descriptions. Respect visibility and memory settings. Exclude hidden instructions, tool results, file contents, image bytes, and other sessions. Treat input as data. Disable tools. The model identifies the requested deliverable. Rust validates the result without keyword rules.

Allow at most one call within the remaining turn budget and a separate deadline. Uncertainty, insufficient evidence, timeout, unavailable service, and invalid output fall back to Chat with a reason. Record usage, duration, and source separately from execution. Exclude message contents from logs. Cancellation stops the turn.

## 客户端 / Clients

Panel 和 TUI 从 Core 读取同一目录，支持 `/auto`、`/mode auto` 与重置。手选模式保持原显示。Auto 保留在选择器里，运行中显示本轮结果，完成后标为上轮。通过既有运行事件和历史回读对齐会话及运行标识。切换会话时清空上轮显示。失败回退可见。禁止把执行结果写成用户选择。

Panel and TUI read one Core catalog. Support `/auto`, `/mode auto`, and reset. Preserve manual labels. Keep Auto selected and identify the current or last result separately. Match run events and history by session and run. Clear stale state on session changes. Show fallback without persisting it as a preference.

```text
模式 Auto    本轮 Code       Mode Auto    This turn Code
模式 Auto    上轮 Design     Mode Auto    Last turn Design
模式 Auto    本轮 Chat       Mode Auto    This turn Chat
路由超时                    Routing timed out
```

原生 Panel 在手选 Design 或 Auto 最近一次结果是 Design 时开放设计预览。沿用文件、浏览器和授权检查。切走、切换会话或进入其他模式时作废未完成的截取。只有用户确认的反馈才可加入草稿。自动路由不启动浏览器或截图。

Native Panel offers preview for manual Design or the latest Design decision in Auto. Keep file, browser, and authorization checks. Invalidate pending captures on navigation, session changes, or a different mode. Only confirmed feedback enters the draft. Routing never starts a browser or captures an image.

## 验收 / Verification

- 先在基线记录真实 Gateway 请求、首响、工具 schema 与生产代码行数。再以相同配置重放候选。固定输入和脚本化模型验证调用次数、历史恢复、手选优先、隔离、权限、超时、取消、无效输出和提供商边界。覆盖 Panel、TUI、渠道、团队、斜杠和批处理入口。
- 另用经过标注的中英文样本评估真实模型。按模式报告混淆矩阵、追问与换题误判、回退率、路由用量、首响中位数和 p95。公开样本量和测量条件。脚本化响应只能证明连线。模型不可用时标明未测。分别报告整体和改动范围内的生产代码净变化。逐项检验百倍提速与代码减半目标。
- 优先在现有类型、测试和持续集成中阻止回归。更新 [模式参考](../../reference/MODE_SYSTEM.md)、[功能定位](../../reference/FEATURE_LOCATOR.md) 和 [设计工作流](../../reference/DESIGN_WORKFLOW.md)。文档区分模型做出的当轮决策和持久选择，并修正斜杠运行记录说明。

Capture baseline Gateway requests, first response time, tool schemas, and production lines. Replay under equal conditions. Test invocation counts, recovery, precedence, isolation, permissions, cancellation, failure, and provider boundaries across entry points. Exercise Panel, TUI, channels, teams, slash commands, and batches.

Evaluate real models separately on labeled English and Chinese inputs. Report sample conditions, per-mode confusion, follow-ups, topic changes, fallback rate, usage, median and p95 first response time. Scripted responses prove wiring only. Mark unavailable measurements. Report net production line changes for the whole scope and edited files. Evaluate the 100× speed and 50% reduction targets separately.

Use types and automated checks to prevent regressions. Update the linked references and correct the slash run record description. The builder chooses internal names, bounded input sizes, and timeout values based on measurements.
