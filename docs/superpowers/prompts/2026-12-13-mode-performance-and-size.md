# Aleph 模式系统第二轮 · 首响应与代码精简 / Round 2 · First response and code size

## 新会话启动 / Start a fresh session

在 Aleph 仓库根目录的本地 `main` 会话中发送下面这一行。 / Send this line from a fresh session on local `main`.

```text
/skill:brainstorming 请读取并执行 docs/superpowers/prompts/2026-12-13-mode-performance-and-size.md 的完整任务。以新会话当前本地 main 为起点，在 .worktrees/ 下新建独立分支，先复述目标，再做实测、方案比较和设计确认。批准后完成实现、验证、独立审阅、双语文档及本地提交。
```

## 任务与成功标准 / Assignment and success criteria

你负责 Aleph 模式系统的第二轮性能与复杂度优化。开始操作前，用自己的话重述用户遇到的问题、要改善的结果、必须保留的行为，以及什么证据会推翻你最初的假设。使用 `brainstorming`、`poteto-mode` 和适用的 `principle` 技能，遵循仓库路由、架构红线和当前会话的设计审批流程。先给基于证据的方案，获得设计批准后持续实施至验证、审阅、文档及提交。若未找到有净收益的生产改动，保留有价值的复现、测试和负结果，撤掉自己的无效实验。无需读取旧会话。

Own the second round of mode performance and simplification. Before acting, restate the problem, outcomes, invariants and falsifying evidence. Apply `brainstorming`, `poteto-mode` and relevant `principle` skills. Follow the repository routing, architecture constraints and current design approval process. Present measured options, obtain design approval, then implement, verify, review, document and commit. If experiments fail, remove your unsuccessful production edits and deliver useful reproducible evidence and tests. No prior chat is needed.

1. **首要指标是用户发出 Auto 请求到客户端收到首个有效内容块的中位数和 p95。** 分开测路由、固定模式、全部对话、首轮和后续轮次。改善尾延迟，同时守住分类质量、权限、工具能力和恢复语义。 / Prioritize median and p95 time from an Auto request to the first meaningful content chunk. Separate routing, fixed mode, all turns, first turns and follow-ups. Protect quality, permissions, tools and recovery.
2. **同时降低维护成本。** 检查模式决策、工具呈现、上下文构建、重复转换与历史兼容分支。优先删除有证据可移除的工作和重复代码。保留功能、诊断、边界测试和公开协议。 / Reduce redundant work and duplicated code in decisions, presentation, context construction, conversions and compatibility paths. Retain functionality, diagnostics, boundary tests and public contracts.
3. 保留同路径 **100× 提速** 和 **生产代码减半** 的挑战目标。耗时比用基线 ÷ 候选，规模比用候选 ÷ 基线。分别报告实际值和是否达标。微基准、缩小范围、减少调用、移到其他文件以及关闭功能均不能充当端到端收益。 / Keep the stretch goals of 100× same-path speedup and halving production code. Report baseline/candidate latency and candidate/baseline size separately. Keep microbenchmarks, call elimination and scope changes distinct. Moving code or disabling features earns no credit.

## 已知事实与起点 / Evidence and starting point

首轮合并提交 `7c410ac725`，实现 `880f195464`，历史对照 `ef5a27fed3`。**下一轮基线用启动时本地 `main` 的实际 HEAD**。记录 SHA、工作树状态、与 `origin/main` 的差异。保留本地未推送的提交，禁止重置到远程。所有修改、图谱刷新、构建和实验都在仓库 `.worktrees/` 下新建的工作树完成。先检查分支和目录是否已存在，使用独立基线副本与候选分支，禁止覆盖已有工作树。未经新授权不改动 `main`、合并、推送或删除旧工作树。

Round 1 merged at `7c410ac725`, implementation `880f195464`, historic control `ef5a27fed3`. Pin the actual local `main` HEAD at session start. Record the SHA, status and divergence from `origin/main`. Preserve local commits. Create fresh baseline and candidate worktrees under `.worktrees/` for all edits, graph refreshes, builds and experiments. Check for existing paths and branches. Leave `main`, remotes and prior worktrees untouched unless explicitly authorized.

