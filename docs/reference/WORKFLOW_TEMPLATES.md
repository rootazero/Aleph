# Workflow Templates

> Declarative, named, re-runnable workflow templates that compile into the
> existing coordination-task DAG. Added 2026-05-29.

## Motivation

Anthropic's [*Building Effective Agents*](https://www.anthropic.com/research/building-effective-agents)
distinguishes two shapes:

- **Agents** — the LLM dynamically directs its own process. Aleph already has
  this: the Think→Act harness loop, and the **LLM-authored** team task DAG
  (`coord_tasks` created at runtime by a leader agent via `task_create`).
- **Workflows** — LLMs orchestrated through **predefined code paths**. This is
  the piece Aleph lacked: a workflow you can *author once, name, save, and
  re-run* with new inputs.

Gap analysis against the reference project (OpenHands) confirmed OpenHands has
**no** workflow/DAG engine at all (single-agent event loop + keyword-triggered
"microagents" for knowledge injection). Aleph's execution infrastructure
(DAG + dispatcher + harness) already exceeds it; the only real gap was the
declarative **template** layer.

## Design — connect, don't rebuild

A template never gets its own scheduler or reasoning. It is pure data that
**compiles down** to the infrastructure that already exists:

```
WorkflowDef (template)  ──compile──▶  coord_tasks (blocked_by edges)
                                              │
                                     TaskScheduler
                                              │
                                     执行者步骤派发，澄清与汇总直接处理
```

| Concern              | Reused module                                            |
|----------------------|----------------------------------------------------------|
| 执行步骤 | `Agent` 通过执行引擎运行，`Clarify` 与 `Collect` 不派发代理 |
| 调度与并发 | [共用调度器](../../src/tasks/coordination/scheduler.rs) |
| Dependency DAG and cycle check / 依赖图与环检测 | [`tasks::coordination`](../../src/tasks/coordination/dag.rs) (`blocked_by`) |
| Prompt chaining (upstream outputs) | `teams::dispatcher::handoff::build_handoff_context` |
| Human-in-the-loop control points | `workflow_step_review` tool (approve/reject/retry/skip) |
| Visualisation        | `team_workflow_canvas` (Obsidian JSON Canvas)            |

[启动服务](../../src/workflow/launch.rs)核对请求来源、模板与执行者。运行归属、步骤和依赖由[协调任务库](../../src/tasks/coordination/store/runs_graph.rs)持久化。

## Module layout (`src/workflow/`)

- `def.rs` — `WorkflowDef` / `WorkflowStepDef` schema, `validate()` (unique
  ids, resolvable deps, acyclic via Kahn topo-sort), `render_prompt` /
  `scan_prompt` / `RunInputs` / `referenced_vars` (see *Run args* below).
- `store.rs` — atomic file persistence under `$ALEPH_HOME/workflows/*.json`
  (temp-file + rename), reusing `canvas_io::sanitise_name` for traversal-safe
  filenames.
- [编译器](../../src/workflow/compile.rs)的 `materialize` 保留旧团队入口。新运行由 `materialize_bound` 接收已授权的运行规格，按拓扑序生成步骤、依赖、`StepPins` 与失败容忍标记，交给 `commit_run` 原子提交。团队步骤写入 `dispatcher`，个人步骤写入 `personal_dispatcher`。

## Agent 步骤的执行模式 / Agent step execution mode

在 Agent 步骤上可选填 `execution_mode`，值为 `chat`、`work`、`code` 或 `design`。编译器把声明写入该步骤的协调任务元数据。省略时遵循[任务模式优先级](MODE_SYSTEM.md)，不会触发 Auto 推理。Clarify 和 Collect 步骤不执行 Agent，不能声明模式。JavaScript 导入使用带引号的字面量，如 `agent('build', { executionMode: 'code' })`。

An Agent step may set `execution_mode` to `chat`, `work`, `code` or `design`. [Compilation](../../src/workflow/compile.rs) copies the declaration to that step's coordination task. An omitted mode follows [task precedence](MODE_SYSTEM.md) without invoking Auto. Clarify and Collect reject mode declarations. JavaScript imports require a quoted `executionMode` literal.

## LLM surface (R8 — everything is a tool)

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

**失败与恢复**　默认情况下，失败或取消的来源会阻止汇总。汇总步骤设置 `tolerate_failed_deps: true` 后，跳过这些来源。已完成的来源缺少结果时汇总失败，空字符串仍算有效结果。调度器仅在任务仍符合条件时写入终态，重启后不会重复结算。[有序工作流](../../src/looping/workflow.rs)仍通过 `validate_ordered()` 拒绝 `Collect`。

