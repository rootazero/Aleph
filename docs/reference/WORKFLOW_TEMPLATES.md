# Workflow 模板与会话编排

## 选择入口

普通进度跟踪使用 Tasks，独立并行工作可委派给 Subagents。Group 用于角色讨论，Teams 保存成员并承载团队群聊。用户需要固定步骤时使用 Workflow，需要动态分工时使用 Swarm。完整命令直接执行，自然语言发起共享运行时先预览，等待发起人确认。

`/workflow` 显示帮助、模板及会话历史。`/workflow run audit input` 和 `/workflow run audit {"input":"材料","args":{"region":"华东"}}` 保留位置输入与命名变量。输入形式不能改变成员绑定。没有 `binding` 的模板即使步骤与内置角色同名，也需要选择团队。若要明确指定团队和输入，请使用下列形式。

[工作流工具](../../src/builtin_tools/workflow_tool.rs)提供模板保存、列举、描述、删除、导入导出、提案、启动、状态、运行列表、重试失败步骤、暂停、恢复与取消。运行前须核对绑定类型。下例假设已有角色模板 `report` 和授权团队 `t1`。第二条命令仅在该团队具备所需成员时可用。

```text
/workflow run report --input "比较两份材料"
/workflow run report --team t1 --input "比较两份材料"
```

### 步骤与运行限制

只保存模板不会启动运行。`/workflow run report --input "比较甲乙"` 可直接执行角色模板。未指定团队的私聊使用临时子代理，结果回到发起会话。`--team <团队编号>` 指定团队。群聊沿用当前团队。成员模板缺少团队时要求选择，成员预检失败不会写入任务。自然语言提案需原发起人确认。

- 旧文件、旧客户端新建的定义和外部导入缺少 `binding` 时，按 `members` 读取。每个 `agent` 都是成员标识，传入非空 `role_mapping` 会被拒绝。
- 角色模板显式写 `binding: "roles"`。团队运行时，`role_mapping` 可以把角色映射到成员标识。未映射的角色只匹配同名成员。映射仅对本次运行生效。
- 同名保存省略 `binding` 时保留原值。保存、导入或接受提案均不能覆盖为另一种绑定。用户明确选择转换时，使用新名称和明确的绑定重新校验并保存，原模板不变。新生成的技能链提案使用 `roles`，旧提案转正保留原绑定。

| 步骤 | 模板要求 | 实际执行路径 |
| --- | --- | --- |
| `Agent` | 填写 `agent` 和 `prompt` | [个人执行](../../src/tasks/coordination/personal.rs)按固定角色派发，团队使用已核验的成员 |
| `Clarify` | 在 `prompt` 中填写问题，可省略执行者 | 跳过成员预检，调度器投递问题并等待回答 |
| `Collect` | `agent` 和 `prompt` 留空，`collect_from` 指定来源 | [汇总器](../../src/workflow/collect.rs)按声明顺序汇总，无需执行者。磁盘清单字段为 `collectFrom` |

**汇总顺序**　`collect_from` 与 `depends_on` 一起参与环路检查、拓扑排序和任务依赖。依赖边去重，汇总保留 `collect_from` 的声明顺序和重复项，与来源完成顺序无关。`reduce` 默认为 `concat`，用两个换行符连接原文。`json_array` 返回原文组成的 JSON 字符串数组。`first` 取首个去掉首尾空白后非空的原文，全部为空时返回空字符串。

[跨重启恢复](WORK_CONTINUITY.md)沿用运行快照和步骤各自的已确认模型。缺少原模型或执行证据时保留暂停，已完成依赖由原调度器核对。

**失败与恢复**　默认情况下，失败或取消的来源会阻止汇总。汇总步骤设置 `tolerate_failed_deps: true` 后，跳过这些来源。已完成的来源缺少结果时汇总失败，空字符串仍算有效结果。调度器仅在任务仍符合条件时写入终态，重启后不会重复结算。[有序工作流](../../src/looping/workflow.rs)仍通过 `validate_ordered()` 拒绝 `Collect`。

**运行控制**　[状态与控制入口](../../src/gateway/handlers/coordination.rs)核对发起人和会话，单次查询同时加载授权所需的上级运行。`can_pause` 和 `can_resume` 表示整次运行可用的操作。只有澄清问题时应回答问题。并行步骤仍在排队时可以暂停运行。重新启用能力后，原发起人须显式恢复，已保存的依赖和单独暂停保持有效。没有明确归属的旧暂停记录和效果未知的派发须单独核实。

