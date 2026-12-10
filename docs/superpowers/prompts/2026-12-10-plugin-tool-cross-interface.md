# 重启提示词 / Restart prompt

## 可直接粘贴 / Ready to paste

```text
当前工作区是 D:/Workspace/Aleph。从本地 main 开始。先检查 Git 工作树、HEAD 和前两轮提交是否已纳入 main，再用你自己的话复述目标。使用 poteto-mode、本仓库 AGENTS.md 与 Graphify。先读实施计划、架构约束和实测记录，用源码确认生产链路。在 main 跑完原版基线后建立实现分支。

实施计划：docs/superpowers/plans/2026-12-10-plugin-tool-cross-interface.md
架构入口：docs/reference/ARCHITECTURE.md、docs/reference/SUBSYSTEM_ROUTING.md、docs/reference/REDLINES.md
上两轮记录：docs/superpowers/plans/2026-12-10-zahir-interface-narrowing.md、docs/superpowers/plans/2026-12-10-static-plugin-mcp-list-changed.md

目标是验证同一个插件拥有的 Tool，在同一次真实 Gateway 生命周期里，怎样从插件实例和生产来源发布，经过受作用域约束的目录，抵达 Agent Harness 和授权的 MCP 客户端，最后被撤回或恢复。Capability 是生产来源持有的契约，Zahir 提供作用域描述和租约，Plugins 声明并装配贡献，Harness 驱动模型与执行。两端沿各自现有的准入规则消费同一个 Tool，调用继续走当前 scoped dispatch。

先跑 main 上原版生产夹具。复用 qa/mcp_provider/drive.py 的 run_plugin、run_feature、模型请求记录与 stdio trace，并对照 qa/plugins/drive_scope.py。选择实际发布、对 Agent 可见且明确被 MCP allowlist 暴露的全局插件 Tool。记录冷态、显式发现、停用、重新启用与恢复。用同一个授权 SSE 会话验证每次可见变化只有一条通知并重新 tools/list。记录模型首份 Tool 列表，复用 mock_anthropic 的 tool spec 驱动真实 Harness Act。Harness 与 MCP 的成功调用使用各自的 marker，每个恰好一次派发。用独立 marker 验证撤回后拒绝且零派发、恢复后重新派发一次。将旧目录名、已捕获租约和已派发调用的证据分开。已有断言足够就直接复用。

增强夹具先对 main 再对候选运行。若 main 已满足验收矩阵，交付实际缺失的回归证据即可。若有失败，从来源、作用域、通知或派发中定位首个错误，再在该层做最小永久修复。维持 Core 来源权威、冷启动、可见性、会话权限、取消和执行凭据。保留复跑命令、原始日志与前后数据，区分真实 Linux 生产链路、Windows 兼容夹具、实际运行的 Rust 测试与类型检查。Windows Core 单测编译崩溃时记录完整命令和退出码。完成时更新受影响的 reference 和图谱，报告验证、剩余问题和提交 ID。
```

## English equivalent

```text
Start on local main in D:/Workspace/Aleph. Check the working tree, HEAD, and inclusion of the two previous implementation commits. Restate the goal in your own words. Apply poteto-mode and the repository AGENTS.md. Use Graphify and current source to confirm the production path. Read the plan, architecture constraints, and run records. Create the implementation branch after running the original baseline on main.

Plan: docs/superpowers/plans/2026-12-10-plugin-tool-cross-interface.md
Architecture: docs/reference/ARCHITECTURE.md, docs/reference/SUBSYSTEM_ROUTING.md, docs/reference/REDLINES.md
Previous records: docs/superpowers/plans/2026-12-10-zahir-interface-narrowing.md and docs/superpowers/plans/2026-12-10-static-plugin-mcp-list-changed.md

Prove how one plugin-owned Tool moves through publication, scoped discovery, withdrawal, and restoration for the Agent Harness and an authorized MCP client within one real Gateway lifecycle. Capability is the source-owned contract. Zahir provides scoped descriptions and leases. Plugins declare and assemble contributions. The Harness drives model and execution steps. Both interfaces keep their current admission rules and scoped dispatch.

Run the original fixtures on main first. Reuse run_plugin, run_feature, the model request recorder, and the stdio trace from qa/mcp_provider/drive.py. Compare against qa/plugins/drive_scope.py. Choose a published global plugin Tool visible to Agent and explicitly allowed for MCP. Record the cold state, explicit discovery, disablement, re-enable, and restoration. Keep one authorized SSE session, check one notice per visible change, and re-list. Capture the first model Tool catalog and reuse the Anthropic fixture's tool spec to drive real Harness Act. Use distinct markers to show one dispatch each for Harness and MCP. Use separate markers to prove zero dispatches on rejection after withdrawal and one fresh dispatch after restoration. Track evidence for an old catalog name, a captured lease, and an already dispatched request separately. Reuse existing assertions where they cover the matrix.

Run the enhanced fixture on main and on the candidate. If main already satisfies the matrix, deliver the missing regression evidence. For a failure, find the first incorrect source, scope, notification, or dispatch state and make the smallest permanent repair there. Preserve source authority, cold activation, visibility, session admission, cancellation, and execution evidence. Retain repro commands, original logs, and before/after data. Report Linux production coverage, Windows-compatible fixtures, executed Rust tests, and type checking separately. Record the exact command and exit codes if the Windows Core unit-test compiler crash reproduces. Update affected references and the graph, and report results, remaining issues, and the commit ID.
```

[计划与两轮成果 / Plan and previous results](../plans/2026-12-10-plugin-tool-cross-interface.md)
