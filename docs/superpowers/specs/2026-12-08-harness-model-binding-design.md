# 模型绑定统一 / Shared model binding

以 `c070edc9ed` 为基点。Orchestrator 已经在 Flow 执行时调用模型绑定。`chat.context_estimate` 绕过 Flow 选择，分别获取模型、provider 和窗口数据，可能混用被撤下的会话 pin 和默认 provider 的配置。让估算和执行经同一条解析路径。

Baseline `c070edc9ed`. The Orchestrator already binds a model when it runs a flow. `chat.context_estimate` bypasses flow selection and derives the model, provider and window separately, which can combine a withdrawn session pin with configuration from the default provider. Both callers should use the same resolution path.

## 方案 / Approaches

| 方案 / Approach | 影响 / Effect |
| --- | --- |
| **已选 / Selected**：统一 Flow 模型绑定 / Share flow model binding | 估算经过 Orchestrator 解析 Flow，复用执行侧的绑定和上下文窗口规则。Provider 继续执行已有失败处理。 / Have the Orchestrator resolve the flow for estimates and reuse execution's binding and context-window rules. Providers continue applying existing failure policy. |
| 合并全部模型路由 / Merge all model routing | 需要迁移其他 provider 消费者和传输级重试、冷却、熔断。 / Would move provider consumers and transport retry, cooldown and circuit-breaker policy. |
| 局部修复估算 / Patch the estimator | 修复当前偏差，仍保留多个解析路径。 / Fixes today's discrepancies while retaining more than one resolution path. |

pi 把目标解析接到请求准备钩子，保留独立的模型运行时。DeepSeek-harness 在每步固定目标，再通过注册的适配器发送。Aleph 沿现有编排边界共享绑定。公开的模型选择继续使用现有 Capability，Flow 推导属于 Core 内部逻辑。

pi connects target resolution to request preparation and keeps a separate model runtime. DeepSeek-harness fixes the target for a step and dispatches through its registered adapter. Aleph shares binding at its existing orchestration boundary. Public model selection keeps the existing Capability. Flow resolution stays inside Core.

## 契约 / Contract

- 保留每轮显式选择、有效会话 pin、Flow `BrainRef` 的优先级。失效会话 pin 委托给 Flow，保留存储值。精确请求仍使用具名传输。 / Preserve precedence among the explicit turn directive, a valid saved pin, and the flow's `BrainRef`. A stale pin delegates to the flow without changing storage. Exact requests still use a named transport.
- 上下文估算通过现有会话可见性门，按会话 agent 和当前 Flow 目录解析正常下一轮。估算共享绑定、窗口及 provider 特定的 prompt 预算和历史投影。无法解析时沿用 RPC 的 `null`。 / Keep the visibility gate and resolve an ordinary next turn from the session's agent and live flow catalog. Share binding, window, provider-specific prompt budget, and history projection. An unresolved estimate keeps the RPC's `null` result.
- 无显式绑定时，执行完成附件准备与会话写入后读取当前模型提示，用于预算与恢复快照。Strict Flow 的窗口覆写按配置的 provider 和 model 查找。 / For an unpinned run, use the current model hint after attachment preparation and session seeding for budgeting and the recovery snapshot. A strict flow uses its configured provider and model for window overrides.
- 用一个 provider/model 组合标识估算缓存，区分不同 provider 上的同名模型。移除没有生产调用者的逐请求会话适配器，保留仍有调用者的请求来源接口。 / Key estimates by the provider/model combination to distinguish equal model IDs across providers. Remove the per-request session adapter with zero production callers and retain the request provenance interface used by other providers and Harness.
- 用真实的本地构建和回归测试验证。分别记录失败的基线尝试、跑通的覆盖范围和代码量。性能目标需要同一负载下可复跑的计时。 / Verify with local builds and behavior tests. Record failed baseline attempts, coverage that actually ran, and code size. Performance targets require repeatable timings of the same workload.
