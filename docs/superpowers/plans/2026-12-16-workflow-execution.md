# Aleph 多智能体协作重构实施计划

> 执行者先读设计稿和本计划。按选定方式使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans`，逐项勾选完成的步骤。

**目标**　让用户能在私聊和现有 Panel 团队群聊中显式启动固定工作流或动态协作，随时核对谁在执行、哪些结果已交付、下一步需要谁决定。

**架构**　Tasks、Subagents、Group、Teams、Workflow、Swarm 分别拥有能力契约与生命周期。Tasks 只维护一套任务依赖、认领、调度和结算。Workflow 提供已确定的步骤，Swarm 接受模型逐轮提出的调整。Rust Core 判断授权、执行归属、预算和结果。Panel、命令和模型工具共用 Core 操作。

**技术栈**　Rust、Tokio、rusqlite、Serde、Gateway V1、NSH Panel、Python、Playwright。

**设计依据**　[已批准的设计稿](../specs/2026-12-16-workflow-execution-design.md)，提交 `422b191f3d`。起点为 `687f4b1e72` 的产品代码。三个阶段共享一套运行身份和调度，阶段末均可独立验证。未接通的操作不对外宣称可用。

## 全局约束

- [架构红线](../../reference/REDLINES.md)和[子系统路由](../../reference/SUBSYSTEM_ROUTING.md)适用于所有步骤。每阶段先在实际检出中执行 `graphify update .`，再用 `graphify query` 定位调用方。图谱、参考文档与当前代码不一致时按代码核实并记录差异。文档只写中文，代码注释用英文。
- 禁用的来源无专属数据库、连接、缓存、伴随进程或后台任务。沿用现有能力发现、权限、租约、事件和设置。不要用另一份静态清单代替生产来源。动态调用不绕过能力边界。
- AI 可以自行使用 Tasks 和 Subagents。自然语言发起 Workflow 或 Swarm 先预览，仅发起人可确认。参数完整的用户命令直接启动。模型文本、引用和参数不能授予启动权。保留 `/groupchat`、旧模板、旧运行和 `/loop` 跟踪。七种内置角色加用户定义，`delegate` 仍待定。
- 运行期间固定用户、来源会话、项目和执行目标。切换团队新开运行。群聊记录按团队共享，个人摘要回原会话。长期记忆沿用执行身份与作用域。重放和重试不重复派发，不推断不可确认的外部操作已完成。
- 在 `codex/workflow-execution` 上按路径提交，保留主工作区用户改动。不合并 `codex/subagent-chat-status`。引用该分支时固定 `64a6cb83f0`，按行为移植并验证，避免覆盖当前分支已有的任务写入与权限检查。

## 重点复核

1. 两个连接同时确认同一请求，提交成功后响应丢失。只能得到一次运行和一张任务图。见任务 3、8、14。
2. 项目切换或同名角色被覆盖后点击旧预览。旧确认失效，不能换人执行。见任务 5、8。
3. 仅由 `collect_from` 形成环或重复引用同一来源。先拒绝环路，依赖边去重，输出按声明顺序。见任务 6。
4. 最后一份预算被并发认领，模型还没汇总就重启。只允许一次扣款，原运行保持等待。见任务 11、12。
5. 两个同名运行与一轮聊天并发，窗口切换团队时旧请求迟到。原团队的内容和操作不会落入新团队。见任务 13 至 16。

## 文件与交付顺序

| 阶段 | 主要改动 | 可独立验收的结果 |
| --- | --- | --- |
| 一，任务 1 至 6 | `src/capability/`、`src/config/` 和各能力来源负责注册与启停。`src/tasks/coordination/store/` 持有运行归属和事务。`src/agents/` 提供角色。`src/workflow/` 规范模板及汇总 | 现有工具按真实来源启停。原有团队运行不产生半张任务图，角色目录与执行一致，团队模板可执行汇总 |
| 二，任务 7 至 12 | `src/tasks/coordination/` 负责共用调度和恢复。`src/teams/dispatcher/` 保留团队适配。新增 `src/swarm/` 负责提案与预算。`src/gateway/` 和 `src/builtin_tools/` 接入两种启动方式 | 私聊与团队共用运行控制，固定流程和动态协作能分别执行、组合、暂停与恢复 |
| 三，任务 13 至 16 | `src/teams/messages/`、`src/gateway/handlers/teams/`、`interfaces/panel/modules/` 接通群聊。`qa/` 记录真实运行与基线。`docs/reference/` 同步已验收行为 | 从现有群聊输入到交付和重连均可复现，六项能力可独立验证 |

下面以仓库根目录为准。在 Bash 中定义下方 `core_case` 后，使用同一条命令运行单项和回归。每次先确认输出包含目标测试名，过滤为零项不能算通过。新文件在同一提交接入相邻的 `mod.rs`。命令应在修改前先运行一次，保留基线。测试若需要新接口，先通过现有外部入口复现，单纯编译错误不能充当行为回归证据。签名中的 `Result<T>` 默认为 `crate::error::Result<T>`。每项只提交该项改动及测试。

```bash
core_case() { cargo test --locked -p alephcore --lib -- "$@"; }
```

## 第一阶段　能力、归属与既有执行路径

### 任务 1　把协作来源接到真实能力发现和设置

**文件**　改 `src/capability/{zahir_facade,projection_host,provider_backend,settings}.rs`、`src/bin/aleph-server/commands/start/mod.rs`、`src/gateway/{subagents/registration,handlers/capability_settings}.rs`、`interfaces/cli/src/commands/capability_settings.rs`、`interfaces/panel/shell/{capabilityRows,capabilityRows.test}.ts`、`src/config/{types/execution,live_apply,patcher,reload_impact}.rs`。在 `src/tasks/coordination/`、`src/group_chat/`、`src/teams/`、`src/workflow/` 各自新增 `capability.rs`。新增 `src/capability/collaboration_tests.rs`。Swarm 在任务 11 有实际操作时按此约定发布。

**接口**　每个新来源实现 `fn registration(provider: ProviderHandle) -> ProviderRegistration`。执行设置使用 `tasks:native`、`group_chat:native`、`teams:native`、`workflow:native`、`swarm:native`，保留 `subagents:native`。设置标识不替代 `CapabilityId`。保留 `aleph/agents` 下的 `subagents` 和现有会话清单身份。新来源在同一命名空间使用各自名称，圆桌使用 `group_chat`。

- [ ] 在 `collaboration_sources_follow_registration` 中从真实挂载的 Zahir 实例发现各来源，断言 `assert_ne!(roundtable.id, provider_group.id)`。核对来源能解析的操作、可订阅事件、版本和范围。注销同名重装后旧调用和订阅都失效。
- [ ] 运行 `core_case collaboration_sources_follow_registration`，确认新来源缺失。
- [ ] 复用 `ProviderRegistry`、`OwnershipTree` 与现有工具和资源适配。`register_subagents_provider` 目前只挂载生命周期。对每项能力，测试经同一来源绑定调用可用操作、接收范围内事件、撤销旧句柄和订阅。来源声明版本、操作、依赖和事件。仅发布实际有处理器的操作。配置沿用 `execution.subagents_enabled` 的热应用方式，为另外四项分别保存 `execution.<名称>_enabled`。任务 11 按同一路径接入 `execution.swarm_enabled`，默认可发现，批准前不分配运行资源。已有禁用项不被覆盖，启用操作前仍检查子工具配置与可见性。
- [ ] 运行 `core_case collaboration_sources_follow_registration capability_settings capability::ownership::`、`cargo test --locked -p aleph-cli capability_settings` 和 `python3 scripts/capability_wiring_audit.py`。检查条件写入冲突、同名替换、禁用后发现结果和再启用。
- [ ] 提交 `feat: 从协作来源发布能力和启停设置`。

### 任务 2　按需取得资源，停用时回收

**文件**　改 `src/bin/aleph-server/commands/start/{mod.rs,builder/agent_init/mod.rs,builder/agent_init/coord_stores.rs,builder/handlers/agents.rs,builder/handlers/system.rs}`、`src/gateway/{context,handlers/config,handlers/group_chat,inbound_router/group_chat_handler}.rs`、`src/executor/builtin_registry/builder/constructor/coord_team_tools.rs`、`src/capability/collaboration_tests.rs`。新增 `src/tasks/coordination/runtime.rs`、`qa/team_coordination/lifecycle.py`。

**接口**　`CoordRuntime::acquire(&self) -> Result<Arc<dyn CoordTaskStore>>` 和 `CoordRuntime::stop(&self) -> Result<()>` 均为异步。团队存储继续返回 `TeamStoreHandles`。生命周期由任务 1 的来源持有。每次调用另持有效租约，不能把裸存储引用当作永久授权。

- [ ] 加 `collaboration_cold_start_and_stop`。在空目录、Tasks 预先停用且无人持有共享库时启动，断言 `assert!(!home.join("data/coord.db").exists())`。已启用再关闭时验证句柄释放且数据保留。逐项覆盖发现、设置、待机和同名替换后迟到回调。将真实服务进程的冷启动检查写入新增的 `qa/team_coordination/lifecycle.py`，复用 `qa/team_coordination/run.py` 的隔离目录和服务启动。验证 Tasks 关闭仍能聊天、Teams 关闭仍有圆桌，独立委派不因 Workflow 关闭而失效。
- [ ] 运行 `core_case collaboration_cold_start_and_stop`，复现启动即开库或停用后仍能调用。另从真实服务进程记录打开的文件和后台执行器数。
- [ ] 将初始化阶段的开库与派发改为来源首次实际需要时取得，管理查询不启动执行器。拆开依赖双库的注册分支，使普通群聊无需任务库。能力关闭先撤销准入，停领、标注暂停、取消并等待运行退出，最后释放共享资源。保留失败状态和可重试原因。工具、RPC、渠道、后台唤醒分别验证租约。
- [ ] 运行 `core_case collaboration_cold_start_and_stop group_chat:: gateway::subagents:: teams::broadcast::`，再执行 `cargo build --locked --bin aleph-server`、`python3 qa/team_coordination/lifecycle.py target/debug/aleph-server` 与 `bash qa/teamchat_rooms/run.sh`。用停用矩阵复查首次并发访问只开一次库，关闭期间没有新认领。
- [ ] 提交 `refactor: 分离团队和任务资源的创建与停用`。

### 任务 3　一次事务保存运行、依赖与启动回执

**文件**　新增 `src/tasks/coordination/run.rs` 和 `src/tasks/coordination/store/runs_graph.rs`。改 `src/tasks/coordination/{mod,store/mod,store/schema,store/crud,store/tests}.rs`、`src/workflow/compile.rs`。

**接口**　`RunTarget::Personal { parent_agent: String }` 或 `RunTarget::Team { team_id: String, members: BTreeMap<String, String> }`。`RunOrigin` 含用户、会话、项目和回复地址。`RunSpec` 含编排类型、目标、来源、请求编号、授权摘要、固定快照、可选父运行及步骤。`StepDraft` 含逻辑步骤号、`NewCoordTask` 和逻辑依赖。新增 `CoordTaskStore::commit_run(&self, spec: &RunSpec, steps: Vec<StepDraft>) -> Result<RunReceipt>`，异步返回 `run_id` 与有序 `task_ids`。

- [ ] 在 `commit_run_is_atomic_across_connections` 注入第 2 步写入失败，断言 `assert_eq!((runs, tasks, edges, events), (0, 0, 0, 0))`。两连接重放相同请求得到相同编号，换输入拒绝，新请求允许重复启动。验证菱形图的两条并行边和旧版有序回执。
- [ ] 运行 `core_case commit_run_is_atomic_across_connections`，确认普通 `materialize` 逐条写入不能满足断言。
- [ ] 沿用 `coord_workflow_runs` 的旧回执和 `TransactionBehavior::Immediate`。增量添加受保护的运行、步骤关联及唯一请求键。复用 `64a6cb83f0` 的 `bind_request`、`workflow_task_ids` 和回滚测试思路，保留当前 `stamp_task_author` 语义。先分配全部编号和翻译依赖，再同事务校验、写入、读回，提交后发事件。普通图不能套用有序路径的“只依赖前一项”。保留旧运行读取及 `materialize_ordered` 约束。授权接入前只迁移已有团队路径，个人行使用旧调度器不识别的受保护标记。
- [ ] 运行 `core_case commit_run_is_atomic_across_connections workflow::compile:: tasks::coordination::store:: looping::workflow::`。同名团队模板切换到其他团队要新开运行，旧产出、在途任务和审核项目均不得转移。验证重启重发、空步骤的动态运行、失败回滚和无重复事件。
- [ ] 提交 `feat: 原子保存编排运行和任务依赖`。

### 任务 4　统一任务可见性和操作权限

**文件**　改 `src/tasks/coordination/{run,store/crud,store/observation,store/comments,store/journal}.rs`、`src/teams/scoped.rs`、`src/builtin_tools/task_manage/{create,list,wait,update}.rs`、`src/builtin_tools/team/{mod,task_control,task_comment,task_read_artifact,task_review,task_submit,task_exit_journal,workflow_step,workflow_canvas}.rs`、`src/looping/task_events.rs`、`src/gateway/{event_visibility,handlers/teams/tasks,handlers/teams/workflow}.rs`。在 `src/teams/scoped.rs` 和 `src/tasks/coordination/store/tests.rs` 补测试。

**接口**　`async fn task_access(store: &dyn CoordTaskStore, teams: Option<&dyn TeamStore>, task: &CoordTask, action: TaskAccess) -> Result<()>`。`TaskAccess` 区分读取、编辑、审核、控制。按任务 3 的关联查归属，调用身份取自可信作用域。

- [ ] 加 `run_access_is_scoped_on_every_surface`。同用户不同项目、同项目不同用户、同用户不同会话各试一次，断言 `assert_eq!(hidden, missing)`。覆盖列表、等待、详情、评论、附件、事件、任务依赖、审核和唤醒。原有无团队任务维持旧规则。
- [ ] 运行 `core_case run_access_is_scoped_on_every_surface`，确认仅看 `team_id` 无法区分个人运行。
- [ ] 按关联先批量筛选再分页计数。旧任务继续走 `task_team_reachable`。个人运行检查用户、项目和父会话。团队运行检查当前可达范围和具体操作权限。受保护字段不接受通用工具补丁，评论和依赖不能跨范围引用。订阅逐次核权。授权过期返回统一不可用结果。
- [ ] 运行 `core_case run_access_is_scoped_on_every_surface teams::scoped:: gateway::handlers::teams:: tasks::coordination::`。验证撤权后旧观察快照、旧链接和旧订阅均不可再读。
- [ ] 提交 `fix: 按运行归属限制任务读写和订阅`。

### 任务 5　让模型看到的角色与实际委派一致

**文件**　改 `src/agents/{registry,loader,allowlist_tool_service,subagent_tool/loop_tool,subagent_tool/spawn,subagent_tool/tests}.rs`、`src/orchestrator/harness_bridge/prompt_build.rs`、`src/thinker/layers/agent_catalog.rs`。在 `src/agents/registry.rs` 与 `src/agents/subagent_tool/tests.rs` 测试。

**接口**　`AgentRegistry::spawnable_roles(&self, project_root: Option<&Path>) -> Vec<AgentDef>`。沿用 `resolve_spawnable`。用 `RolePin { id: String, source: String, digest: [u8; 32] }` 固定实际定义与权限，参考 `64a6cb83f0` 的 `RoleKey`。不引入额外模型配置。

- [ ] 加 `role_catalog_matches_dispatch` 和 `role_boundaries_survive_batch`。遍历 `default, coder, explore, researcher, plan, verify, loop-auditor`，断言 `assert_eq!(advertised, dispatchable)`。补仅项目可见、用户自定义 `delegate`、同名覆盖、插件冲突、未知角色、`main` 以及按项选择覆盖批次默认角色。
- [ ] 运行 `core_case role_catalog_matches_dispatch role_boundaries_survive_batch`，复现项目独有角色未进入目录。
- [ ] 枚举项目、用户、内置和可见插件候选，用同一解析器消歧。统一提示词、错误和启动前校验。保留 `when_to_use`。未知角色不回落。`explore` 和 `plan` 的只读限制落实到工具执行。`verify` 与 `loop-auditor` 使用独立上下文，仍受父权限约束。检查复合工具、批量和后台三条路径。
- [ ] 运行 `core_case role_catalog_matches_dispatch role_boundaries_survive_batch agents::registry:: agents::loader:: agents::subagent_tool::`。断言用户覆盖撤销后旧角色摘要失效，项目 A 的角色在 B 不可用。
- [ ] 提交 `fix: 统一子代理角色发现与委派权限`。

### 任务 6　保留模板成员绑定并接通汇总

**文件**　改 `src/workflow/{def,compile,collect,store,proposal,interop/manifest,interop/import/mod,interop/export}.rs`、`src/builtin_tools/workflow_tool.rs`、`src/teams/dispatcher/schedule/mod.rs`。在 `src/workflow/{def,compile,collect}.rs` 和 `src/builtin_tools/workflow_tool.rs` 测试。

**接口**　`WorkflowBinding::{Members, Roles}` 使用小写线格式。`WorkflowStepDef::dependencies(&self) -> Vec<&str>` 返回去重的显式依赖和汇总来源。`CollectTaskMeta::reduce_outputs(&self, outputs: &BTreeMap<String, String>) -> Result<String>` 读取有序来源，失败容忍由调用方按模板决定。

- [ ] 加 `binding_round_trip_preserves_members`、`collect_edges_are_real_dependencies`、`team_collect_runs_without_member`。输入顺序为乙、甲时断言 `assert_eq!(concat, "乙\n\n甲")`。验证仅来源成环、重复边、空文本、缺失结果、失败容忍、逆序完成、三种汇总及重启后单次结算。
- [ ] 运行 `core_case binding_round_trip_preserves_members collect_edges_are_real_dependencies team_collect_runs_without_member`，确认现有入口错误地查找空成员，来源未形成依赖。
- [ ] 缺失绑定按 `members` 读取，新角色模板显式写 `roles`。只有用户明确转换并通过校验才改变旧绑定。另存、提案、导入导出保留原义。仅 Agent 查成员，映射优先，其次精确同名。缺项零写入。校验、拓扑、编译共用依赖，输出按未去重的原始来源顺序。移植 `64a6cb83f0` 的 `collect_workflow` 中同运行校验和条件结算，依次支持 `Concat`、`JsonArray`、`First`。无代理步骤不占名额。保留有序工作流拒绝汇总的约束。
- [ ] 运行 `core_case workflow:: builtin_tools::workflow_tool:: teams::dispatcher::schedule::`，使用真实工具、团队库、调度器验证终态和缺成员时零任务。
- [ ] 提交 `fix: 保留工作流绑定并执行有序来源汇总`。更新 [工作流限制](../../reference/WORKFLOW_TEMPLATES.md) 中已验证的部分。

## 第二阶段　共用调度与两种编排

### 任务 7　从团队执行器提取唯一调度循环

**文件**　新增 `src/tasks/coordination/scheduler.rs`。从 `src/teams/dispatcher/{mod,schedule/mod,schedule/select,schedule/failure,schedule/reclaim,schedule/settle}.rs` 移入通用部分。改 `src/teams/dispatcher/{runner,clarify,schedule/authority}.rs` 和 `src/bin/aleph-server/commands/start/builder/agent_init/mod.rs`。测试随被测逻辑移动。

**接口**　`TaskScheduler::dispatch_once(self: &Arc<Self>)` 为异步。`StepTarget::{Personal(RolePin), Member { team_id: String, agent_id: String }, Clarify, Collect}` 由已验证的运行绑定和步骤生成。任务 12 接通组合时再加入 `ChildRun`。`MemberDispatchTarget` 仅在团队适配内解析，公共层只持团队成员标识。保留现有 `signal` 和任务事件唤醒。

- [ ] 加 `one_scheduler_preserves_fairness`。同一任务由定时器和事件同时唤醒，断言 `assert_eq!(distinct_claims, 1)`。混合新旧任务、饱和会话、空闲团队、等待审核和已撤权成员。没有团队库时通过存储夹具插入个人任务，验证选择结果。真实入口在任务 9 验收。
- [ ] 运行 `core_case one_scheduler_preserves_fairness`，确认目前双库前置条件阻断个人路径。
- [ ] 迁移选择、认领、超时、重试、回收和结算，保留当前并发上限及按负责人公平分配。参考 `64a6cb83f0` 的 `select_with_capacity` 和 `workflow_tests.rs`。先验证来源和权限，再执行无代理步骤或取得执行名额。团队仍解析注册 Agent 或 ACP 外部执行器，维持 `team` 与 `team_chat` 的不同会话。移除旧循环启动点，保留旧调用需要的信号入口。
- [ ] 运行 `core_case one_scheduler_preserves_fairness tasks::coordination:: teams::dispatcher:: teams::run_mode::`。确认队列中旧任务可完成，满载的会话不阻塞其他会话，禁用或失效的来源没有派发。
- [ ] 提交 `refactor: 共用任务调度并分离成员执行`。

### 任务 8　绑定真实发起人和一次性确认

**文件**　新增 `src/tasks/coordination/launch.rs`、`src/workflow/launch.rs`。改 `src/tasks/coordination/store/{schema,runs_graph}.rs`、`src/gateway/{execution_engine/slash_command,inbound_router/command_handler,handlers/clarification}.rs`、`src/clarification/ask.rs`、`src/builtin_tools/workflow_tool.rs`、`src/looping/{control,workflow}.rs`。在两个 `launch.rs` 和 `src/gateway/execution_engine/slash_command.rs` 测试。

**接口**　`fn parse_run_command(text: &str) -> Result<Option<RunCommand>>` 只识别命令。`RunCommand` 携带工作流名称及输入或动态目标和可选团队。`LaunchService::prepare(&self, origin: &RunOrigin, request: RunCommand, proof: LaunchProof) -> Result<LaunchDecision>` 和 `LaunchService::confirm(&self, origin: &RunOrigin, request_id: &str, accepted: bool) -> Result<LaunchDecision>` 均为异步。`LaunchDecision::{Pending, Started, Declined}` 携带预览、回执或拒绝原因。`LaunchProof` 仅由 Core 构造，不从模型或客户端参数反序列化。

- [ ] 加 `launch_requires_original_human` 和 `launch_confirm_rechecks_snapshot`。测试用户命令、全角引号、引述示例、伪造确认、缺参、拒绝、过期、换项目、角色覆盖、模板变更和并发确认。断言 `assert_eq!((runs_before_confirm, tasks_before_confirm), (0, 0))` 及 `assert_eq!(first.run_id, replay.run_id)`。
- [ ] 运行 `core_case launch_requires_original_human launch_confirm_rechecks_snapshot`，复现旧工具可直接创建运行。补测同一发起人选择新团队时，旧运行无法原地换团队，只有获准共享的选定输入可以进入新运行。
- [ ] 复用 `64a6cb83f0` 中 `ParentTurn` 的真人消息校验与回执摘要。命令支持 `/workflow run <模板名> [--input <文本>] [--team <团队编号>]`、旧 `--action run --name … --team_id …` 和 `/swarm "<目标>" [--team <团队编号>]`。模型调用仅建预览。绑定原始消息、项目、授权快照、执行目标、结果去向和预算，确认与任务 3 同事务消耗。无交互渠道提示完整命令。`/loop` 新建执行同一检查，`Attach` 只读取已有授权。未接通的执行方式明确返回不可用。
- [ ] 运行 `core_case launch_requires_original_human launch_confirm_rechecks_snapshot slash_command:: looping::workflow:: builtin_tools::workflow_tool::`，验证只读查询、普通任务、直接委派和旧运行控制仍可用。
- [ ] 提交 `feat: 统一工作流与动态协作的发起和确认`。

### 任务 9　支持个人工作流的真实子会话

**文件**　新增 `src/tasks/coordination/personal.rs`。改 `src/builtin_tools/workflow_tool.rs`、`src/builtin_tools/workflow_tool/workflow_sub/dto.rs`、`src/workflow/{launch,compile}.rs`、`src/tasks/coordination/scheduler.rs`、`src/gateway/execution_engine/run_loop/inner.rs`、`src/agents/{subagent_tool/spawn,background_persistence,subagent_spawner/mod}.rs`、`src/a2a/sub_agent.rs`。在 `personal.rs` 和 `src/agents/subagent_spawner/tests.rs` 测试。

**接口**　`async fn launch_personal(&self, claim: &ClaimedTask, spec: &RunSpec, dispatch_id: &str, cancel: &CancellationToken) -> Result<()>` 仅表示接收启动。使用 `SubagentTool::launch_supervised` 和持久子运行终态。`WorkflowArgs` 启动、状态和控制的 `team_id` 改为可选。新运行按 `run_id` 从可信归属取目标。旧成员模板缺团队时保持待选择，旧名称查询仍按指定团队查找。

- [ ] 加 `personal_diamond_uses_real_children`。用同步屏障阻塞三项执行，断言 `assert_eq!((active, new_teams, permanent_members), (3, 0, 0))`。最后一项完成前汇总未启动。检查子会话不同、父会话收到委派结果、记忆停用和团队库缺失。
- [ ] 运行 `core_case personal_diamond_uses_real_children`，复现旧入口要求团队。
- [ ] 复用 `launch_native_loop_batch_item` 的父会话、工作区和权限重建。受保护的派发编号使用标准 UUID。启动前重新解析角色、预算、深度和租约，保留已有模型和输出约束。接入任务 7 的个人分支，明确指定团队时继续用团队成员。父会话收到委派记录、结果和摘要，禁止复制子会话全文。独立审核不替代人工审核。
- [ ] 运行 `core_case personal_diamond_uses_real_children agents::subagent_spawner:: gateway::subagents:: workflow:: teams::dispatcher::`，覆盖无法恢复父会话、只读工作区、调用取消、无代理步骤与私聊选择团队。
- [ ] 提交 `feat: 在原会话中用临时子代理执行工作流`。

### 任务 10　按认领和派发编号恢复，隔离旧结果

**文件**　新增 `src/tasks/coordination/recovery.rs`。改 `src/tasks/coordination/{scheduler,store/schema,store/crud,store/locks,store/settlement,store/runs}.rs`、`src/agents/{background_persistence,subagent_tool/recovery}.rs`、`src/teams/dispatcher/{runner,acp_bridge}.rs`、`src/builtin_tools/team/workflow_step.rs`。测试放在 `recovery.rs`。

**接口**　`enum DispatchEvidence { NeverSent, Running, Finished(ScheduledRunOutcome), Unknown }`。`async fn reconcile(&self, claim: &ClaimedTask, evidence: DispatchEvidence) -> Result<SettlementDisposition>` 以当次 `ClaimId` 和持久派发编号为条件。

- [ ] 加 `restart_does_not_replay_unknown_effects`。在认领、发送前、发送后、子运行返回前后、审核和取消时中断，断言 `assert_eq!(redispatched_unknown, 0)`，旧尝试回调不能覆盖已接受的新结果。
- [ ] 运行 `core_case restart_does_not_replay_unknown_effects`，确认当前仅靠过期锁无法区分结果未知和确定没发出。
- [ ] 在 `store/crud.rs` 的 `claim_scheduled_task_at` 事务内保存派发意图。由 `settle_scheduled_run` 核对认领编号。只有确定未发送时才补发。已结束补交，运行中恢复跟踪，未知保持暂停并展示核实入口。用户暂停只阻止后续认领，取消等回收。审批复核发起人或团队权限，执行者不能自审。重启不丢待澄清、待审核和停用原因。停根会话与关窗口分开处理。
- [ ] 运行 `core_case restart_does_not_replay_unknown_effects tasks::coordination:: teams::dispatcher:: agents::background_persistence::`，对回调、暂停和审批做并发重放，检查取消完成后在途数为零。
- [ ] 提交 `fix: 按派发证据恢复在途任务和人工决定`。

### 任务 11　让 Swarm 按反馈提出并提交分工

**文件**　新增 `src/swarm/{mod,capability,proposal,budget,coordinator,tests}.rs`、`src/builtin_tools/swarm.rs` 和 `src/tasks/coordination/store/swarm.rs`。改 `src/lib.rs`、`src/tasks/coordination/{scheduler,store/schema,store/crud,store/mod}.rs`、`src/agents/mod.rs`、`src/config/{live_apply,patcher,types/execution}.rs`、`src/capability/{settings,collaboration_tests}.rs`、`src/bin/aleph-server/commands/start/mod.rs`、`src/gateway/goal_budget.rs`、`src/executor/builtin_registry/{definitions,builder/constructor/coord_team_tools,registry/tool_registry_impl}.rs`、`src/builtin_tools/task_manage/create.rs`、`src/bin/aleph-server/commands/start/builder/agent_init/tool_catalog_init.rs`。补任务 1 的注册和设置测试。

**接口**　`Proposal { id: String, version: u64, changes: Vec<Change>, reason: String }`。`Change` 支持新增、修改未认领任务、撤销未开始任务、澄清、等待和汇总。`async fn apply_proposal(&self, run_id: &str, proposal: Proposal) -> Result<u64>` 返回已提交版本。`Budget` 记录获准和已用的决策轮数、派发次数，取父运行和本次上限中更严格的限制。

- [ ] 添加 `swarm_adapts_once_to_conflicting_evidence` 与 `swarm_last_credit_is_atomic`。相同输入分别跑固定模板和动态目标，注入冲突证据。断言 `assert_eq!((workflow_extra, swarm_extra), (0, 1))`。重复提案、旧版本、依赖环、已认领任务变更不产生新写入。并发争用最后一个名额仅一次成功。
- [ ] 运行 `core_case swarm_adapts_once_to_conflicting_evidence swarm_last_credit_is_atomic`，确认尚无动态入口和预算扣款。用旧版命令目录核对 `/swarm` 未提供。
- [ ] 接入任务 1 的真实 Swarm 来源和任务 8 的 `/swarm`。协调者由原会话模型或获准团队成员担任。任务、答复和审核的已提交变化按版本唤醒。模型提出调整，Core 同事务校验权限、版本、图和额度。追加时检查预算，决策前和认领时分别扣款，重试也计入。等待必须有唤醒来源。无未处理失败、缺项、在途或待审核项才允许全部完成。只保存可见理由和证据引用。
- [ ] 运行 `core_case swarm:: collaboration_sources_follow_registration capability_settings tasks::coordination::`。实测单项、三路调研、证据冲突补验证、失败重试四种负载的轮次与派发数。按实测确定初始默认值并写断言，任务 12 再验证嵌套场景。命令帮助与预览读同一配置。确认纯固定流程可在 Swarm 关闭时执行，反向同验。
- [ ] 提交 `feat: 按版本和预算执行动态多代理协作`。

### 任务 12　支持有边界的组合调用与预算恢复

**文件**　新增 `src/tasks/coordination/child_run.rs`。改 `src/workflow/{def,compile,interop/manifest,interop/export,interop/import/mod,launch}.rs`、`src/swarm/{proposal,budget,coordinator,tests}.rs`、`src/tasks/coordination/{launch,scheduler,recovery,store/swarm,store/schema}.rs`。在 `child_run.rs` 和 `src/swarm/tests.rs` 测试。

**接口**　`ChildSpec::{Swarm, Workflow}` 固定输入范围、目标或模板版本与预算。`async fn start_child(&self, parent_run_id: &str, parent_step: &str, child: ChildSpec) -> Result<LaunchDecision>` 复用任务 8。`BudgetDecision::{Increase, Finish, Cancel}` 只能由发起人提交。

- [ ] 加 `nested_runs_stay_in_scope` 和 `budget_pause_survives_restart`。父运行只剩一个执行名额时，子运行仍能完成。最后一次决策无汇总就重启，断言 `assert_eq!((new_dispatches, final_notices), (0, 0))`。验证重复追加、拒绝、主动结束、取消和父项联动。两个同名运行使用相同步骤号，分别核对子调用的父运行。实测嵌套时的总轮次和总派发数，核对默认预算能够覆盖已授权的代表性任务。
- [ ] 运行 `core_case nested_runs_stay_in_scope budget_pause_survives_restart`，确认子运行和预算等待缺失。
- [ ] 模板允许声明有界的 Swarm 步骤，动态提案可申请已保存的 Workflow。版本锁定的明示调用沿用授权，扩大范围必须新确认。继承目标和预算，拒绝递归、超深和跨团队。父步骤等待时释放名额。额度不足或不可读时停止新决策与派发，让在途收尾，按记录显示缺口。追加后延续原运行，主动结束按是否有可用成果结算部分完成或失败。取消、暂停、能力停用向下传播，父项保留自身失败规则。
- [ ] 运行 `core_case nested_runs_stay_in_scope budget_pause_survives_restart swarm:: workflow:: tasks::coordination::`。验证重启未自动加额，模板变化不改在途快照，临时嵌套拒绝时没有子任务。
- [ ] 提交 `feat: 固定组合调用范围并恢复预算等待`。

## 第三阶段　现有群聊、交付与整体验收

### 任务 13　让历史、最终摘要与已提交状态一致

**文件**　新增 `src/tasks/coordination/store/delivery.rs`。改 `src/tasks/coordination/store/{schema,crud,runs_graph,settlement,workflow_settlement}.rs`、`src/teams/{dispatcher/schedule/settle,messages/store,broadcast/mod}.rs`、`src/gateway/{handlers/teams/tasks,handlers/teams/tests,subagent_announce}.rs`。在 `delivery.rs` 和团队消息存储内测试。

**接口**　`RunRef { run_id: String, version: u64, step_id: Option<String>, task_id: Option<String> }`。`Notice` 含引用、类型、目标和摘要。`async fn deliver(&self, notice: &Notice) -> Result<()>` 用运行、版本、类型及步骤作稳定键。`ChatHistoryItem` 增加消息编号和可选引用，`ThreadItem` 与任务返回可选运行、任务和步骤编号。

- [ ] 加 `run_summary_replays_after_publish_loss`。在写入群聊后、发布前中断，断言 `assert_eq!((history_rows, rerun_steps), (1, 0))`。另测私聊指定团队、无附件文本、两个同名运行、超出 200 条历史和旧通知。
- [ ] 运行 `core_case run_summary_replays_after_publish_loss`，复现只有系统事件时刷新读不到摘要。
- [ ] 启动、待处理和终态的业务写入与待投递项共用协调库事务。团队消息库以稳定键幂等插入，持久化后才发布刷新事件。保留旧结算路径并排除已有新回执的运行。个人回原会话，团队任务与产出进入工作区。私聊内容不进团队历史，外部渠道送达未知单独显示。订阅按来源权限过滤。
- [ ] 运行 `core_case run_summary_replays_after_publish_loss teams::messages:: gateway::handlers::teams:: workflow_settlement::`。重启重投只补消息，旧回执不重复通知。
- [ ] 提交 `fix: 持久化编排通知并按原始会话投递`。

### 任务 14　从团队输入和私聊接入同一组操作

**文件**　新增 `src/gateway/handlers/coordination.rs`。改 `src/gateway/handlers/{mod,teams/canvas,teams/tasks,teams/workflow,teams/tests}.rs`、`src/gateway/{method_census,method_visibility,method_admin,server/connection/mod,server/connection/rpc}.rs`、`src/bin/aleph-server/commands/start/builder/{agent_init/mod,handlers/agents}.rs`、`src/teams/broadcast/mod.rs`、`src/builtin_tools/{swarm,workflow_tool,workflow_tool/workflow_sub/dto}.rs`。测试在两个处理器测试模块。

**接口**　`ChatSendParams` 增加可选 `request_id`。`teams.chat.send` 对编排返回 `run_id: null` 和 `orchestration: {kind, request_id, run_id?, pending_id?}`。`workflow` 和 `swarm` 各自提供 `.list_runs`、`.status`、`.pending`、`.confirm`、`.control`。`RunControl` 包括暂停、恢复、取消、失败重跑和预算决定。已有团队审核、单任务和聊天取消接口不改含义。

- [ ] 加 `team_command_does_not_fan_out` 和 `team_proposal_is_private_to_speaker`。两名真人已发言，无提及的命令只运行一次，断言 `assert_eq!((runs, fanouts), (1, 0))`。普通无提及消息仍只记录。多成员对同一消息只能产生一个待选建议。另一用户不可见、不可确认。
- [ ] 运行 `core_case team_command_does_not_fan_out team_proposal_is_private_to_speaker`，复现命令进入普通消息路径。
- [ ] 校验成员与真实发言人后，在普通广播前调用任务 8。拒绝跨团队命令，语法错误只回发起人。缺请求号时用可信的消息或传输标识，重发复用原号。将新方法接入真实鉴权、V1 和能力准入，查询及控制按运行编号，保留旧名称查询。控制与确认使用条件写入。重连能查询请求回执、待确认、运行、分工与预算。团队能力停用时不得从私聊绕过限制。成员回复必须携带原始发言人和原始消息编号，不能用成员自己的会话身份代发确认。
- [ ] 运行 `core_case team_command_does_not_fan_out team_proposal_is_private_to_speaker gateway::handlers::teams:: method_census v1_teams_surface_is_exact` 和 `bash qa/teamchat_rooms/run.sh`。核对两个用户、无提及命令和丢失响应后的重试。
- [ ] 提交 `feat: 从团队群聊单次启动和管理编排`。

### 任务 15　接通现有 Panel 窗口

**文件**　新增 `interfaces/panel/modules/chat/RunActivity.tsx`。改 `interfaces/panel/modules/{Chat,Teams,TeamBoard,chat/TeamConversation,chat/TeamDeliverables}.tsx`、`interfaces/panel/modules/{teamTasks,chat/clarification}.ts`、`interfaces/panel/App.test.tsx`。扩展 `qa/nsh_s2_shell/team_conversation.{py,cjs}`。

**接口**　`RunActivity` 接收当前会话、可选团队、现有 `PanelSdk` 和 `onOpenTask(runId: string, taskId: string): void`。`Teams` 接受可选 `runId`、`taskId` 定位，未指定才使用现有默认选择。按任务 14 回执分别保存回复编号与编排编号。

- [ ] 加 `TeamsRunActivity` 交互测试。两个同名运行并发时断言 `expect(openedTaskId).toEqual(requestedTaskId)`。停止聊天回复只发送 `teams.chat.cancel`。重连、切换团队、延迟响应和重复点击后不串组，不重复启动。覆盖输入法组合、普通草稿、外观命令和成员提及。
- [ ] 运行 `nsh test interfaces/panel --filter TeamsRunActivity`，确认目前缺少运行定位和单独取消。
- [ ] 在已有窗口展示发起人预览、共享范围、步骤、分工理由、预算、等待、失败恢复和文本交付。用户确认后重读状态。按运行与任务编号打开看板和实际产出，重用现有审核。发送未知先查回执。按会话和团队丢弃过期响应，断线按快照恢复。窄屏返回原焦点，显式区分停止回复与取消编排。
- [ ] 运行 `nsh test interfaces/panel --filter Teams`、`just panel-tsx-test` 和下方双宽度浏览器命令。检查实际截图、键盘操作、权限撤销、断网重连和用户切换。确保移动端能从交付物返回原群聊。
- [ ] 提交 `feat: 在现有会话查看进度审核并领取成果`。

### 任务 16　验证真实运行并同步定位文档

**文件**　新增 `qa/team_coordination/collaboration.py` 和 `docs/superpowers/runs/2026-12-16-workflow-execution.md`。复用 `qa/team_coordination/{run.py,drive.mjs}`、`qa/teamchat_rooms/run.sh` 与任务 15 的浏览器夹具。校对 `docs/reference/{FEATURE_LOCATOR,MULTI_AGENT_SYSTEM,WORKFLOW_TEMPLATES,GRAPH_LAYER,GATEWAY,SUBAGENTS_CAPABILITY,CAPABILITY_SETTINGS,SUBSYSTEM_ROUTING}.md`。

**接口**　`python3 qa/team_coordination/collaboration.py --server <路径> --out <新目录> --mode <controlled|live>`。受控模型驱动真实服务和子进程，真实模型单独验证选角。两种结果分开存，记录构建版本、每次角色、提交任务、执行身份、审核和投递。只使用隔离测试身份与合成材料。

- [ ] 增加 `test_collaboration_contract`。逐项关闭、替换和重启六项能力，使用两位用户走私聊、指定团队、群聊、圆桌和动态调整。断言 `assert actual_roles == requested_roles` 与 `assert leaked_records == duplicate_deliveries == 0`。另给真实模型七道不写角色名的独立任务，逐项对比预期与实际角色。不得把受控结果当成真实模型结果。
- [ ] 在 `687f4b1e72` 的独立构建上跑新增受控入口，确认旧版缺少个人工作流和动态协作。旧版用原有 `qa/team_coordination/run.py` 作可比较路径，记录原有失败与缺失项。
- [ ] 完成隔离服务、受控响应、故障注入、重启和产物记录。复测设计稿的 12 类验收，记录耗时、调用数、并发、重复记录、资源回收和样本数。先停新启动并核实在途任务，再用副本演练旧版读取和不认领新个人步骤。按实测更新功能地图、§4.3、§4.4、§4.5、§4.11、§6.6 及参考文档。逐项写明尚未验证的环境、行为和影响。
- [ ] 运行下方整体验收和 `git diff --check 687f4b1e72`。所有目标测试实际执行且无新增失败。检查新增文档链接、命令、源码路径和代码图谱，记录真实模型与界面结果。
- [ ] 提交 `test: 验证六项能力和群聊交付并同步功能定位`，检查仅包含任务文件，汇报未合并分支及剩余限制。

## 验收命令

任务 15 和 16 使用实际服务端与 Panel 构建，`BASELINE` 指向另一个检出在 `687f4b1e72` 构建的可执行文件。将对应提交检出到干净的独立工作树，在其中执行 `cargo build --locked --bin aleph-server` 后设置该绝对路径。各次执行创建独立证据目录，避免旧截图或缓存被复用。

```bash
set -e
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-subagents-provider
just panel-tsx-web
server=target/debug/aleph-server
out=$(mktemp -d)
for width in 1100 390; do
  python3 qa/nsh_s2_shell/team_conversation.py "$server" 'interfaces/panel/out-web/Aleph Panel' "$out/web-$width" --width "$width"
done
```

任务 16 在同一环境继续。每次比较用相同构建配置，分别报告原有测试和新增用例。

```bash
cargo test --locked -p alephcore --lib
cargo test --locked -p aleph-cli capability_settings
python3 scripts/capability_wiring_audit.py
bash qa/teamchat_rooms/run.sh
python3 qa/team_coordination/run.py "$BASELINE" "$out/comparison" --candidate "$server" --runs 5 --rounds 8
python3 qa/team_coordination/collaboration.py --server "$server" --out "$out/controlled" --mode controlled
python3 qa/team_coordination/collaboration.py --server "$server" --out "$out/live" --mode live
graphify update .
graphify query 'WorkflowTool TeamDispatcher CoordTaskStore TeamConversationView Swarm'
git diff --check 687f4b1e72
```
