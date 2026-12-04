# Computer Use 批处理回执与 Linux 角色查询设计 / Batch receipts and Linux role queries

在现有 `desktop` 能力内，批处理需要保留已经产生的结果，并明确说明中断时哪些步骤尚未开始。Linux 角色查询需要降低 AT-SPI 往返开销，同时保留可供调用者判断覆盖度的遍历计数。 / Within the existing `desktop` Capability, preserve outcomes already returned by batch steps and identify skipped work after an interruption. Reduce AT-SPI round trips while preserving the counters that tell callers how much of the tree was searched.

## 方案 / Approaches

用户选择完善现有工具。原有批处理负责顺序执行，子动作继续走现有 Core 调用、授权、锁、Escape 和提供者代次检查。Linux limb 复用已有缓存选树逻辑，按匹配角色读取实时属性。 / The selected approach strengthens the existing tool. Its batch continues to run sequentially through the canonical Core call, approval, lock, Escape, and provider generation gates. The Linux limb reuses cached tree selection and reads live properties for matching roles.

扩展配对 CLI/RPC 也能支持多步调用，但需要新建逐步授权、提交、断线结算和回执契约。本轮的配对入口使用单动作契约。桌面与 Gateway Web 共用 NSH Panel，Core 持有权限及业务事实。 / A paired CLI/RPC batch would require new per-step approval, submission, disconnect settlement, and receipt contracts. Paired entry points use the single-action contract. Desktop and Gateway Web share the NSH Panel, with Core owning authorization and application state.

## 行为 / Behavior

- 保留每一条已运行结果。记录停止原因和后续未开始步骤。成功的观察或循环控制不计为交付。AX 原生交付未知沿用既有错误码，停止后续动作，保留此前已确认交付的计数。 / Preserve each executed result, the reason for stopping, and subsequent steps that did not start. Count accepted mutations independently of successful observations or loop control. Preserve existing AX uncertainty codes, stop further work, and retain the prior delivery count.
- 沿用引用动作现有的 PID/窗口范围、效果分级和可选观察，验证成功读取和未知交付两条路径。 / Exercise the existing reference-action observation and effect grading for successful writes and unknown delivery, including target scope.
- Linux 缓存路径按同一宽度优先策略选树和计数，以原文档顺序输出只含匹配角色的平面结果。无可用缓存根时沿用串行路径。 / The Linux cached path uses the same breadth-first selection and accounting, then emits flat role matches in document order. A missing cache root uses the existing serial path.

验收使用模拟 Core 平台和隔离 GTK/AT-SPI 桌面，分别检查可观察的结果与真实 D-Bus 往返。 / Validate outcomes on the Core fixture and observe D-Bus traffic in a private GTK/AT-SPI session.