**组合**　[步骤类型](../../src/workflow/def.rs)可声明带轮数和派发上限的 `Swarm`。反向调用保存的工作流须等待原用户批准。[子运行](../../src/tasks/coordination/child_run.rs)记录父运行和父步骤。批准后、子运行创建前，管理员停用 Tasks、Swarm 或 Workflow，或停用团队运行所需的 Teams，都会暂停该调用。重新启用或重启不会自动创建子运行。发起人显式恢复后，仍有效的原提案继续执行。嵌套调用还须等待上级任务恢复。

**模板往返**　[导出器](../../src/workflow/interop/export.rs)在脚本头部嵌入完整清单。[导入器](../../src/workflow/interop/import/mod.rs)优先读取清单。仅修改脚本正文不会覆盖嵌入的清单。无清单时仅识别受支持的语法，应检查 `dropped` 和重建后的依赖。某个步骤只依赖上一层的部分任务时，只靠正文可能引入额外依赖。


## 启动、授权与重放

[启动服务](../../src/workflow/launch.rs)核对请求来源、模板与执行者。运行归属、步骤和依赖由[协调任务库](../../src/tasks/coordination/store/runs_graph.rs)持久化。

[共享调度器](../../src/tasks/coordination/scheduler.rs)领取团队任务和有运行绑定的个人步骤。`coord_runs` 记录运行，`coord_run_steps` 绑定步骤。私聊和群聊都按原始请求、用户和目的地核对，预览不能代替确认。普通任务、团队运行和个人运行的读写均需核对归属。

未指定团队的有序 Loop 及旧会话运行使用[会话启动服务](../../src/workflow/session_launch.rs)。新模板运行与内联计划走共享启动入口。个人内联计划需要显式 `roles`，确认时重新检查冻结的清单与角色。两类运行分别读取自己的记录，不根据元数据复制任务，也不在一个入口拒绝后自动尝试另一个入口。

[消息入口](../../src/gateway/handlers/agent.rs)使用已认证主体、作用域、主会话和当前消息建立凭据。客户端在同一身份和原始请求下可用返回的 `message_id` 作为 `retry_message_id` 重放。新请求另发消息。模板、输入或计划变更需要重新发起。自然语言回执绑定准入时的模板目录。目录改变后，原回执只能取回已提交且计划一致的运行。

会话内联计划核对用户意图和计划一致性。引用、否定、子代理消息和唤醒都不能单独授权启动。Loop 的 `Attach` 只观察。带团队的已确认计划恢复时重新核对模板、原会话与成员清单，缺少授权的旧计划等待确认。

## 编译与派发

1. [编译器](../../src/workflow/compile.rs) 校验图和变量。`{input}` 和 `{{name}}` 只展开一次，缺参拒绝启动。`list`、`describe` 和 `proposals` 从提示词推导 `vars`。
2. [协调存储](../../src/tasks/coordination/store/launch.rs) 在 `coord_workflow_runs` 的同一事务写入快照、任务和依赖。重放相同请求返回同一运行。Loop 新图等待监听登记后才允许派发。
3. [Workflow 调度器](../../src/workflow/scheduler.rs) 通过 [Subagents](SUBAGENTS_CAPABILITY.md) 派发就绪步骤，重新核对身份、预算和运行状态。
4. [输出校验](../../src/teams/dispatcher/output_contract.rs) 要求有 `schema` 的回复为符合约束的单个 JSON 文档，失败按失败步骤处理。

## Agent 步骤的执行模式 / Agent step execution mode

在 Agent 步骤上可选填 `execution_mode`，值为 `chat`、`work`、`code`、`design` 或 `research`。编译器把声明写入该步骤的协调任务元数据。省略时遵循[任务模式优先级](MODE_SYSTEM.md)，不会触发 Auto 推理。Clarify 和 Collect 步骤不执行 Agent，不能声明模式。JavaScript 导入使用带引号的字面量，如 `agent('build', { executionMode: 'code' })`。

## 依赖与审核