| 首轮指标 / Round 1 metric | 历史基线 / Before | 历史候选 / After |
|---|---:|---:|
| Auto 首响应中位数 / p95, ms | 190.50 / 286.59 | 192.54 / 302.98 |
| 路由中位数 / p95, ms | 10 / 17 | 9.5 / 12 |
| 全部首响应中位数 / p95, ms | 187.255 / 281.48 | 183.345 / 275.64 |
| 执行提示字节 / Prompt bytes, 40 turns | 431,645 | 426,885 |
| 工具定义字节 / Tool schema bytes, 40 turns | 6,425,425 | 6,425,425 |
| 变更 Rust 生产行 / Changed production lines | 25,202 | 25,556 |
| Core 与协议生产行 / Core and protocol lines | 558,120 | 558,474 |

两版原本都默认 Auto。上轮每版 5 个计时运行、30 个 Auto 和 10 个固定轮次，脚本每组注入一次非法输出。Auto 首响应变慢与路由计时下降同时出现。样本无法证明原因，不能直接相减两个分位数分摊耗时。`jev-latest` 独立分类 32/32，未测部署模型准确率、成本或线上延迟。 / Auto already existed on both sides. Five timed runs per side included 30 Auto and 10 fixed turns with one forced invalid reply per run. Auto first response rose while route timing fell. These samples establish no cause. Never subtract aggregate percentiles to attribute time. The separate `jev-latest` evaluation matched 32/32 labels. Deployed-model quality, cost and latency were unmeasured.

## 必读材料 / Required references