**运行控制**　[状态与控制入口](../../src/gateway/handlers/coordination.rs)核对发起人和会话，单次查询同时加载授权所需的上级运行。`can_pause` 和 `can_resume` 表示整次运行可用的操作。只有澄清问题时应回答问题。并行步骤仍在排队时可以暂停运行。重新启用能力后，原发起人须显式恢复，已保存的依赖和单独暂停保持有效。没有明确归属的旧暂停记录和效果未知的派发须单独核实。

**组合**　[步骤类型](../../src/workflow/def.rs)可声明带轮数和派发上限的 `Swarm`。反向调用保存的工作流须等待原用户批准。[子运行](../../src/tasks/coordination/child_run.rs)记录父运行和父步骤。批准后、子运行创建前，管理员停用 Tasks、Swarm 或 Workflow，或停用团队运行所需的 Teams，都会暂停该调用。重新启用或重启不会自动创建子运行。发起人显式恢复后，仍有效的原提案继续执行。嵌套调用还须等待上级任务恢复。

**模板往返**　[导出器](../../src/workflow/interop/export.rs)在脚本头部嵌入完整清单。[导入器](../../src/workflow/interop/import/mod.rs)优先读取清单。仅修改脚本正文不会覆盖嵌入的清单。无清单时仅识别受支持的语法，应检查 `dropped` 和重建后的依赖。某个步骤只依赖上一层的部分任务时，只靠正文可能引入额外依赖。

### Run args — `{{name}}` placeholders (2026-09-03)

A step prompt may reference named values as `{{name}}` (`[A-Za-z0-9_]+`)
alongside the anonymous `{input}` every template has always had. Values are
supplied per run:

```
workflow(action='run', name='audit', team_id='t1',
         args={'region': 'the Arctic', 'topic': 'sea ice'})
```

- **The var list is derived, never declared.** `WorkflowDef::referenced_vars`
  scans the prompts (clarify questions included — an unsubstituted
  placeholder there is shown to a *human*). There is deliberately no
  `vars: [...]` manifest field: a declared list is a second spelling of a
  fact the prompts already state, and it goes stale the first time a prompt
  is edited without it.
- **`describe` / `list` / `proposals` report `vars`** — exactly the keys
  `run` will demand. `list` pays a second `store::load` per row for this
  (the `WorkflowMeta` index carries no prompts); that cost is deliberate.
- **`run` fails closed.** A missing arg is refused by name, not rendered:
  leaving the literal `{{region}}` in the prompt ships the *question* to the
  agent as if it were the instruction (P7).
- Both forms are resolved in **one pass** (`def.rs::scan_prompt`). A value is
  never re-scanned, so an arg whose text happens to contain `{input}` cannot
  be expanded a second time — no template injection through a run's own data.
  A `{{` that opens no valid name is copied through untouched, so prompts
  containing JSON or shell brace expansion survive verbatim.

### Tolerant fan-in — `tolerate_failed_deps` (2026-09-03)

By default a dependency edge means "I need this step's output", so a
`Failed`/`Cancelled` upstream leaves the dependent permanently
`Unsatisfiable`. A **synthesis / report / cleanup** step can opt out:

```json
{ "id": "synthesise", "agent": "writer", "prompt": "...",
  "depends_on": ["scan_a", "scan_b"], "tolerate_failed_deps": true }
```

- **Scope is narrow and per-step**: it tolerates only that step's **direct**
  dependencies, and only for that step. It is not inherited down the DAG; a
  step whose direct parent is itself unsatisfiable stays blocked.
- **What the downstream prompt sees**: `handoff::render_dependency` renders
  the dead upstream as `### <subject> — failed` (`— was cancelled` for a
  cancelled one) and hands over the recorded
  error text explicitly labelled as a **missing input, not as output** — the
  member is told which input it did not get and why, instead of being
  launched silently short one input. (Test:
  `a_failed_dependency_is_named_as_a_missing_input_not_as_output`.)
- **Readiness lives in the task store**, gated on the
  `tolerate_failed_deps` metadata stamp `materialize` writes only when the
  flag is set — an unstamped task's row and behaviour are byte-identical.
  `CoordTaskStatus::satisfies_dependency` is deliberately unchanged: a failed
  producer still satisfies nobody; the *consumer* merely stops waiting. See
  [MULTI_AGENT_SYSTEM.md](MULTI_AGENT_SYSTEM.md) *Tolerant fan-in* for the
  three derivation sites.
- `validate()` rejects the flag on a clarify step (there is no agent run to
  tolerate a failure of).
- A tolerant dependent flips to `Pending` on the **next dispatcher tick**
  after its last live dep dies; `fail_task` emits no extra signal for it.

