# Core 整库回归治理 / Core library regression closure

2026-12-12 · draft · codex/core-regression-closure · base 6829dccf25e035037de26f348b2ab666d5b565af

## 目标与依据 / Intent and evidence

让开发者能用一条完整的 Core 测试命令发现真实回归。修复生产行为、测试隔离和过期的架构检查。原始分母是 [Browser 验收](../runs/2026-12-12-browser-provider-verification.md) 的 [70 条记录](../runs/2026-12-12-browser-provider-verification/core.json)。上一轮 macOS libtest 共 21,825 项，21,715 通过，70 失败，40 忽略。检出缺少两个编译期嵌入的子模块，数字不能直接当作产品缺陷数量。

Make one full Core library run a reliable regression signal. Repair implementation defects, isolation failures and obsolete architectural checks. The linked macOS run reported 21,715 passes, 70 failures and 40 ignored tests out of 21,825. Both compile-time resource submodules were missing. Establish a new baseline before attributing failures to production code.

在同一旧产物中，精确选取原 70 项得到 9 通过、61 失败。下表每组换新进程和临时 ALEPH_HOME，串行运行两次，结果一致。只统计目标用例。因果判断限于前置用例的影响，修复前再定位到具体状态。

Running the original 70 names together yielded nine passes and 61 failures on that binary. Each row below repeated twice in fresh serial processes with separate temporary ALEPH_HOME directories. Counts exclude the preceding test. Pin the specific state behind each ordering effect before changing code.

| 前置条件 / Preceding test | 目标 / Targets | 无前置时通过 / Passes alone | 有前置时通过 / Passes after |
|---|---|---:|---:|
| restore_capability_preserves_cursor_and_uses_only_the_injected_session | 循环策略 / loop strategy | 1/1 | 0/1 |
| test_handle_call_tool_with_manager_plugin_not_found | 插件搜索目录、命令归属与同意 / plugin paths, ownership and consent | 6/6 | 0/6 |
| policies_spend_arm_fires_from_the_coarse_top_level_name | 浏览器与终端补丁 / browser and terminal patches | 2/2 | 0/2 |

## 方案 / Approaches

**用户选择按实际职责修复。** 生产约束由实际执行方持有，Core 验证授权、协议交接和结果。保留原测试名称和独有行为，跨包共享已有检查，反复失效的 Rust 语法识别优先复用现有测试依赖与仓库扫描工具。需要跨包测试和反例，但可以检测迁移后真正执行的路径。另一可行方案是逐项最小修复，局部调整原扫描器与夹具，改动范围较小，后续重构需要多处同步。

**Selected by the user — follow ownership.** Enforce each invariant where execution occurs. Core verifies authorization, handoff and outcomes. Retain test identities and unique behavior. Share existing checks across packages and reuse test-only Rust syntax tooling for recurring parser failures. This requires cross-package controls and exercises the live path. The alternative was a local fix for every scanner and fixture, with less immediate change and continued duplication across migrations.

用户选择保留原始记录删除的身份绑定要求，并让 CLI 显式选择受支持的本地 IPC。旧的未绑定连接继续拒绝。以下具体实现与验证方式为设计建议。

The user selected bound identity for raw deletion and explicit local IPC in the CLI. Unbound connections remain denied. The detailed choices below are proposed engineering decisions.

## 责任与约束 / Responsibilities and constraints

遵守[路由](../../reference/SUBSYSTEM_ROUTING.md)和[红线](../../reference/REDLINES.md)。Rust Core 持有状态、分区和授权。可组合操作通过现有 Capability 契约，来源持有登记、生命周期和撤销。不能新建平行注册表、在 Harness 添加特定后端、改写外部协议、放松沙箱或在测试中关闭权限。仅在隔离工作树提交，未经确认不合并或推送 main。

Follow the linked routing and redlines. Rust Core owns state, partitioning and authorization. Externally composable operations use existing Capability contracts. Sources retain registration, lifecycle and revocation. Exclude parallel registries, concrete Harness backends, wire changes, weaker containment and test-only authorization bypasses. Commit on isolated branches only. Merging or pushing main requires confirmation.

### 1. 运行环境和隔离 / Environment and isolation

校验 skills 与 plugins 的实际 HEAD、干净状态和提交锁定值。补齐前后分别保留原始结果。强制重新编译嵌入资源的 Core。用相同串行条件比较全量与精确集合，新增失败也纳入治理。对会留下全局状态的测试优先注入局部依赖。确实验证一次性进程状态时，使用有退出码、命中数和超时检查的独立子进程。序列化锁不能复位一次性状态。保留真实用户目录访问保护。用原有临时目录工具隔离测试 HOME，禁止改写用户数据。用就绪或完成信号代替依赖速度的等待。

