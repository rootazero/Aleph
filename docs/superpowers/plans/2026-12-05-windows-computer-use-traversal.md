# Windows Computer Use 遍历实施计划 / Windows Computer Use Traversal Implementation Plan

> **给实施代理 / For agentic workers:** 使用 `superpowers:executing-plans` 或 `superpowers:subagent-driven-development` 逐项实施。 / Use `superpowers:executing-plans` or `superpowers:subagent-driven-development` to implement task by task.

**目标 / Goal** — 修复 Windows UIA 截断和匹配证据，减少冗余调用并验证生产入口。 / Fix Windows UIA truncation and selection evidence, remove redundant work, and verify the production path.

**架构 / Architecture** — 复用 `AccessibilityCapability`、Computer Use companion 和工作线程。Windows 统一遍历子节点与预算准入，各调用保留原有的作用域和投影。 / Reuse the capability, companion and worker. Share child iteration and admission on Windows while retaining each caller’s scope and projection.

**技术栈 / Tech stack** — Rust, Windows UIA, `windows` 0.62, Win32, Tokio, existing Core and provider tests.

**设计 / Spec** — [已批准的设计 / Approved design](../specs/2026-12-04-windows-computer-use-traversal-design.md).

## 约束 / Global constraints

- 工作树 `D:/Workspace/Aleph-windows-computer-use`，分支 `refactor/windows-computer-use`，对照源码 `d1db4300b75665466b4bcce40904b289d3f8c58e`。 / Use the dedicated worktree, branch and comparison revision above.
- Core 负责授权、会话引用与动作结算。原生 UIA 操作及引用由现有 MTA 持有。实时密码检查及动作前校验保留。 / Core owns authorization, session references and settlement. Native UIA operations and references stay on their current MTA. Keep live password and pre-action checks.
- `max_nodes` 默认 `1500`，上限 `10000`。保留行发布上限、引用寿命和文档顺序。 / Keep the `1500` default and `10000` ceiling, row publication limit, reference lifetime and document order.
- 中英文档、英文代码注释。在相同输入与配置下报告真实样本。 / Bilingual documentation, English code comments and observed results from matched inputs and builds.

## 文件分工 / File map

- `desktop/windows/src/ax.rs`：UIA 遍历预算、读取证据及角色投影。 / Traversal admission, UIA read evidence and role projection.
- `desktop/windows/tests/uia_live.rs`：自有 Win32 夹具、真实 COM 边界和性能采样。 / Owned Win32 fixtures, native boundaries and timing samples.
- `shared/protocol/src/desktop_bridge/methods/ax.rs`：在完成语义确定后更新结果字段说明。 / Update field documentation after pinning completion semantics.
- `docs/reference/{FEATURE_LOCATOR,WINDOWS_RUNTIME,DESKTOP_BRIDGE}.md` 和 `docs/superpowers/runs/2026-12-05-windows-computer-use-traversal-verification.md`：入口、约束和实测。 / Shipping entry points, constraints and measured results.

## 审查重点 / Review focus

| 输入 / Input | 验收 / Expected behavior |
| --- | --- |
| 预算为一 / One-node budget | 精确 HWND 返回根、`node_count == 1` 和 `truncated`。 / Exact HWND yields the root, one charged node and truncation. |
| 达到深度限制的宽层或叶子 / Wide level or leaf at the depth bound | 有子节点时标记截断，只探测一次。无子节点时观测可完整。 / A child marks truncation after one probe. A leaf can be complete. |
| COM 空返回与失败 / Null result versus COM failure | 空返回结束枚举，失败使精确验证返回 `unknown`。 / Null ends enumeration. Failure yields unknown exact verification. |
| 匹配字段失败、真实空名称 / Selector read failure or genuine empty name | 前者使精确证据不完整，后者仍是有效读数。 / Failure makes exact evidence incomplete. A genuine empty name remains valid. |
| 同进程兄弟 HWND、关闭后重建及行上限 / Sibling HWND, recreation and row limit | 原生引用继续由窗口及租约约束，树截断标记与行截断标记独立。 / References remain scoped and leased, and tree and row truncation remain independent. |

### Task 1: 建立同夹具基线 / Capture a matched fixture baseline

