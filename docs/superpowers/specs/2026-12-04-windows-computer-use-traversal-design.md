# Windows Computer Use 遍历收敛 / Windows Computer Use traversal design

## 目标 / Goal

修复 Windows UI Automation（UIA）在节点预算、深度边界和精确窗口读失败时产生的不完整证据，减少可消除的 COM 往返与树复制。保留后台语义操作、精确 HWND、引用生命周期、动作结算和批处理回执。先验证现有入口，再修复可复现的接线缺口。基线为 `d1db4300b75665466b4bcce40904b289d3f8c58e`。

Correct incomplete evidence at UIA node and depth limits and on exact-window read failures. Remove redundant COM calls and tree copies. Preserve semantic background actions, exact HWND targeting, reference lifetime, action settlement and batch receipts. Verify the existing entry points first and fix any reproducible wiring gap found there. The baseline is `d1db4300b75665466b4bcce40904b289d3f8c58e`.

## 方案 / Approaches

| 方案 / Option | 取舍 / Trade-off |
| --- | --- |
| 收敛现有遍历（已选） / Consolidate existing traversal (selected) | 将节点准入、深度判断和子节点游标跑在已有 MTA 上。以真实 UIA 数据决定额外的缓存优化。 / Put node admission, depth checks and child iteration on the existing MTA. Use native results to decide whether further caching is warranted. |
| 同时加入逐层缓存 / Add level caching in the same pass | 可能减少跨进程调用。宽层会先于本地预算取回，同一改动还需验证慢提供器及降级路径。 / May reduce cross-process calls. A wide level can be fetched ahead of the local budget, and slow-provider compatibility and fallback require separate coverage. |

六个参考项目给出了不同层的做法。Cua 的 Windows 代码直接记录了整子树缓存卡在提供器上的案例。Agent Desktop、Orca、Claude Quickstarts、LCU 与 Open Codex Computer Use 的预检、后台操作、动作后观测或结算模式已有 Aleph 对应路径。

The six references cover different layers. Cua’s Windows source documents provider stalls during subtree caching. Aleph already has counterparts for the relevant preflight, background action, post-action observation or settlement patterns from Agent Desktop, Orca, Claude Quickstarts, LCU and Open Codex Computer Use.

