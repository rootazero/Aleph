# 浏览器授权回归和 Rust 格式检查 / Browser authorization regressions and Rust formatting

## 目标与边界 / Intent and scope

保留现有浏览器授权，解决 [上轮验收](../runs/2026-12-12-agent-execution-permissions.md) 遗留的签发失败和全仓格式差异。用户选定覆盖扩大复现时发现的全部五项失败，并在 Core 和 Provider 分别验证最后一个查看者离开的行为。

Preserve the current browser permissions. Resolve the issuer failure and workspace formatting findings in the [previous run](../runs/2026-12-12-agent-execution-permissions.md). The selected scope covers all five reproduced failures. Exercise the last viewer disconnect in both Core and the provider.

Rust Core 继续负责身份、资源、授权和撤销。Provider 负责浏览器执行。沿用现有 Capability、协议和调用方。禁止补发未请求的权限、放宽来源校验、跳过测试或删除拒绝断言来换取通过。无需新注册表、跨包运行时依赖或界面改动。

Rust Core owns identity, resources, grants and revocation. The provider executes browser operations. Keep the Capability contract, wire protocol and callers. Never add an unrequested permission, relax provenance checks, skip a test or discard a denial without covering its contract. No new registry, runtime dependency between packages or UI change is needed.

## 证据与选择 / Evidence and approaches

起点为 `1da04e12d6`。已有 Core 测试产物的定向串行结果为 156 通过、5 失败。每个失败单跑三次均复现。旧产物只供定位。验收要求在隔离工作树重新编译。两次检出使用相同 Rust 1.99.1 工具链。`cargo fmt --all -- --check` 按实际文件去重后，`fb9c900435` 有 83 个，起点有 70 个。两次都通过两种相对路径报告 `src/gateway/panel_project_context_tests.rs`。

The starting revision is `1da04e12d6`. The existing Core binary passed 156 selected tests and failed five serially. Each failure repeated in three isolated runs. Use this binary for diagnosis only. Rebuild in the isolated worktree for acceptance. With Rust 1.99.1, `cargo fmt --all -- --check` reported 83 distinct files at `fb9c900435` and 70 at the starting revision. Both runs listed `src/gateway/panel_project_context_tests.rs` under two paths.

| 方案 / Approach | 权衡 / Trade-off |
| --- | --- |
| 用户选定保留独立权限和双侧回归 / Selected independent permissions and paired regression tests | 保持兼容，直接验证两份实现。测试替身仍需维护。 / Preserves clients and checks both implementations. The test double still needs maintenance. |
| 合并生命周期实现 / Unify lifecycle implementations | 减少重复，但需要重审 Core 与 Provider 隔离及构建依赖。 / Reduces duplication but changes the isolation and dependency review. |
| 普通签发必须带 `Frames` / Require `Frames` for ordinary grants | 拒绝现有仅请求控制的调用，改变授权结果。 / Rejects existing control-only requests and changes authorization. |

## 五项行为 / Five behaviors

1. **普通签发 / Ordinary grants.** `2b84fc3edb` 把 `HumanInput` 和 `Navigate` 加入白名单。`src/browser/live/issuer_tests.rs` 应覆盖 `Frames`、`HumanInput`、`Navigate` 的全部八个子集。空集拒绝。其他集合仅授予请求项。普通入口拒绝含 `CaptureElement` 的请求。校正 `src/browser/live/issuer.rs` 的错误注释。验证 Gateway 两条传输路径都要求 `Frames` 才能发送画面。控制操作继续执行原有检查。

   Commit `2b84fc3edb` added `HumanInput` and `Navigate`. Exercise all eight subsets of those permissions and `Frames`. Deny the empty set and grant exactly each nonempty subset. Reject ordinary requests containing `CaptureElement`. Correct the issuer comment. Verify that both Gateway transports require `Frames` before sending frames. Preserve all control checks.

2. **有效期 / Expiry.** `src/browser/live/grant.rs` 的测试专用相对时间入口应拒绝毫秒转换和绝对时间加法溢出。保留 `issue_until` 的过期拒绝和绝对截止时间。验证零、已过期、溢出、策略上限和更短的资源寿命。生产签发仍取两个上限中较早者。

   Reject conversion and addition overflow in the test-only relative duration helper. Preserve the absolute deadline in `issue_until`. Check zero, elapsed and overflowing deadlines, policy limits and shorter resource lifetimes. Production keeps the earlier deadline.

3. **设计预览 / Design preview.** 为 `ManagedTool` 提供有效的 `Managed` 来源证明和独立目标绑定。避免把已发布的 `BrowserTool` 资源改成另一来源。保留无效来源、待裁决、错误用户、错误会话和关闭后拒绝。合法请求只取得 `Frames` 与 `CaptureElement`。

   Use valid `Managed` provenance and a distinct target binding for the managed fixture. The existing `BrowserTool` binding cannot change source. Keep denials for invalid provenance, pending review, mismatched users and sessions, and closed resources. A valid selection gets only `Frames` and `CaptureElement`.