- [x] 核对 `ComputerUsePlatform`、`ProviderOperation::QueryWindow` 与 `WindowsPlatform::ax`。Core 基线命令在 `src/browser/error.rs` 的测试穷举匹配处遇到 `E0004`，错误已记录。 / Verified the wiring. The Core baseline command hit `E0004` in the exhaustive test match in `src/browser/error.rs`, and the error was recorded.
- [x] 扩展自有 Win32 夹具，让窄窗口与宽窗口可独立创建。增加 `uia_window_observation_keeps_last_budgeted_node` 并以 `assert_eq!(tree.node_count, 1)`、`assert!(tree.element.is_some())` 和 `assert!(tree.truncated)` 锁定缺陷。现有实现应计数为一、根为空。 / Extend the owned fixture for narrow and wide windows. The new test must expose the missing root on the baseline.
- [x] 增加 `uia_window_observation_depth_cutoff`，在计时区外证明宽窗口存在可见子节点，计时循环验证 `max_depth: 0` 时只有根、`node_count == 1` 且截断。预热后逐次记录原生调用时长。保存基线 Release 输出和释放前的双窗口引用流程样本。 / Add and run the depth-cutoff fixture. Validate topology outside the timed loop and compare the same native calls after one warmup. Preserve baseline Release output and the existing two-window reference timings.

### Task 2: 统一遍历并处理缺失证据 / Share the walk and surface missing evidence

- [x] 在 `desktop/windows/src/ax.rs` 将 `Budget::spend(&self) -> bool` 换为 `Budget::admit(&self) -> bool`。判断是否允许访问后扣一次，成功准入的节点能生成输出。子节点导航共用 `walk_children`，正常空 COM 返回结束枚举，失败由调用方处理。处理判定深度截断时只读取第一个子节点。 / Admit before processing and charge once. Share child navigation, distinguish normal end from failure and do one child probe for truncation at a depth boundary.
- [x] 让精确窗口节点与焦点投影同时传递角色和名称读取证据。`Cached*` 失败后尝试 `Current*`，成功的空名称保留为有效证据。树上证据丢失设置 `truncated`，焦点上证据丢失设置 `focus_known = false`。 / Carry selector read evidence with exact-window node and focus projections. Try the live getter after a cache error. Propagate unresolved evidence through the existing flags.
- [x] 加入针对空子树、COM 失败和名称元数据缺失的确定性断言，检查截断和焦点未知的路径。真实夹具还须覆盖同进程不同 HWND 或错误 PID、行截断独立于树截断。 / Add deterministic assertions for leaf, COM error and missing metadata. Cover wrong PID or sibling HWND and independent truncation flags in the owned fixture.
- [x] 移除 `collect_role` 的递归子树克隆。按 `query_tree` 同一访问顺序和角色映射生成子节点为空的匹配结果。相同输入校验角色行、顺序和计数。 / Remove `collect_role`’s recursive subtree clone. Match `query_tree` traversal order, role mapping and counts, with childless role results.
- [x] 运行 `cargo test --locked -p aleph-desktop-windows --lib --test uia_live`，再使用 Release 显式运行自有窗口用例。Windows crate、Core desktop 回归和相关 provider 测试通过后提交实现。 / Run the suite, then explicitly run the owned-window tests in Release. Commit the implementation after Windows, Core desktop and relevant provider checks pass.

### Task 3: 验证生产路径和更新参考 / Verify shipping path and references

- [x] 用独立配置启动实际 Windows Gateway 与校验通过的 companion。由已配对入口对自有窗口执行精确读取。核对返回 HWND、目标控件和结构化结果，结束后确认回收。 / Start the real Gateway and verified companion with private configuration. Use the paired exact-window read on an owned fixture and check HWND, controls, structured output and retirement.
- [x] 用任务 1 的 Release 命令和同一台机器复测。记录样本数、中位数、范围、结果等价性、边界行为差异以及生产代码行数。需要用独立配对数据支持任何额外缓存优化。 / Repeat the matched measurement on the same host. Report sample counts, median, range, parity, boundary differences and source size. Require separate matched evidence for any further cache optimization.
- [x] 校对三个参考文档和协议字段说明，记录原生与 Gateway 两类证据。运行 `git diff --check`、定向格式检查和回归，提交验证结果。 / Update the three references and protocol documentation. Record native and Gateway evidence. Run whitespace, targeted formatting and regression checks, then commit the verification results.
