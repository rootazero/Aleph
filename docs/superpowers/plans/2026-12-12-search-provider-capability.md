# 搜索供应商 Capability 实施计划 / Search Provider Capability Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for dependent changes. Use independent subagents for the documented review and parallel validation work. Steps use checkbox (`- [ ]`) syntax.

**目标 / Goal** · 让每个启用的搜索供应商在 Rust Core 中可发现、可授权调用、可按配置换代。 / Make each enabled search provider discoverable, callable with authorization, and replaceable through Core configuration.

**架构 / Architecture** · 复用 `SearchProvider`、九种工厂、当前选路和 Zahir 的所有权与生命周期。发布目录和路由候选视图时使用一个提交边界，调用以捕获的供应商身份和代数通过派发检查。 / Reuse `SearchProvider`, the nine factories, current routing, and Zahir ownership and lifecycle. Commit the catalog and derived routing view at one boundary. Dispatch checks the captured provider identity and generation.

**技术 / Stack** · Rust, Tokio, ArcSwap, Zahir, Cargo, Python QA fixtures.

**设计 / Spec** · [搜索供应商 Capability 设计 / Search provider Capability design](../specs/2026-12-12-search-provider-capability-design.md)

## 全局约束 / Global constraints

- 在 `.worktrees/search-capability` 的 `refactor/search-capability` 工作。 / Work on `refactor/search-capability` in `.worktrees/search-capability`.
- 保留 `[search]`、`search_config.*`、`reload_impact`、同一可见供应商范围、工具结果和部分成功。现有联网和 Vault 策略继续生效。 / Preserve `[search]`, `search_config.*`, `reload_impact`, provider visibility scope, tool results, and partial success. Keep network and Vault policy in effect.
- 发布和派发的临界区只包含本地操作。供应商异步 I/O 在释放锁后发生。 / Limit publication and dispatch critical sections to local operations. Perform provider I/O after releasing locks.

## 评审重点 / Review focus

| 输入或时序 / Condition | 验证 / Verification |
| --- | --- |
| 同名替换发生在选择和派发之间 / Same-name replacement between selection and dispatch | 原供应商的租约失效，新请求命中新供应商。 / The old lease expires and new calls reach the replacement. |
| 删除发生在请求已派发之后 / Removal after dispatch | 已派发请求完成，捕获的旧绑定拒绝后续派发。 / The admitted call completes and the old binding rejects later dispatch. |
| 凭据读取失败或配置全部禁用 / Vault read failure or all providers disabled | 读取失败保留旧代，合法禁用发布空目录。 / Vault failure retains the prior generation and a valid disable publishes an empty catalog. |
| 目录不可见的调用者点名供应商 / A caller without visibility supplies an explicit name | 返回拒绝，供应商请求计数为 `0`。 / Reject before provider I/O, with a counted request total of `0`. |
| 输出上限后仍有规范化 URL 重复 / Canonical URL duplicates beyond the output limit | 顺序、出处和精确重复计数与现有实现一致。 / Order, attribution, and exact duplicate counts match the existing implementation. |

### 1. 恢复一致的基线 / Restore a comparable baseline

**Files** · `src/gateway/server/connection/local_ipc/tests.rs`, `shared/client/src/local_ipc/windows.rs`, `qa/web_search/`.

- [x] 用已证实的 E0425 固定基点失败。在 Windows 测试的 `try_connect` 使用 `connect_for_pid(endpoint, Some(std::process::id()))`，沿用真实客户端账户和认证校验。 / Use the observed E0425 as the failing baseline. In Windows test `try_connect`, use the shipping `connect_for_pid(endpoint, Some(std::process::id()))` and its account and handshake checks.
- [x] 跑 `cargo test --locked -p alephcore --lib search::`、`cargo test --locked -p aleph-slot-api --test search_compat`。保存版本、日志、测试计数和基点可执行探针。 / Run both commands and capture versions, logs, test counts, and the executable baseline probe.

### 2. 接入供应商发布与派发 / Integrate provider publication and dispatch