需要人工批准时，在步骤上同时设置 `review: true` 和 `humanApprovalRequired: true`（WorkflowDef 使用 `human_approval_required`）。缺少审核开关时校验失败。发起用户从 `status` 取得运行和任务标识，在原会话单独发送 `approve <run_id> <task_id>` 或 `reject <run_id> <task_id>`。主代理据此调用 `workflow_step_review`，不能自行替用户决定。若还要求 `require_grounding`，批准时必须附上测量证据。

## 会话历史、重试和归档

在 Panel 继续已有外部频道会话时，普通 Workflow 结束后向该会话绑定的原频道发一条状态汇总。Core 在提交时记录原地址，发送前再次核验会话权限和地址。客户端提供的频道名、Panel 合成会话地址都不能指定收件人。没有绑定地址时从原会话查询状态。有序运行、团队运行和主动取消不走此通知队列。领取后发生崩溃或投递结果不明时，系统不会自动重发，可能漏掉这一条通知。

[工具](../../src/builtin_tools/workflow_tool.rs)通过 `runs` 和 `status` 查询当前会话的运行。同名多次执行必须指定 `run_id`。旧团队历史与控制保留 `team_id`。暂停保留已完成结果。取消后，迟到的成功回执不能恢复任务。确定失败按预算和 `max_retries` 处理。

升级会保留旧任务。旧版的 `origin_session` 可修改，单凭它无法确认归属。缺少可信归属的任务不参与自动调度。有本地协调数据库读取权限的维护者可执行 `SELECT * FROM coord_scope_diagnostics`，查看未归属任务数和隔离依赖边数。

[恢复授权](../../src/workflow/control.rs)要求用户在主会话单独发送 `resume <run_id>` 或 `retry <run_id>`。结果未知时，先按子运行核实。无法确认时可取消，或由用户发送 `retry <run_id> accept-duplicate-risk` 明确承担重复执行风险。

[归档](../../src/workflow/archive.rs)根据派发链路，将子孙会话的委派正文、回复、工具调用、结果和错误脱敏后写入主会话记忆。`status` 分开报告归档进度和步骤结果。归档状态为 `pending`、`saved`、`failed`、`disabled` 或 `deleted`。普通委派和注册成员不加入这条链路。

## 模板维护与互转

`save` 拒绝覆盖无法解析的已有文件。检查原文后可删除或使用 `import` 明确替换。导出 `.mjs` 时保留嵌入清单。移除清单后，只解析受支持的 JavaScript 子集，部分汇合与跳边可能无法还原。

## 团队任务审核与界面入口

`review: true` 让成功的 Agent 步骤进入 `WaitingReview`，等待审核结论。通过 `workflow_step_review` 或 [Panel 团队工作台](../../interfaces/panel/modules/Teams.tsx)审核。下游依赖继续等待。`Clarify` 和 `Collect` 在模板校验时拒绝该标记。

[群聊输入框](../../interfaces/panel/modules/chat/TeamConversation.tsx)支持完整命令。[运行接口](../../src/gateway/handlers/coordination.rs)提供 `workflow.pending`、`workflow.confirm`、`workflow.list_runs`、`workflow.status` 和 `workflow.control`。模板保存与读取仍通过 `workflow` 工具执行。`Clarify` 暂停后，发起人可在原私聊或群聊的[运行活动](../../interfaces/panel/modules/chat/RunActivity.tsx)中选择选项或输入回答。回答成功后下游步骤继续按依赖调度。运行记录、群聊通知与已知限制见[实测](../superpowers/runs/2026-12-16-workflow-execution.md)。

### 私聊运行活动 / Private run activity

[Panel 刷新](../../interfaces/panel/modules/chat/readActivity.ts)每次读取 `teams.list`，再并发调用 Workflow 和 Swarm 各自的 `pending`、`list_runs`。有可见团队时传入 `session` 与 `include_teams: true`。Core 按发起人和会话查询，再校验原会话、团队状态、所有者和项目范围。结果包含个人运行和该私聊显式指定团队的运行，排除团队窗口。刷新时重新授权，失去权限的记录移除。团队窗口仍按 `team_id` 读取。

A successful aggregate response carries `includes_teams: true`. Only successful reads without this marker need the legacy per-team fallback. Each capability keeps its own admission checks. A transient Workflow read failure preserves unanswered retries with their original request IDs until a fresh authorized snapshot resolves them.