4. **重复登记 / Repeat registration.** 在 `src/browser/live/owner_registry.rs` 验证同一所有者重复登记复用有效租约，`register_operation_fresh` 报告未新建。相同配置和目标名的不同浏览器会话必须分别路由。保持失效租约拒绝和跨所有者隔离。

   Repeating an identical owner registration reuses the live registration and returns `fresh = false`. Separate browser sessions with identical profiles and target names route independently. Preserve stale lease rejection and owner isolation.

5. **最后一个查看者离开 / Last viewer disconnect.** Core 的 `src/browser/live/native.rs` 仅测试时编译。按 `8cdb5e9a6e` 的 Provider 语义，撤销最后一个查看者的控制绑定，保持目标可操作。遵循现有修改锁与生命周期锁顺序，在锁内复核会话、代次和引用数。真正关闭目标仍要拒绝操作。验证并发重新获取、旧代释放、多查看者及关闭路径。两包都运行 `crates/aleph-browser-provider/src/browser/live/tests.rs` 的同一回归。

   Core compiles `native.rs` only for tests. Match the provider behavior from `8cdb5e9a6e`. Retire the last viewer control while keeping the target mutable. Follow the existing mutation and lifecycle lock order. Recheck session, generation and references under the locks. A closed target must still reject mutations. Cover concurrent reacquisition, stale releases, multiple viewers and closure. Run the shared regression in both packages.

## 验收与实施选择 / Acceptance and implementation choices

以下为实施建议。先在新工作树保留基线日志。串行运行 `cargo test --locked -p alephcore --lib -- --test-threads=1 browser::live:: gateway::handlers::browser_viewer:: gateway::server::browser_viewer_ gateway::server::browser_live_runtime::` 和 `cargo test --locked -p aleph-browser-provider --lib browser::live::`。核对用例名和执行数，零匹配不算通过。原五项和新增边界均须通过。对关键断言做可恢复的负向验证。复用 `.github/workflows/aleph-core-ci.yml` 的 Core 测试。让浏览器 Provider 改动在推送和拉取请求中都触发检查，补齐 Provider 测试和全仓格式检查。单独提交机械格式调整。复跑原六包和全仓格式命令、受影响的守卫及 `git diff --check`。

Proposed verification starts with fresh baseline logs. Run both commands above serially and check the test names and counts. Zero matches do not qualify. Require all five original cases and new boundary tests to pass. Confirm sensitive assertions with reversible negative controls. Reuse the Core tests in `.github/workflows/aleph-core-ci.yml`. Include browser provider changes in push and pull request triggers. Cover provider tests and workspace formatting. Commit mechanical formatting separately. Repeat the six-package and workspace format checks, affected guards and `git diff --check`.

## 测量范围 / Measurement scope

用户选择普通签发和查看者断开重连。用 `1da04e12d6` 和候选版的 `BrowserViewerIssuerState::issue` 分别测量合法签发与拒绝。在真实 Provider 实现上，用相同本地浏览器协议测试端驱动最后一个查看者释放、重新接入和恢复操作，记录完整周期。若基线无法完成，单列失败次数，不将错误返回耗时计为速度。结果仅适用于这三条路径。

The selected workloads cover ordinary issuance and viewer reconnection. Measure successful and denied calls to `BrowserViewerIssuerState::issue` separately at `1da04e12d6` and the candidate. Drive the provider implementation with the same local browser protocol fixture. Time the entire last viewer release, reconnect and resumed operation. Count failed cycles separately and exclude error returns from speed comparisons. Limit conclusions to these three paths.

代码量按两个版本中已跟踪 Rust 文件的并集统计物理行数。分别报告仓库全体及 `src/browser/live/`、`crates/aleph-browser-provider/src/browser/live/`、`src/gateway/server/browser*viewer*.rs` 的合计。单列测试改动、格式提交、CI、文档和测量脚本。全仓统计包含测试和第三方代码，不用它推断生产代码的变化。

Count physical lines across the union of tracked Rust paths at both revisions. Report the repository total and the combined total for the three path patterns above. Separate test changes, the formatting commit, CI, docs and measurement scripts. The repository total includes tests and vendored files. Report production changes independently.

性能对照使用同机、同工具链、同编译配置和相同输入。对普通授权成功与拒绝路径分别计数，校验输出，预热后交替采样，保留原始样本、重复次数、中位数、尾延迟和波动。排除构建、启动与日志。功能差异或波动超过收益时不报告提速。生产、测试、格式、文档分别计行。100 倍和减半是需以数据检验的目标。不得删功能或改口径。基准工具、样本规模和测试组织留给实施者。更新 [功能定位](../../reference/FEATURE_LOCATOR.md) 和 [浏览器实时查看器](../../reference/BROWSER_LIVE_VIEWER.md)，在新验收记录中保留命令、日志摘要与未验证项。

Use the same host, toolchain, build profile and inputs for both revisions. Count successful and denied ordinary grants separately. Validate results and alternate warmed samples. Keep raw samples, repetitions, median, tail latency and spread. Exclude builds, startup and logging. Claim no speedup if behavior differs or noise exceeds the effect. Count production, tests, formatting and docs separately. Measure progress toward 100× speed and half the code without dropping behavior or changing the metric. The builder chooses the benchmark harness, sampling budget and test layout. Refresh the linked references. Record commands, results and remaining gaps in a new run report.
