# Subagents Capability / 子代理能力

## 配置和发行 / Configuration and distribution

`[execution].subagents_enabled` 默认启用。Core 启动时装配描述符、授权入口和观测视图。首次获准启动子运行时才解析发行物、启动 `aleph-subagents-provider` 并验证协议版本和代际身份。查询 `subagent.tree` 和读取 Gateway 指标无需启动 companion。

`[execution].subagents_enabled` defaults to `true`. Core composes the descriptor, authorized ingress, and observation view at startup. The first authorized child launch resolves the artifact, starts `aleph-subagents-provider`, and validates the protocol version and generation identity. The `subagent.tree` RPC and Gateway metrics require no companion process.

发行使用既有 provider manifest 约定。Subagents 的种类为 `subagents`，协议版本取自共享协议源码。安装和更新时校验平台、版本和 SHA-256。进程通过标准输入输出与 Core 双向通信。

Distribution uses the existing provider manifest convention with kind `subagents`. The protocol version comes from the shared schema. Artifact selection checks the platform, revision, and SHA-256. The worker communicates with Core over standard input and output.

`execution_config.update` 可在线停用、重新启用和调整并发上限。`[execution].subagents_provider_revision` 可选定已安装的版本，省略时读取安装目录的 `default`。有活跃代际时，Core 先校验候选发行物，再撤销旧代际的准入，等待其结算和退出。下一次获准执行启动新版本。候选校验失败时，RPC 拒绝修改，当前代际与已保存的版本选择保持原值。

`execution_config.update` applies enablement and concurrency changes while Core is running. The optional `[execution].subagents_provider_revision` selects an installed revision. When omitted, Core reads the installation's `default` selector. With an active generation, Core validates the candidate before revoking the current generation and waiting for it to settle and exit. The next authorized execution starts the newly selected revision. If candidate validation fails, the RPC rejects the update and preserves the running generation and saved revision.

- [发行构建 / Release build](../../scripts/build_release_binaries.sh)
- [应用打包 / App packaging](../../scripts/nsh_package.sh)
- [发行物解析 / Artifact resolution](../../src/gateway/pty/provider_install.rs)
- [协议和消息 / Protocol and messages](../../shared/protocol/src/subagents_provider.rs)

## 所有权和运行链路 / Ownership and execution

普通并行可以直接委派。用户明确发起的 [Workflow](WORKFLOW_TEMPLATES.md) 由 [Core 调度](../../src/workflow/scheduler.rs)，通过同一受监督的 Subagents 能力派发。调度器记录派发身份，归档器按后代链路写入主会话记忆。注册团队成员仍写各自的记忆。

Ordinary parallel tasks can delegate directly. Explicit user workflows use the supervised Subagents capability. Core records dispatch identity and archives descendant exchanges in root-session memory. Registered team members retain their own memories.

前台子运行遵循父 Run 的生命周期，后台子运行归根 Session。后台工具发出持久化启动意图并登记子运行后，由 tracker 持有取消令牌。显式停止根 Session 也会停止它名下已登记的子运行。Core 持有会话、模型、工具和持久化权限。Companion 通过受限的类型化回调运行共享 Harness 控制循环。Core 验证回调对应的代际、子运行句柄和操作，继续使用原有会话授权、路由和工具策略。

子进程的 `WorkerPorts` 和本地 `NativeControl` 都实现 `TurnDriver`。协议仍为 v1，工具请求必须对应刚才的模型回合。消息正文和执行回执留在 Core，子进程不能通过重复阶段或更换回合取得执行权。见 [阶段测试](../../crates/aleph-subagents-provider/tests/harness_ports.rs)。

The parent Run owns foreground children. The root Session owns background children. After a background tool dispatch records its intent and registers its child, the tracker owns its cancellation token. An explicit stop on the root Session cancels its registered children. Core retains authority over sessions, models, tools, and persistence. The companion drives the shared Harness control loop through typed callbacks. Core checks the generation, child handle, and operation and applies the existing session authorization, routing, and tool policies.

| 职责 / Responsibility | 实现 / Implementation |
| --- | --- |
| Core 准入及进程代际 / Core admission and worker generations | [Capability entry](../../src/gateway/subagents/mod.rs), [supervisor](../../src/gateway/subagents/supervisor.rs), [worker process](../../src/gateway/subagents/process.rs) |
| 子运行编排和 Harness 控制 / Child scheduling and Harness control | [companion](../../crates/aleph-subagents-provider/src/lib.rs), [shared control loop](../../crates/aleph-harness-runtime/src/lib.rs), [Core effect adapter](../../src/harness/agent/remote.rs) |
| 工具接口与结果可达性 / Tool interface and result addressability | [tool ingress](../../src/agents/subagent_tool/loop_tool.rs), [tracker](../../src/agents/background_tracker.rs), [sidecar](../../src/agents/background_persistence.rs), [recovery](../../src/agents/subagent_tool/recovery.rs) |
| 树快照、Panel 订阅和完成公告 / Tree snapshot, Panel subscription, and completion delivery | [tree RPC](../../src/gateway/handlers/subagent.rs), [tree projection](../../src/gateway/subagent_tree_relay.rs), [completion delivery](../../src/gateway/subagent_announce.rs) |
| Teams / 团队交互 | [显式委派 / Explicit delegation](../../src/builtin_tools/team/delegate.rs), [广播成员运行 / Ordinary member fanout](../../src/teams/broadcast/mod.rs) |