### Reading and re-running: `status` / `runs` / `rerun_failed`

- `status{include_output: true}` returns each step's bounded output
  (`MAX_STEP_OUTPUT_CHARS = 1200`). **`output` is gated on the step's
  status** — only `Completed` and `WaitingReview` produce one, the same way
  `error` is gated on `Failed`. `task.result` is the task's single free-text
  slot and the dispatcher also writes it on a retry-scheduled `Pending`
  (`"retry 1/3 in 8s after: …"`) and on `Cancelled` (`"cancelled: …"`);
  ungated, those diagnostics reached the model under a field documented as
  "the step's recorded output".
- `runs{name, team_id}` lists every run of a template on a team, newest
  first: `{run_id, started_at, steps, settled, summary}`. `started_at` is
  `min(created_at)` (the run's *birth*, not its latest activity) and
  `settled` reads `CoordTaskStatus::is_settled()` rather than hand-listing
  terminal statuses. **Zero runs is an empty list, not an `Err`** — "never
  run on this team" is an answer this face can give.
- `rerun_failed{name, team_id, run_id?}` re-queues a run's `Failed` steps
  plus every step left `Unsatisfiable` by one: retry budget reset
  (`retry::with_retry_budget_reset_at`), status back to `Pending`, `result`
  cleared, any leftover lock released with its *actual* holder, then one
  dispatcher signal. Completed steps keep their results and are not re-run
  (including a tolerant step that already ran). It deliberately does **not**
  stamp `workflow_notified`: the settle sweep re-arms the terminal
  notification the moment the run stops being fully settled, and stamping
  would suppress the summary for the re-run.
  ⚠️ Implementation note: the target set is selected from **one snapshot
  before any write**, because `Unsatisfiable` is *derived* — the first write
  makes the downstream rows read `Blocked` instead.

### `save` refuses to overwrite a file it cannot read

`store::load` returns `Err` both for "no such file" and "the file is there
and did not parse", and a step carries `deny_unknown_fields`, so one typo'd
key makes a template unreadable while it still holds every
model / effort / schema / phase / whenToUse the user authored. `save`
therefore probes `resolve_path_at(..).exists()` first: path absent →
`from_def` as before; path present but unreadable → **refuse**, carrying the
parse error plus the two ways out (`delete`, or `import save=true`). Reading
the fail-closed answer as "there is nothing to preserve" silently deleted
every extra, with a success message byte-identical to a first-ever save.

## Performance vs reference

Steps with no mutual dependency run **concurrently** on the dispatcher's
Tokio semaphore (`max_concurrent`, default 4) — true parallel fan-out that the
single-agent OpenHands design cannot express. Rust's type-safe schema rejects
malformed templates before they ever reach disk.

## 团队任务审核与界面入口

`review: true` 让成功的 Agent 步骤进入 `WaitingReview`，等待审核结论。通过 `workflow_step_review` 或 [Panel 团队工作台](../../interfaces/panel/modules/Teams.tsx)审核。下游依赖继续等待。`Clarify` 和 `Collect` 在模板校验时拒绝该标记。

[群聊输入框](../../interfaces/panel/modules/chat/TeamConversation.tsx)支持完整命令。[运行接口](../../src/gateway/handlers/coordination.rs)提供 `workflow.pending`、`workflow.confirm`、`workflow.list_runs`、`workflow.status` 和 `workflow.control`。模板保存与读取仍通过 `workflow` 工具执行。`Clarify` 暂停后，发起人可在原私聊或群聊的[运行活动](../../interfaces/panel/modules/chat/RunActivity.tsx)中选择选项或输入回答。回答成功后下游步骤继续按依赖调度。运行记录、群聊通知与已知限制见[实测](../superpowers/runs/2026-12-16-workflow-execution.md)。

### 私聊运行活动 / Private run activity

[Panel 刷新](../../interfaces/panel/modules/chat/readActivity.ts)每次读取 `teams.list`，再并发调用 Workflow 和 Swarm 各自的 `pending`、`list_runs`。有可见团队时传入 `session` 与 `include_teams: true`。Core 按发起人和会话查询，再校验原会话、团队状态、所有者和项目范围。结果包含个人运行和该私聊显式指定团队的运行，排除团队窗口。刷新时重新授权，失去权限的记录移除。团队窗口仍按 `team_id` 读取。

A successful aggregate response carries `includes_teams: true`. Only successful reads without this marker need the legacy per-team fallback. Each capability keeps its own admission checks. A transient Workflow read failure preserves unanswered retries with their original request IDs until a fresh authorized snapshot resolves them.