**Files** · `src/search/{handle,registry,mod}.rs`, new `src/search/capability.rs`, `src/capability/{provider_registry,zahir_facade,projection_host}.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/mod.rs`, `src/builtin_tools/search.rs` and `src/executor/builtin_registry/builder/constructor/mod.rs` where needed for context propagation.

**Interfaces** · Reuse `ProviderRegistration::new(CapabilityDescriptor, ProviderHandle)`, `OwnershipTree::replace_source_bindings`, `SearchHandle::apply_config`, and `SearchRegistry::from_config`. `aleph/search/providers` IDs identify configured instances in the Search category. Resolve via the Core facade and keep typed query execution through `SearchProvider::search(&str, &SearchOptions)`.

- [x] 加入失败用例，涵盖 同名换代、在途请求、范围拒绝、禁用和发布失败。见 `projected_provider_retires_leases_while_admitted_search_finishes` 与 `projected_config_conflict_keeps_the_previous_routes_and_catalogue`。断言同名替换后旧派发不发出任何 HTTP 调用。 / Test retirement, admitted calls, scope refusal, disabling and failed publication. Assert no HTTP dispatch through the old binding after same-name replacement.
- [x] 用 `SearchProvider` 实现和 `ProviderHandle` 表示一个供应商绑定。类型携带原配置名称、能力元数据和已捕获实现。目录元数据不包含凭据。 / Bind each instance with its `SearchProvider` implementation and `ProviderHandle`. Carry the configured name, capability metadata, and captured implementation. Exclude credentials from discovery metadata.
- [x] 在 `ProviderRegistry` 复用现有所有权批量绑定，提交一个搜索 generation 及派生路由视图。失效旧绑定，注册失败保留当前目录和视图。 / Reuse batched ownership bindings in `ProviderRegistry` to commit one search generation and its derived routing view. Retire old bindings and preserve both current views if registration fails.
- [x] 把默认、回退和显式候选的实际 I/O 收敛到同一类型化派发路径。调用在当前拥有者、供应商代数和授权范围下取得实现，后续执行沿用当前错误与回退策略。 / Route actual I/O for default, fallback, and explicit candidates through the same typed dispatch. Capture the implementation under the current owner, provider generation, and authorized scope. Use the current error and fallback policy for execution.
- [x] 启动、设置热更和禁用搜索走共同发布流程，清理重复启动组装。跑搜索、Zahir 注册和 Gateway 搜索设置单测，验证旧 RPC 返回值。 / Use shared publication for startup, settings reload and disabling Search. Remove duplicate boot assembly. Run search, Zahir registry, and Gateway Search settings tests with assertions for existing RPC responses.

### 3. 修复热点并复跑验收 / Fix measured hot paths and re-run acceptance

**Files** · `src/search/{merge,registry}.rs`, `qa/web_search/`, `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING}.md`, verification receipt in `docs/superpowers/runs/`.

- [x] 把合并的边界固定为 `qa/web_search/merge_differential.rs`，输入包含相同 URL 的参数变体和输出截断。保留每条结果的原查询索引。以捕获输入所有权和限制输出分配的方向做等价优化。 / Pin duplicates beyond the output limit, including canonical URL variants. Preserve the source-query index and optimize ownership transfer and retained result allocations.
- [x] 用夹具核对实际期限和设置范围再决定修复。配对运行同一 Release 探针，报告 P50、P95、重复计数、可复跑命令和生产代码行数。 / Trace and reproduce the configured and effective deadlines before choosing a fix. Run the paired Release probe and record P50, P95, duplicate counts, reproducible commands, and production line counts.
- [x] 通过 `qa/web_search/run.sh` 的六个场景和目录/换代/授权回归。实际平台阻塞时记录命令、错误与通过的替代验证。 / Run all six existing QA cases plus discovery, replacement, and authorization regressions. Record command, error, and successful alternative checks for platform blockers.
- [x] 更新双语定位与参考文档，附实测前后对照和已核对的文档偏差。独立审阅整分支、修复并复验后提交。 / Update bilingual locator and reference entries with measured comparisons and confirmed documentation drift. Independently review the branch, fix and verify findings, and commit. [验证回执 / Verification](../runs/2026-12-12-search-provider-capability-verification.md)
