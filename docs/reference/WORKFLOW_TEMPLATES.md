# Workflow 模板与会话编排 / Workflow templates and session orchestration

## 选择入口 / Choosing an entry point

| 目的 / Goal | 入口与归属 / Entry point and ownership |
|---|---|
| 跟踪多步工作 / Track multi-step work | 模型自行使用 Tasks 维护本会话进度。The model can use session Tasks without a workflow request. |
| 普通并行 / Independent parallel work | 模型直接委派 Subagents。The model can delegate directly to Subagents. |
| 启动工作流 / Start a workflow | 用户在当前消息中明确要求启动，或使用下列命令。The user explicitly requests a workflow in the current message or uses the command below. |
| 团队群聊 / Panel team chat | Group、Team、Swarm 使用注册智能体，各成员保留自己的记忆。Registered members keep their own memories. |

```text
/workflow
/workflow run audit inspect the release
/workflow run audit {"input":"release","args":{"region":"Arctic","topic":"sea ice"}}
/workflow 请启动工作流，分别核对文档和测试，再汇总差异
```

单独的命令显示帮助、模板以及本会话的运行。示例假定已有名为 `audit` 的模板。自然语言请求可以引用模板，也可以由模型提交一次性的 `WorkflowDef`，临时计划仅保存在运行快照中。`run` 只接受名称或内联定义其中一项。新运行不接受 `team_id`。

The bare command lists help, templates and runs for this session. The examples assume an existing `audit` template. A natural-language request may use a saved template or a one-off `WorkflowDef`. The inline plan stays in the run snapshot. Supply exactly one name or definition and omit `team_id` for new launches.

## 授权与重放 / Admission and replay

[消息入口](../../src/gateway/handlers/agent.rs)使用已认证主体、作用域、主会话和当前消息建立凭据。客户端在同一身份和原始请求下可用返回的 `message_id` 作为 `retry_message_id` 重放。新请求另发消息。模板、输入或计划变更需要重新发起。自然语言回执绑定准入时的模板目录。目录改变后，原回执只能取回已提交且计划一致的运行。

[Core admission](../../src/workflow/admission.rs) binds a receipt to the authenticated principal, scope, root session and message. Retry the original request under that identity using its `message_id` as `retry_message_id`. Send a new message for changed inputs or plans. Free-text receipts bind the template catalog at admission. After a catalog change, a retry may only recover an existing matching launch.

命令直接校验模板和参数。自然语言首次提交时分别核对启动意图和计划一致性。不确定、明确否定、引用、普通并行、参数错误、子代理请求和唤醒都不能单独授权启动。模型判断可能出错。`Loop` 的 `Registered` 和 `Stages` 走同一[启动入口](../../src/workflow/launch.rs)。`Attach` 只观察已有运行。旧的未投递计划缺少授权时等待确认。

Commands pin the template and inputs. Free text requires both explicit intent and a matching proposal. Ambiguity, denial, quotations, generic parallel work, malformed arguments, child messages and wakeups do not grant launch authority. Model classification can err. [Ordered loops](../../src/looping/workflow.rs) use the same admission path for `Registered` and `Stages`. `Attach` only observes. Unsent legacy plans without admission await confirmation.

## 编译与派发 / Compilation and dispatch

1. [编译器](../../src/workflow/compile.rs) 校验图和变量。`{input}` 和 `{{name}}` 只展开一次，缺参拒绝启动。`list`、`describe` 和 `proposals` 从提示词推导 `vars`。The compiler checks the graph and expands input and named placeholders once. Missing arguments fail. Discovery derives variables from prompts.
2. [协调存储](../../src/tasks/coordination/store/launch.rs) 在同一事务写入快照、任务和依赖。重放相同请求返回同一运行。Loop 新图等待监听登记后才允许派发。A transaction persists the snapshot, steps and edges. Replay returns the original run. An ordered launch waits for a registered watch before dispatch.
3. [Workflow 调度器](../../src/workflow/scheduler.rs) 通过 [Subagents](SUBAGENTS_CAPABILITY.md) 派发就绪步骤，重新核对身份、预算和运行状态。团队调度器只领取团队任务。The scheduler dispatches ready steps through supervised Subagents and rechecks identity, budget and state. TeamDispatcher claims team tasks only.
4. [输出校验](../../src/teams/dispatcher/output_contract.rs) 要求有 `schema` 的回复为符合约束的单个 JSON 文档，失败按失败步骤处理。A pinned schema requires one matching JSON document before success. Invalid output counts as failure.

## Agent 步骤的执行模式 / Agent step execution mode

在 Agent 步骤上可选填 `execution_mode`，值为 `chat`、`work`、`code`、`design` 或 `research`。编译器把声明写入该步骤的协调任务元数据。省略时遵循[任务模式优先级](MODE_SYSTEM.md)，不会触发 Auto 推理。Clarify 和 Collect 步骤不执行 Agent，不能声明模式。JavaScript 导入使用带引号的字面量，如 `agent('build', { executionMode: 'code' })`。

An Agent step may set `execution_mode` to `chat`, `work`, `code`, `design` or `research`. [Compilation](../../src/workflow/compile.rs) copies the declaration to that step's coordination task. An omitted mode follows [task precedence](MODE_SYSTEM.md) without invoking Auto. Clarify and Collect reject mode declarations. JavaScript imports require a quoted `executionMode` literal.

## 依赖与审核 / Dependencies and review

汇合步骤的依赖来自 `dependsOn` 与 `collectFrom` 的并集。两处都写了同一来源时只创建一条依赖。两类引用共同成环会在创建任务前被拒绝。归并结果仍按 `collectFrom` 的顺序排列，仅在 `dependsOn` 中出现的步骤只约束执行顺序。