Check clean submodules at their exact gitlinks, retain the incomplete run and rebuild Core with embedded resources. Compare full and exact suites under matching serial conditions, including newly exposed failures. Prefer scoped dependencies. Tests of process-once state may use child processes with timeout, exit and match-count checks. Locks cannot reset published state. Preserve the home-directory guard and use temporary homes. Replace timing assumptions with observable readiness or completion.

### 2. 浏览器 / Browser

复核 10 项旧目录扫描与 Provider 同名覆盖。逐一保留有效断言，Core 检查真实接线或调用共享守卫，Provider 检查实际的 fetcher、构造点、属性、角色与 JSON 输出。验证错误引擎分派、零构造点和字段省略会失败。截图限额使用局部类型化错误，保留后端失败脱敏和截断。验证表单后置引用失效能否导致部分写入。若可复现，在 Provider 执行任何一次填写前用同一标签页状态预检整批 CDP 引用。保留非引用选择器诊断、旧驱动语义和成功顺序。仅承诺预检时可识别的过期引用零写入，不承诺执行中页面变化可回滚。

Match the ten Core scans to their Provider counterparts. Keep meaningful assertions in Core wiring checks or shared guards. Test the live fetchers, construction sites, attributes, roles and JSON output in the Provider. Reject wrong-engine dispatch, missing construction and omitted fields. Distinguish typed local screenshot limits from redacted and bounded backend errors. Reproduce a stale later field in a batch. If partial writes occur, validate all CDP refs against one tab state in the Provider before writing. Preserve selector errors, legacy driver behavior and valid order. No rollback guarantee for page changes during execution.

### 3. Gateway 与 CLI / Gateway and CLI

- 用共享协议常量解析 RPC 和事件来源，验证运行时注册、角色、调度和审计清单。对未知动态注册保持失败。区分浏览器与对话会话关闭，保留遗漏对话清理的反例。对团队、子代理事件和通道启动，分别验证允许、拒绝、不可见与不存在等价、来源归属以及拒绝后无副作用。无法归属的私有事件应拒绝分发。验证已启用通道的非法策略与禁用通道分别被正确拒绝。
- Resolve protocol constants against real RPC and topic producers. Check registration, role, lane and audit inventories. Unknown dynamic registrations fail. Distinguish browser closure from chat retirement and detect missing retirement. Exercise grants, denials, indistinguishable hidden and missing resources, ownership and absence of side effects for teams, subagent events and channel startup. Fail closed for unscoped private events. Test disabled channels separately from enabled channels with invalid policy.
- skills.status 继续只观察。skills.refresh 保留管理员门槛和显式唤醒能力，按有副作用的现有调度路径处理，保留幂等键。验证同键重放、禁用、权限撤销和状态查询不启动 Provider。不得仅为了满足白名单检查将唤醒标记为纯查询。
- Keep skills.status passive. Preserve admin authorization and explicit wake for skills.refresh. Use the existing mutation dispatch and retain idempotency keys. Verify replay, disabled state, revocation and passive observation without startup.
- CLI 拟增加 `aleph memory delete <id> --desktop-ipc <endpoint>`。显式本机端点与显式 --server 冲突，拒绝含糊目标。没有该参数时保留原目标解析，禁止自动回落到本机或改用更弱身份。复用 AlephClient::connect_local 与现有握手，遵守本地端点和同用户检查，发送稳定的单次操作键。不允许 CLI 直接操作存储。服务器检查活跃身份和记录分区。用临时数据验证成功删除、同键重放、跨分区与缺失同答、未绑定与撤销拒绝、拒绝或发送前失败零写入以及目标不串线。若提交后断连，CLI 以非零退出码报告结果未知，提示在同一实例核对原始记录，禁止自动重发。通过断开回执的测试验证这一边界。已有同键重放由服务端验收，本轮不新增持久化重试队列。不得删除真实数据。
- Proposed CLI syntax is `aleph memory delete <id> --desktop-ipc <endpoint>`. Reject conflicting explicit --server and IPC options. Without the flag preserve existing targeting. Never fall back to a local target or weaker identity. Use AlephClient::connect_local, the existing handshake, endpoint and same-user checks, and a stable key per attempt. Core checks live identity and partition. Test successful deletion and replay, foreign versus missing equivalence, unbound and revoked denial, unchanged data on rejection or pre-send failure and endpoint isolation on disposable records. Drop a post-commit reply and require a nonzero exit with an unknown outcome and guidance to check the record on the same instance. No automatic resend. Test same-key replay at the server without introducing a persistent retry queue. No direct storage access or deletion of real data.