| 参考 / Reference | 可复用思路 / Transferable pattern |
| --- | --- |
| agent-desktop | 批处理先验证，逐项区分已执行和跳过。 / Preflight batches and distinguish executed from skipped steps. [Source](https://github.com/vercel-labs/agent-desktop/blob/e3d65c25fd9a5271b6cbc0c98b7761a4815377c0/src/batch/execution.rs#L83) |
| Cua | 逐层读取限制慢提供器影响范围，也要控制宽层取回。 / Read by level to contain a slow provider, while accounting for wide levels. [Source](https://github.com/trycua/cua/blob/c919f5f4a20274e55e6d0b8762d371dee80c198e/libs/cua-driver/rust/crates/platform-windows/src/uia/mod.rs#L745) |
| Orca | macOS 区分后台语义操作与前台输入。 / Separate background semantic actions from foreground input on macOS. [Guide](https://github.com/stablyai/orca/blob/31eff247fa0717f8f86cafa87a225897c509b366/skill-guides/orca-computer-use.md#L111) |
| Claude Quickstarts | 输入后重新观测效果。 / Observe the effect after text input. [Source](https://github.com/anthropics/claude-quickstarts/blob/4a4224bdf0e9cfb3332167b69c90457403813625/computer-use-demo/computer_use_demo/tools/computer.py#L151) |
| LCU | 停止派发和结算已发出的动作分别处理。 / Separate dispatch cancellation from settlement of in-flight actions. [Plan](https://github.com/amontlabs/lcu/blob/e48a9ddef54a808e25244d24ebe5e0de24a7b312/docs/COMPUTER-USE-INTEGRATION-PLAN.md#L29) |
| Open Codex Computer Use | 动作后刷新窗口状态，批处理失败即停止。 / Refresh window state after a write and stop a batch at failure. [Source](https://github.com/iFurySt/open-codex-computer-use/blob/a1eeda993d3b8fcf28ef1b7f56e6cc0363ce94b8/apps/OpenComputerUseWindows/main.go#L1344) |

## 设计 / Design

1. 在 `desktop` 的 `verify_state`、`gui_locate` 和 AX 入口核对共享调用链。Gateway `ComputerUsePlatform` 经 `ProviderOperation` 调用 `DesktopPlatform`，Windows 由 `WindowsAccessibility` 和其 MTA 执行。Core 继续管理审批、会话引用及动作结算。发现可复现的接线缺口时，在原 Capability 内修复并测试。 / Verify the `verify_state`, `gui_locate` and AX entry points. Gateway `ComputerUsePlatform` calls `DesktopPlatform` through `ProviderOperation`. Windows dispatches through `WindowsAccessibility` on its MTA. Core continues to own approval, session references and action settlement. Repair any reproducible wiring gap within the existing capability and test it there.
2. 在 Windows UIA 遍历中统一节点准入和子节点推进。根深度为零。每个尝试访问的节点计一次预算，最后一个许可节点仍可输出。耗尽节点或时间预算时保守标记截断。需要判断深度截断时，只探测第一个子节点。精确窗口观测区分明确的空子树与枚举失败。作用域无法确认、子树不完整，或某个控件的名称或类型无法从缓存及实时接口读出时，沿现有截断通道使验证返回 `unknown`。成功读出的空名称仍是有效结果。缺少用于匹配的焦点属性时保留未知焦点，值断言继续由 Core 通过现有 `safe_value` 判断。HWND 或根身份无法确认仍走现有 `window_scope_unsupported`。 / Share node admission and child iteration among Windows UIA walks. The root is at depth zero. Count each attempted visit once and allow the final admitted node to contribute to output. Report budget exhaustion conservatively. When a depth cutoff needs completeness evidence, probe only the first child. In exact-window observations, distinguish an empty child list from a failed enumeration. Unverifiable membership, incomplete traversal and a selector field that cannot be read from the cache or live provider flow through the existing truncation contract so verification returns `unknown`. A successfully read empty name remains valid. Missing selector metadata for focus leaves focus unknown. Core keeps evaluating value evidence through `safe_value`. Unverifiable HWND or root identity still returns `window_scope_unsupported`.
3. 复用遍历时保留各入口的投影与作用域。引用快照分别报告 `tree_truncated` 和行上限的 `truncated`，保留行号、顺序、统计及租约校验。进程树和角色查询保持同一文档顺序、角色映射和节点计数。角色结果直接生成匹配行，或消费已有树节点以移除对子树的递归克隆，以对照结果决定实现。定位动作保留当前排序和选择证据。 / Preserve each entry point’s projection and scope when sharing traversal. Keep reference snapshots’ `tree_truncated` distinct from the row-limit `truncated`, preserving row IDs, ordering, counts and lease checks. Process trees and role queries share document order, role mapping and node counts. Remove recursive subtree clones from role output by emitting matches during the walk or consuming owned tree nodes, guided by parity checks. Keep locator ranking and selection evidence.
4. 保留现有元素级标量缓存。额外缓存只考虑能单独验证的非敏感属性，要求保持输出、超时和实时校验语义，并有可重复的实测收益。引用读取时继续实时检查密码性，引用动作继续检查作用域和当前可用动作。 / Retain the existing element-level scalar cache. Additional caching is limited to independently testable non-sensitive properties with equivalent outputs, timeout and live validation semantics, and a repeatable measured gain. Keep live password checks on reference reads and live scope and affordance checks on reference actions.

第一轮的行为改动是修正预算边界、明确观测是否完整，并移除有证据的冗余工作。Windows 通过原生 Capability 交付，现有 NSH Panel 消费同一契约。 / This pass corrects traversal boundaries and observation completeness and removes demonstrated redundant work. Windows ships through the native capability and the existing NSH Panel consumes the same contract.

## 验收 / Acceptance

- 使用可控 Win32 窗口和真实 COM 验证 `max_nodes=1`、深度零下的宽树、无子节点及作用域不符。通过原生适配器的确定性测试覆盖枚举或匹配属性读取失败，验证失败证据与成功返回空值的区别。回归覆盖第二窗口定位、后台动作、中文写入回读和关闭或重建后的旧引用。Core 现有测试覆盖精确验证、动作回执和批处理。另以隔离 Gateway 和实际 Windows companion 运行已配对的精确窗口读取冒烟，验证生产接线。 / Use owned Win32 windows and real COM to verify `max_nodes=1`, a wide tree at depth zero, a leaf, and scope mismatch. Use deterministic native adapter tests to distinguish failed enumeration or selector reads from successful empty results. Cover targeting the second window, background action, CJK write and readback, and stale references after close or recreation. Run the existing Core coverage for exact verification, action receipts and batches. Smoke-test a paired exact-window read through an isolated Gateway and the actual Windows companion to verify production wiring.
- 用同一机器、Release 配置和夹具比较基线和重构，保证先校验窗口结构与观测结果。分别报告宽树深度边界与原生双窗口引用流程的样本数、中位数和范围。隔离 Gateway 冒烟单独记录。核对角色行、节点数、截断及前后生产代码规模。比例只从可比实测计算。 / Compare baseline and refactor on the same machine, Release profile and fixture after confirming window topology and observed outputs. Report sample count, median and range for the wide-tree depth cutoff and the native two-window reference flow. Record the isolated Gateway smoke test separately. Check matched role rows, node counts, truncation and production code size. Compute ratios from matched observations.
- 用回归测试固化复现的行为缺陷。更新 `FEATURE_LOCATOR.md`、相关运行时和 Bridge 文档，记录实测。只在 `refactor/windows-computer-use` 提交。 / Lock demonstrated defects down with regression tests. Update `FEATURE_LOCATOR.md`, the relevant runtime and Bridge references, and record measurements. Commit on `refactor/windows-computer-use`.
