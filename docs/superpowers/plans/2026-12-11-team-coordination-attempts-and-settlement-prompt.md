# 下次会话 Prompt / Next-session Prompt

把下面的中文区块粘贴到从 Aleph `main` 启动的新会话。 / Paste the Chinese block into a fresh session started from Aleph `main`.

```text
继续 Aleph 的第三轮团队协作架构工作。请先用你自己的话重述目标和要解决的问题，再用 poteto-mode 的实证原则推进。第二轮产品提交 d63232d75c 已在本地 main。确认它是当前 main 的祖先，记录开工 SHA，在项目 .worktrees/team-coordination-pass3 新建命名分支和隔离 worktree。保留第二轮 worktree 的验收回执。刷新 Graphify，从现有实现而非旧命名出发。

读 docs/superpowers/plans/2026-12-11-team-coordination-attempts-and-settlement.md 和 docs/superpowers/runs/2026-12-11-team-coordination-pass2.md。按计划把以下两个改动分别落地并验证。

1. 持久领取与原子评审。领取时分配持久身份，绑定运行、结算、锁清理和评审。复现同秒同执行者的后继领取，确保旧执行者不能改写后继任务或释放其锁。对 Gateway 和模型工具统一评审事务，将明确的运行 ID、评审判决与任务转换一并提交。覆盖 TTL 解锁、重启、迁移前待审批、取消与批准交错、旧尝试与重跑交错。保留现有权限、入口和事件语义。
2. 按运行读取完整的 Workflow 结算输入。稳定分页运行 ID，对每个运行读取足以判定完整状态并生成摘要的一致快照。覆盖 10,001 步且唯一待执行步骤落在通用列表之外的情形。验证最后一步结算前零通知、结算后一次通知，以及通知失败、回退、重试和重开行为。用实际查询计划和 A/B 结果选择索引。

沿用架构边界。Teams 管协作、成员与权限，协调任务库服务 Teams、Workflow 和会话唤醒，Capability Group 管 Provider 启停组合，Persona 继续走 group_chat.* 和 /groupchat。公开的动态操作走 Capability 契约，存储记录和尝试身份留在 Core。无需改变 Panel、Persona 或 Gateway 协议。

先用两连接确定性复现，再实现并通过类型约束和现有 CI 的回归。第二轮原始 QA 使用 598700fb11 与 d63232d75c，本轮 A/B 使用本次开工的 main 与候选。把三类已修竞态保留为零复现门禁。重新评测每侧样本量、p50、p95、失败次数、查询计划和代码行数，用表格报告 100 倍提速与代码减半目标是否达到。存储、运行时、Gateway 与渠道证据分别标注。上一轮本机原生测试编译触发内存保护，本轮串行构建，记录实际退出结果，必要时转有资源的 CI。

你负责验收与集成。仅在有独立交付物、专家审阅、独立执行环境或能节省上下文时使用 subagent，保持单 worktree 单写者。更新 FEATURE_LOCATOR、相关 Reference 和双语验收报告，附可重放脚本与真实日志。将工作留在隔离分支供审阅。当前授权覆盖隔离实现和验证，涉及合并、推送或不可逆数据操作另行确认。
```

## English handoff / 英文交接

Start from `main` containing `d63232d75c`. Restate the objective, record the starting SHA, create a named worktree under `.worktrees/`, and refresh Graphify. Follow the paired implementation plan in two independently verifiable tracks. First bind durable claims, execution, task settlement, review, and lock cleanup to an exact attempt. Then replace the capped Workflow scan with complete per-run settlement input. Preserve Teams and Provider ownership, Persona compatibility, and the public Capability contracts. Reproduce the races deterministically and make them CI regressions. Compare the starting `main` with the candidate using the same workloads and report measured latency, failures, query plans, and line counts. Keep native and isolated evidence distinct. Update the reference documentation and leave the resulting commits on the isolated branch for review.

[实施计划 / Implementation plan](2026-12-11-team-coordination-attempts-and-settlement.md) · [第二轮验收 / Pass 2 evidence](../runs/2026-12-11-team-coordination-pass2.md)