### 4. 其余契约 / Remaining contracts

针对其余失败逐项记录有效契约来源、复现、根因和反例。语音适配器的配置名与真实 Provider 默认值分层验证。MCP 使用真实支持相应能力的传输夹具，覆盖 stdio 不发布登录与远端撤销。对命令审批、Capability 重放和沙箱信任保留拒绝例。Markdown 同时验证嵌套和并列图片。验证文件系统拒绝非法名称时实际测试到路径编码逻辑。修正无运行时的异步夹具。按实际注册逐项核对工具与预算。原 schema 总计 105,341 B，上限 104,185 B。按工具测量并消除冗余，不上调上限、不删功能或权限提示。出现必需的兼容性或预算变更时另行确认。

Record the authoritative contract, reproduction, cause and counterexample for each remaining failure. Separate configured Voice names from backend defaults. Exercise MCP stdio without login and remote capability revocation. Retain negative cases for command consent, Capability replay and sandbox trust. Test nested and adjacent Markdown images, invalid path encoding even on rejecting filesystems, and async fixtures within a runtime. Reconcile actual tool registrations. Measure schema bytes by tool and remove redundancy within the existing 104,185 B ceiling against the observed 105,341 B. Retain capabilities and permission guidance. Escalate any required compatibility or budget change.

## 验收 / Acceptance

1. 校验原 70 名单逐项命中。候选在全资源环境中通过原集合、三组前置对照和整库。对照测试名、忽略原因与实际退出码，零失败、零新增忽略、零覆盖损失。独立复验关键权限与真实 Provider、CLI 入口。Core 串行使用 RUST_MIN_STACK=134217728，运行 cargo test --locked -p alephcore --lib -- --test-threads=1。同时核对默认调度的 CI 路径和栈溢出复现，禁止通过过滤或固定测试顺序掩盖共享状态问题。
   Require each original name to match. Run the 70, three ordering controls and the entire library on complete resources. Compare inventories, ignore reasons and exit codes. Require zero failures, zero new ignores and no coverage loss. Independently recheck authorization and real Provider and CLI paths. Use the serial command and stack above and verify CI scheduling and stack behavior. No filtering or order-dependent workaround.
   本轮对 macOS 全量名单和忽略状态做前后差分。另跑默认并发，按 CI 设置 PROPTEST_CASES=1024。独立复现 32 MiB 的中止点，优先缩小过大的测试 future 并在原条件复验，不能仅调大全局栈。CI 保留 Linux、macOS、Windows 矩阵。长期检查按平台适用性核对原 70 个用例及跨包对应项实际运行且通过，复用既有清单。不会冻结全库所有测试名。未获推送授权，不声称远端 CI 通过。

   Diff the full macOS inventory and ignore status for this change. Also exercise default concurrency with CI's PROPTEST_CASES=1024. Reproduce the 32 MiB abort separately, reduce oversized test futures where indicated and retry under the original conditions. A larger global stack alone is insufficient. Preserve the Linux, macOS and Windows matrix. Reuse the existing inventory to require passing results for applicable original cases and their cross-package equivalents without pinning every library test name in perpetuity. Do not claim hosted CI success without an actual run.

2. 按变更运行 Provider 整库、CLI、共享协议、相关系统与格式检查。对新增守卫用刻意破坏的隔离样本证明可失败。复用 CI，自动检测资源缺失、覆盖缩减和实际回归。跨平台行为按实际运行平台标明，未经验证不得外推。
   Run the affected Provider, CLI, protocol, subsystem and formatting checks. Show guard failures on isolated negative controls. Reuse CI for resource integrity, coverage and behavior. State the actual platforms tested.
3. 在同环境交替测量有变更的代表性扫描或运行路径，保留原始样本、次数、分位数、命中数与构建条件。分列生产、测试、文档净行数。100 倍和减半仅作目标。提交双语验收、逐项映射、独立审查结论，校对 FEATURE_LOCATOR.md 和对应 reference。具体助手函数、样本组织与按职责拆分的提交顺序由实施者决定。
   Alternate matched builds on representative changed scans or runtime paths. Retain raw samples, counts, percentiles, matches and build conditions. Separate production, test and documentation line deltas. Treat 100× and halving as goals. Commit bilingual evidence, per-test mappings, independent review outcomes and updated reference material. Helper APIs, sample layout and commit grouping remain builder decisions.