- [仓库指令 / Repository instructions](../../../AGENTS.md) · [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 §5.16 / Feature locator](../../reference/FEATURE_LOCATOR.md#516-会话模式--session-modes) · [模式系统 / Mode system](../../reference/MODE_SYSTEM.md) · [工作流 / Workflows](../../reference/WORKFLOW_TEMPLATES.md)
- [模块化研究 / Modularization](../../research/aleph_modularization_plan.md) · [外部组合能力 / Capabilities](../../research/Everything-externally-composable-is-a-Capability.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md)
- [上轮设计与参考项目映射 / Design and mapping](../specs/2026-12-12-mode-profiles-design.md) · [实施计划 / Plan](../plans/2026-12-12-mode-profiles.md) · [按轮路由报告 / Routing](../runs/2026-12-12-auto-mode-routing.md) · [上轮验收、命令、哈希与限制 / Verification](../runs/2026-12-12-mode-profiles.md) · [80 轮数据 / CSV](../runs/2026-12-12-mode-profiles.csv)
- [Zahir 争用测量与负结果 / Zahir contention and rejected changes](../runs/2026-12-12-zahir-discovery-lock-contention.md) · [另行规划的写锁调查 / Separate write-lock study](2026-12-12-zahir-replacement-write-lock.md)。只有测量证明相关时才进入该路径。 / Investigate that path only if it appears on the measured critical path.

参考仓库根路径按系统选择 Windows `T:\Github\`，macOS `/Volumes/TBU4/Github/`，Linux `/home/zou/mnt/macmini/TBU4/`。先核对当前版本并用 `graphify` 刷新 Aleph 和参考项目的相关语义图谱，优先在隔离快照生成，避免改动外部源码。记录覆盖范围、失败原因和回退检索。全仓刷新受内存限制时先完成相关目录的定向图谱，结合 `rg` 和源码核实。 / Use the platform-specific roots above. Record revisions and refresh relevant `graphify` graphs on isolated snapshots. Document coverage and failures. If a full graph exceeds memory, use focused graphs and verify with source searches.

| 项目 / Project | 首轮参考锚点 / Prior anchors | 对比重点 / Compare |
|---|---|---|
| `cordis` `62a4329` | `packages/core/tests/service-dispose.spec.ts` | 作用域、替换与在用租约 / scopes, replacement, active leases |
| `pi` `8d91521bf` | `packages/durable/src/harness/generation.ts`, `packages/coding-agent/test/suite/virtual-models.test.ts` | 选择、实际执行、恢复记录 / choice, execution, recovery |
| `deepseek-harness` `da0d984253` | `packages/core/tools/src/index.ts`, `packages/plan/plan-mode/tests/integration.spec.ts` | 工具投影、能力组合与权限 / tool projection, composition and authorization |

输出差距表，逐项列出参考实现、Aleph 现状、可复用入口、实测差距、取舍和验证方法。使用当前代码约定，在最终回复列出文档不一致处并同步纠正。选择 DeepSeek 时只用 Flash 系列。 / Provide a gap table covering references, current code, reuse points, observed gaps, trade-offs and validation. Follow checked-out code, correct documentation drift and report discrepancies. Use only Flash variants when choosing DeepSeek.

## 必须保持的契约 / Invariants

- Rust Core 是状态和授权的唯一权威。Zahir 管作用域与租约，薄 Harness 共用执行流程。动态发现、调用、替换、订阅或管理的外部能力走 Capability。优先连线现有机制。 / Rust Core owns state and authorization. Reuse Zahir scopes and leases and the shared thin Harness. Route dynamically composable operations through Capability contracts.
- `ModeChoice::Auto` 是默认策略。仅合格的新用户轮次最多一次模型路由。保持上下文边界、附件、记忆开关、超时、取消、无效输出回退和可见错误。不得用关键词、跨用户缓存或省掉模型调用换取分数。Chat 是基础对话，Work 只负责办公，Code 负责软件，Design 负责设计。已有固定选择继续生效。 / Auto remains the default policy with at most one model decision per eligible new user turn. Protect context, attachments, memory settings, timeout, cancellation, invalid-output fallback and visible errors. Preserve saved choices and the four distinct purposes. Avoid keyword substitution, cross-user reuse and skipped routing.
- 新任务按具体声明、显式委派父轮、Chat 的顺序选取，不读取个人偏好，不调用 Auto。新运行读取新声明，重试、同轮恢复和迟到补充输入沿用已解析模式及来源。保持定时任务、团队队列与锁定、工作流 Agent 步骤、循环批次、子代理、ACP 拒绝和旧记录兼容。 / New tasks use declaration, explicit delegation or Chat, with zero personal preference reads or classifications. New runs see edits. Retries, recovery and late steering keep the resolved mode and provenance. Preserve cron, team locks and queues, agent steps, loops, subagents, ACP rejection and legacy records.
- 模式不能授予权限。任务保留配置工具面，交互式 Code 专属工具必须具备可执行上下文。保护 `tool_search`、延迟披露、MCP、审批、沙箱、插件热替换、同代指令、历史回读与多客户端隔离。 / Modes confer no authority. Preserve task tools and interactive Code admission, tool discovery, deferred exposure, MCP, approvals, sandboxing, plugin replacement, same-generation instructions, history and client isolation.

## 实验与实施 / Experiments and implementation

1. 从 [配置声明](../../../src/config/types/policies/session_mode.rs)、[ModeHost](../../../src/capability/mode.rs)、[按轮决策](../../../src/gateway/execution_engine/turn_mode.rs)、[执行循环](../../../src/gateway/execution_engine/run_loop/inner.rs)、[作用域工具](../../../src/tools/scoped/)、[提示装配](../../../src/thinker/) 追到模型请求与客户端首块。画出关键调用顺序。先复跑原始基准，再按 `run_id` 对齐单调时钟下各进程内部的耗时，区分请求排队、上下文读取、路由模型、租约复验、工具准备、提示与 Schema 序列化、执行模型等待、事件传输和客户端开销。区分重叠区间，校准插桩成本，禁止记录隐私内容。 / Trace admission to first chunk through the linked code. Replay first. Correlate per-process monotonic durations by run ID. Separate queues, context, model waits, lease checks, tool preparation, serialization, delivery and client work. Account for overlap and instrumentation cost. Keep private content out of logs.
2. 先检查夹具延迟、轮询、启动开销及计时边界。固定脚本模型测 Core，另列获授权的真实模型实测。检查完整 Schema 字节是否真的影响关键路径。对至少两个可证伪方案与保持现状进行同口径比较，逐项消融，给出反例和放弃条件。若探索共享、缓存、提前计算或并发，先证明热点，再验证权限变化、替换、卸载、取消、失败和跨会话失效。 / Inspect fixture delays, polling, startup and timing boundaries. Separate scripted and authorized live-model data. Check whether schema bytes affect the critical path. Compare at least two falsifiable options against the unchanged baseline with controlled ablations. Prove a hotspot before introducing reuse or concurrency and test invalidation and isolation.
3. 复用 [benchmark](../../../qa/mode_profiles_bench.py)、[单会话与中断](../../../qa/auto_mode_gateway.py)、[并发回放](../../../qa/auto_mode_dual.py)、[定时任务](../../../qa/mode_profiles_cron.py)、[分类样本](../../../qa/auto_mode_cases.jsonl) 和 [规模统计](../../../qa/mode_profiles_size.py)。保留上轮可比组，每版预热一次，五组正式计时，另做交替顺序配对复测，样本不足时扩样并报告波动。两侧同一夹具版本、机器、编译参数和新会话目录。保留失败和慢样本，强制超时另计。新旧两版都用正常 Auto 和当前 cron 契约，不传旧版 `--baseline` 或 `--legacy`。Windows 使用 `--web`，cron 脚本自行走 Web。在支持的平台补 Desktop IPC。 / Use the linked fixtures and original warmup plus five measured runs per side. Add alternating paired runs, increase samples when needed, report variation and retain failures and slow cases. Isolate forced timeouts. Use identical fixtures, hardware, flags and fresh homes. Both sides already implement Auto and the new cron contract. Omit the historical compatibility flags. Use Web on Windows and exercise Desktop IPC where supported.
4. 代码规模同时报告本轮修改文件并集、固定的首轮文件范围和整个 Core 加共享协议。用同一解析器与排除规则。记录新增、移除、迁移和测试代码，给出清理位置。对准确率、回退率、路由次数、工具清单及实际调用、提示与 Schema 字节、延迟、资源和规模列前后表。未知项明确标为未测。 / Compare the current changed-file union, a fixed Round 1 scope and all Core plus protocol using identical parser rules. Account for additions, deletions, moves and tests. Tabulate quality, fallback, calls, tool visibility and execution, prompt and schema bytes, latency, resources and code size. Mark missing data as unmeasured.
5. 先建立失败用例，再做最小修改和回归。优先用类型、重构、Lint、测试或 CI 自动拦截复发。只在真并行、专项环境、上下文隔离或独立审阅有收益时使用子代理。拆分独立任务，限制并行度，每个写入者独占工作树。主 Agent 负责契约、支持、集成、复测、处理审阅发现和最终验收。 / Establish failing cases, make focused changes and automate prevention through types, design, lint, tests or CI. Use subagents for beneficial independent work, specialist environments, context isolation or review. Limit concurrency and isolate writers. The lead owns contracts, integration, verification and findings.
6. 按上轮验收报告复跑适用的 Rust、TUI、Panel、Python、能力连线审计和 `git diff --check`。Windows 大型编译前检查物理内存和提交余量，一个重构建进程，`CARGO_BUILD_JOBS=1`，不同版本使用独立 `CARGO_TARGET_DIR`，记录二进制 SHA-256。上轮聚焦测试用 `RUST_MIN_STACK=134217728`。资源不足时如实区分编译检查、聚焦回归和全量测试。 / Repeat relevant checks from the prior report. Check Windows physical and commit headroom before builds. Serialize heavy compilation, isolate target directories and record hashes. Distinguish compile checks, focused tests and full-suite execution.
7. 独立审阅完整差异，补回归并复测。提交可复现脚本、脱敏逐轮数据、双语报告、更新后的 §5.16 与相关 reference 文档，代码注释用英文。最终用简体中文给出提交、分支、工作树、实测前后表、未达目标、失败实验、未验证项和复现命令。 / Review the complete diff independently and retest fixes. Commit reproducible scripts, sanitized samples, bilingual findings and refreshed references including §5.16. Use English code comments. Report in Simplified Chinese with commit, branch, worktree, before/after measurements, unmet goals, rejected experiments, limits and commands.