A collect step waits for the union of `dependsOn` and `collectFrom`. A shared source creates one edge. Cycles across both sets are rejected before task creation. The reducer reads results in `collectFrom` order. Entries exclusive to `dependsOn` only constrain execution order.

默认情况下，失败或取消的上游使后续任务无法满足依赖。`tolerate_failed_deps: true` 仅对该步骤的直接失败或取消依赖生效，交接上下文标明缺失输入。该选项不向下继承，Clarify 不支持它。`review: true` 使成功步骤停在 `WaitingReview`。主会话代理或发起用户可以审核，执行子代理不能自审，明确要求人工的关卡只接受用户操作。

A failed or cancelled dependency normally blocks its consumers. Tolerance applies only to that consumer's direct failed or cancelled dependencies. Handoff identifies missing inputs. Clarify rejects tolerance. Review holds a successful attempt in `WaitingReview` until the parent agent or initiating user reviews it. Children cannot approve themselves. Human-only decisions wait for the user.

需要人工批准时，在步骤上同时设置 `review: true` 和 `humanApprovalRequired: true`（WorkflowDef 使用 `human_approval_required`）。缺少审核开关时校验失败。发起用户从 `status` 取得运行和任务标识，在原会话单独发送 `approve <run_id> <task_id>` 或 `reject <run_id> <task_id>`。主代理据此调用 `workflow_step_review`，不能自行替用户决定。若还要求 `require_grounding`，批准时必须附上测量证据。

For a user-only decision, set both `review: true` and `humanApprovalRequired: true` on the step (`human_approval_required` in WorkflowDef). Validation rejects the flag without review. The initiating user reads the run and task IDs from `status` and sends exactly `approve <run_id> <task_id>` or `reject <run_id> <task_id>` in the originating conversation. The parent invokes `workflow_step_review` to carry out that decision. With `require_grounding`, approval still requires a measurement.

## 查询、重试和归档 / Inspection, retry and archiving

在 Panel 继续已有外部频道会话时，普通 Workflow 结束后向该会话绑定的原频道发一条状态汇总。Core 在提交时记录原地址，发送前再次核验会话权限和地址。客户端提供的频道名、Panel 合成会话地址都不能指定收件人。没有绑定地址时从原会话查询状态。有序运行、团队运行和主动取消不走此通知队列。领取后发生崩溃或投递结果不明时，系统不会自动重发，可能漏掉这一条通知。

When a Panel user continues a session from an external channel, a regular workflow sends its final status summary to the session’s bound origin. Core captures the origin at commit and checks access and the address again before sending. Neither a client-supplied channel nor a synthetic Panel conversation can select the recipient. For sessions without a bound origin, query status in the original session. Ordered runs, team runs and explicit cancellation bypass this queue. A crash after the claim or an uncertain send can lose a notification because the sender avoids automatic redelivery.

[工具](../../src/builtin_tools/workflow_tool.rs)通过 `runs` 和 `status` 查询当前会话的运行。同名多次执行必须指定 `run_id`。旧团队历史与控制保留 `team_id`。暂停保留已完成结果。取消后，迟到的成功回执不能恢复任务。确定失败按预算和 `max_retries` 处理。

Use `runs` and `status` in the originating session. Supply `run_id` when several runs match. Historical team runs retain `team_id` for inspection and controls. Pause preserves finished results. Late success cannot revive cancellation. Confirmed failures follow retry limits and budgets.

升级会保留旧任务。旧版的 `origin_session` 可修改，单凭它无法确认归属。缺少可信归属的任务不参与自动调度。有本地协调数据库读取权限的维护者可执行 `SELECT * FROM coord_scope_diagnostics`，查看未归属任务数和隔离依赖边数。

Upgrades preserve existing tasks. Editable legacy `origin_session` metadata cannot prove ownership. Tasks without verified ownership stay out of automatic scheduling. Operators with read access to the local coordination database can run `SELECT * FROM coord_scope_diagnostics` for counts of unattributed tasks and quarantined edges.

[恢复授权](../../src/workflow/control.rs)要求用户在主会话单独发送 `resume <run_id>` 或 `retry <run_id>`。结果未知时，先按子运行核实。无法确认时可取消，或由用户发送 `retry <run_id> accept-duplicate-risk` 明确承担重复执行风险。

For manual recovery send the exact plain-text request above in the parent conversation. Reconcile unknown delivery by child identity first. An unresolved attempt requires cancellation or explicit user acceptance of the risk of duplicate execution.

[归档](../../src/workflow/archive.rs)根据派发链路，将子孙会话的委派正文、回复、工具调用、结果和错误脱敏后写入主会话记忆。`status` 分开报告归档进度和步骤结果。归档状态为 `pending`、`saved`、`failed`、`disabled` 或 `deleted`。普通委派和注册成员不加入这条链路。

Archive replay follows dispatch lineage to store redacted delegation text, replies, tool calls, results and errors from descendants in root-session memory. Status reports archiving separately from step outcomes. Ordinary delegation and registered team members stay outside that lineage.

## 模板维护与互转 / Template maintenance and interchange

`save` 拒绝覆盖无法解析的已有文件。检查原文后可删除或使用 `import` 明确替换。导出 `.mjs` 时保留嵌入清单。移除清单后，只解析受支持的 JavaScript 子集，部分汇合与跳边可能无法还原。

`save` refuses to overwrite an unreadable template. Inspect it before deleting or explicitly importing a replacement. Preserve the embedded manifest on [export](../../src/workflow/interop/export.rs). Without it, the supported JavaScript subset can lose partial joins or edges that skip stages.