`subagent.tree` 继续使用现有会话可见性规则。Panel 订阅的事件名为 `run.subagent_tree`。后台结果沿用 `sub-bg-<request_id>` 与 sidecar 读取契约。取消、连接中断和无法确认的外部效果走终结或恢复路径。显式 `team_delegate` 在创建任务前执行 Subagents 准入，普通 Teams 成员广播仍由 Teams 管理。

`subagent.tree` retains its session visibility rules. Panel subscriptions use `run.subagent_tree`. Background results retain the `sub-bg-<request_id>` and sidecar read contracts. Cancellation, connection loss, and unconfirmed external effects feed settlement or recovery. Explicit `team_delegate` checks Subagents admission before creating a task. Teams still owns ordinary member fanout.

## 角色与执行结果

[个人编排](../../src/tasks/coordination/personal.rs)从模板步骤或 Swarm 派发的所有者取得启动时固定的角色，以隔离上下文运行。`workflow_role_pin` 随请求交给[执行引擎](../../src/gateway/execution_engine/run_loop/inner.rs)。团队成员和 Persona 圆桌各自保留身份。受控与真实模式分别记录选角和执行结果。请求角色、预期角色、子会话身份须一致，工具状态须非空且全部成功。真实模型自主选角另需授权的本地端口和模型名，缺少配置时没有选角样本，见[验收入口](../../qa/team_coordination/collaboration.py)。

[角色注册表](../../src/agents/registry.rs)内置 `default`（通用）、`coder`（编程）、`explore`（探索）、`researcher`（调研）、`plan`（规划）、`verify`（验证）和 `loop-auditor`（独立测量）。`main` 是主代理。`team_delegate` 是团队委派工具。两者都不在内置子代理角色列表内。

[加载器](../../src/agents/loader.rs)读取用户目录 `~/.aleph/data/agents/` 和项目目录 `.aleph/agents/`。[执行入口](../../src/agents/subagent_tool/loop_tool.rs)用 `resolve_spawnable` 解析当前项目可以委派的角色。检查模型可见的候选项时，分别核对[提示词构建](../../src/orchestrator/harness_bridge/prompt_build.rs)使用的目录和[工具参数定义](../../src/agents/subagent_tool/loop_tool.rs)中 `spawnable_roles` 生成的单项、批量角色列表。仅转发工具定义的选角实验看不到主提示词目录。

Check both the prompt catalog and the tool schema. The role selection probe sends only the tool definition with each synthetic task, so the model relies on the role guidance and choices in that schema.

[每次委派](../../src/agents/subagent_spawner/mod.rs)拥有独立执行会话。父会话收到结果或摘要。接通记忆写入后，[委派记录](../../src/a2a/sub_agent.rs)按父代理和父会话记录任务与结果，子会话全文不会通过这条路径复制到父会话。

同步批次到达时限时返回 `batch_partial`，保留已完成项并终止未完成项。后台批次返回 `request_ids`，可用 `wait` 等待首个结果。见[批次测试](../../src/agents/subagent_tool/tests.rs)。

子代理 fork 与 `/btw` 用同一选择器从父会话复制提示词历史。选择器用带 parent 的 Tool 执行键识别内部子调用，在分组与预算计算前排除该调用的请求和结果。父调用及没有执行标记的旧日志仍参与投影。`/btw` 增量补种只保留在本次已完成区间内有会话回合记录或同一调用键请求的 Tool 回复，避免把已复制回合的迟到结果带入下一轮。

Subagent forks and `/btw` select prompt history from the parent session with the same planner. It identifies internal tool executions by their parent-bearing execution keys and excludes their requests and replies before grouping and budgeting. Root calls and legacy records without execution markers still contribute to the projection. An incremental `/btw` seed keeps a tool reply only when the newly settled slice contains a conversation record for its turn or a request for its call key. This keeps late replies from already seeded turns out of later prompts.

- [Fork planner](../../src/agents/subagent_spawner/fork.rs) · [/btw seeding](../../src/gateway/btw/seed/mod.rs)

## 发行验收 / Release verification

[任务矩阵](../../qa/harness/matrix.py)的 [subagent 场景](../../qa/harness/replay_children.py)通过 Desktop IPC 检查一次批量启动两个后台子代理、两次等待及父会话的合并答案。回放还核对 Core 中的子树、父子三个不同的会话 ID、各子会话的请求、工具范围和历史。运行环境见 [Harness 验证指南](../../qa/harness/README.md)。下方 Gateway 脚本单独验证进程生命周期。

使用同一发行构建产出的 Core 和 companion。验收脚本启动隔离的 Gateway，通过真实聊天工具调用、配置 RPC 和树事件订阅检查停用、首次启动、替换、崩溃恢复及进程回收。

Use the Core and companion from the same release build. The smoke test starts an isolated Gateway and checks disable, first launch, replacement, crash recovery, and process reaping through chat tool calls, config RPCs, and tree subscriptions.

```sh
python qa/subagents/provider_lifecycle.py --server <aleph-server> --companion <aleph-subagents-provider>
```

[设计与验收 / Design and acceptance](../superpowers/specs/2026-12-02-subagents-capability-process-isolation-design.md)
