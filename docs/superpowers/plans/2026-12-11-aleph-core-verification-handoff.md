# 新会话 Prompt：Aleph Core 验证收尾 / New-session prompt: Aleph Core verification closure

复制下面中文块到新会话。 / Copy the Chinese block into a fresh session.

```text
我已将 Aleph 的第二轮 Harness、Zahir、Capability、Plugin 架构梳理合入本地 main。请从当前 main 继续，目标是关闭这轮验收留下的九项既有 Core 测试失败，把实际发现的问题固化为长期回归门禁。

开始前先用你自己的话重述我的目标。阅读 AGENTS.md、子系统路由和这些文件，再使用现有 superpowers 执行工作流与 poteto-mode 的实证原则：
- docs/superpowers/plans/2026-12-11-aleph-core-verification-closure.md
- docs/superpowers/runs/2026-12-11-aleph-composition-architecture-pass-2.md
- docs/superpowers/runs/2026-12-11-aleph-composition-architecture-pass-2/core-baseline-failures.csv
- docs/reference/ARCHITECTURE.md

本轮从包含 d4c4081d3fd5d905ebb3c524af37058b49dc4b95 的当前 main 创建新分支和 .worktrees/ 下的独立工作树。所有实现都在新工作树中进行，保留现有工作树和历史证据。先按 CSV 的完整测试名逐项复现，记录当前 HEAD、工具链、产物哈希和日志，再执行计划。上一轮曾在未修改的基线和最终候选上逐项复现这九项失败。请独立确认当前状态，每条按生产缺陷、夹具问题、断言漂移或契约变更归因。

Everything externally composable is a Capability。沿现有来源权威修复。保留 Core 授权、typed 生命周期、租约撤销、session wire、审批日志和默认 MCP 暴露的既有契约。修复顺序按证据和风险安排，优先使用类型、已有结构或能捕获退化的测试门禁。若要有意改变对外 API、默认可见性、会话或授权语义，先给出源码及运行证据，再确认设计。子代理可用于有独立交付物且不与主线程争用写入的工作，或独立审阅。由主代理验收和整合，模型使用 magpie/remote-magpie/codex/gpt-6.2-sol。

交付要求：九项逐项通过，复跑相关 Core 筛选、Harness 与 wiring 门禁、现有 probe 与运行时测试，按受影响范围跑真实 Gateway 或 MCP 夹具。报告实测表，区分失败、忽略与跳过，附命令和日志。若触及热路径，用同机交替 benchmark 校验输出等价和延迟；若复现 LAN 异常，先判定发生在可达性、鉴权还是调用。确认行为或入口改变后同步 FEATURE_LOCATOR.md 和对应 reference，写中英双语验收回执，提交隔离分支并交付审阅。
```

## 接续范围 / Scope of continuation

这一轮先关闭已复现的验证缺口。第二轮的 Zahir 投影加速和 MCP Cold WASM 探针已有数据。后续性能与复杂度工作以真实生产入口的剖析和配对数据选题。 / Close the reproduced verification gaps first. Pass two already collected data for Zahir projection and the MCP Cold WASM probe. Select subsequent performance and complexity work from profiling production entry points and paired measurements.

[执行计划 / Implementation plan](2026-12-11-aleph-core-verification-closure.md) · [架构验收回执 / Architecture acceptance receipt](../runs/2026-12-11-aleph-composition-architecture-pass-2.md)
