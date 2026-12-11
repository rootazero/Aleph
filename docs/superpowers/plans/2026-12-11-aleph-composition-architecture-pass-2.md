# Aleph 组合架构第二轮实施计划 / Aleph composition architecture pass two implementation plan

> **For agentic workers:** Use `superpowers:executing-plans` for the parent sequence. Use focused parallel subagents only for disjoint deliverables, separate environments or independent review. Track steps with checkboxes.

**目标 / Goal**　修复四个架构概念之间已经复现的契约漂移，并基于对照实测决定是否保留投影优化。 / Fix the demonstrated architectural drift and keep the projection optimization only if the paired measurements support it.

**架构 / Architecture**　Core 管理授权。具体来源发布和管理生命周期，Zahir 提供组合视图与租约，Harness 驱动回合。插件以包交付声明，MCP 表达其方向对应的协议行为。 / Core authorizes. Sources own publication and lifecycle, Zahir provides composition views and leases, and Harness drives turns. Plugins ship declarations and MCP adapts protocol behavior in its respective direction.

**技术 / Tech stack**　Rust、Python、既有真实 Gateway QA 与 repo-contracts CI。 / Rust, Python, the existing live Gateway QA, and repo-contracts CI.

**设计 / Spec**　[获批设计 / Approved design](../specs/2026-12-11-aleph-composition-architecture-pass-2-design.md)

**实测回执 / Evidence**　[验收结果、已复现的基线失败与逐轮数据 / Acceptance results, reproduced baseline failures, and paired data](../runs/2026-12-11-aleph-composition-architecture-pass-2.md)

## 全局约束 / Global constraints

- 仅在 `.worktrees/capability-architecture-pass-2`；保持现有受支持的扩展 API、协议、授权与数据兼容。 / Work only in the dedicated worktree. Preserve supported extension APIs, wire behavior, authorization and stored data.
- 用户批准保护受支持的 Rust 接口。当前仓库、已知集成及发行证据不支持的内部 Rust 接口在确认后可退役。 / Preserve supported Rust interfaces. Internal Rust entry points can retire after checking the repository, known integrations and distribution evidence.
- 保留四个独立指标。代码量、API 兼容、端到端行为和延迟各有自己的测量范围。 / Measure source size, API compatibility, end-to-end behavior and latency against their explicit scopes.

## 审阅边界 / Review focus

| 输入或故障 / Input or failure | 预期和验证任务 / Expected result and task |
|---|---|
| 新增 Harness 文件，行数仍在阈值内 / New Harness file within the line ceiling | 清单拒绝。 / Inventory fails. §1 |
| 保持清单但增加生产行 / Added production lines in an existing file | 行数门禁拒绝。 / The ceiling check fails. §1 |
| 旧版 effect 事件或重放记录 / Legacy effect or replay record | 既有序列化及回放仍可读。 / Existing serialization and replay remain readable. §2 |
| Cold 插件停用或未显式暴露 / Disabled or unexposed Cold plugin | 目录、调用遵守曝光和授权。 / Catalog and call respect exposure and authorization. §3 |
| 同名替换、owner 撤销或旧快照 / Same-name replacement, owner retirement or old snapshot | 指纹关联发布身份，旧 lease 拒绝继续调用。 / Fingerprints bind to their publication and stale leases refuse calls. §4 |

## 1. Harness 门禁 / Harness checks

**Files**　`src/harness/tests/budget.rs`、`.github/workflows/repo-contracts.yml`。 / Rust check and CI entry point.

- [x] 保存旧 Rust 可执行文件的 inventory、line 和 dependency guard 结果。 / Record the former results for inventory, lines and dependency.
- [x] 将 `src/harness/agent/{control,phases,remote}.rs` 纳入 `BUDGETED`。独立审阅后把内联测试移出生产文件，从完整文件计数冻结在 5,784 行。 / Include the three files in `BUDGETED`. Following independent review, relocate inline tests and set the complete-file ceiling at 5,784 lines.
- [x] 用 CI 直接执行完整独立测试二进制。 / Run the complete standalone check binary in CI.
- [x] 本地用 `CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o .superpowers/pass2-evidence/harness-budget-candidate` 构建并运行。用临时副本分别加 `.rs` 和有效生产行，确认预期测试拒绝。 / Build and run the standalone checks. Mutate scratch copies independently and verify expected failures.

## 2. 收窄闲置接口和恢复 wiring 校验 / Retire dormant APIs and repair wiring audit

**Files**　`src/capability/{facade,events,zahir_facade,provider_registry,mod,effect_claim}.rs`、实际 readiness 回调生产者 `src/{memory/runtime/mod,gateway/subagents/registration}.rs`、`scripts/capability_wiring_audit.py` 与 `.github/workflows/repo-contracts.yml`。涉及的 `crates/aleph-slot-api` 语义按兼容保留。 / These files own the forwarding chain, readiness callbacks and wiring guard. Keep the supported slot contract.

- [x] 核查 Rust 出版及支持面。保存全 workspace、已知集成、发行工作流的检查证据。 / Record use across the workspace, known integrations and distribution workflows.
- [x] 检查 `Zahir::activate`、`ProviderActivator` 的生产转发和已有测试，以及 `reconcile_session_events` 使用者。按已批准范围删除完整无消费分支。保留实际 typed lifecycle、现有 `SessionEvent::EffectClaim*`、`ClaimStateWire` 与 Tool journal。若测试共享 `ProviderRegistration` 构造，更新其形状并保留行为断言。 / Remove the whole unused branch when compatible. Keep typed lifecycle, existing event variants and journal. Update shared fixture construction while preserving behavioral assertions.
- [x] 逐项核查 wiring 诊断，删当前 8 个过期项。核对未被测试隔离的生产声明，修复清单及 CI 调用。 / Check each wiring diagnostic, remove stale entries and wire the current check into CI.
- [x] 跑 `python3 scripts/capability_wiring_audit.py` 和临时孤立声明负向样本。跑 Cargo 编译、Zahir、projection、Tool registry、effect/attestation 持久化回归和受影响的 typed provider tests。 / Run the audit and a scratch unreferenced-declaration negative control. Compile and run targeted Zahir, projection, Tool registry, wire, attestation and typed provider tests.

## 3. 冷插件回环验证 / Cold plugin loopback verification

**Files**　`qa/mcp_face/{run.sh,drive.py,README.md}` 与最小真实 guest fixture。 / Reuse the existing live MCP test driver and add a minimal real guest fixture.

- [x] 将隔离基线的发现、allowlist、真实 guest、停用和拒绝断言变成 `cold_wasm` 测试入口。复用 `Mcp`、`rpc` 和临时 HOME。为 WASM guest 提供可复现的生成入口。 / Add `cold_wasm` for discovery, allowlist, real execution, disable and refusal. Reuse clients and scratch HOME and provide a reproducible guest.
- [x] 通过 `SKIP_BUILD=1 bash qa/mcp_face/run.sh cold_wasm` 对冻结基线和候选执行。复跑 `cargo test --locked -p alephcore --lib tool_only_wasm_discovery_stays_cold_without_mounting_a_vm` 证明冷发现零 guest 初始化。 / Run against baseline and candidate and re-run the zero-initialization Rust test.
- [x] 回归 `handshake`、`tools`、`list_changed`、`deny`，可达时运行 LAN `auth`。保留安装探针及实机收据。 / Re-run loopback stages and the LAN auth case where reachable. Record installation and protocol receipts.

## 4. Tool projection 性能实验 / Tool projection experiment

**Files**　`src/tools/registry.rs`、`src/capability/{backend,zahir_facade}.rs`、`examples/zahir_projection_probe.rs`。 / Canonical publication, projection paths and reproducible probe.

- [x] 在现有探针里添加 publication／首读／重复调用对照，并保留现有 24 个场景。两边使用相同探针版本。使用相同 fixture、相同入口比较输出身份、scope、schema 和 revision。 / Add publication, first read and repeated invocation controls using the same probe at both revisions. Keep the existing scenarios and verify result identities.
- [x] 让 canonical publication 复用等价的 schema/services 指纹。保证缓存身份与冻结描述匹配，任何 descriptor 指针被替换或变更的可达路径都返回正确指纹。保留非 canonical 投影的原有语义以及 replay 和 Ready 的独立指纹。 / Bind a reusable fingerprint to the published immutable descriptor and ensure replacement cannot reuse stale metadata. Preserve noncanonical projection, replay and Ready semantics.
- [x] 运行指纹 canonical 稳定性、同名替换、owner generation、稀疏可见性、批量发布和旧缓存证明等回归，保持两个单独读取面行为可查。 / Run correctness controls covering canonical hashing, replacement, generations, sparse scope, atomic publication and stale proof.
- [x] 交替比较同 profile 两个执行体各五轮，校验输出、逐轮样本及工作量，报告 p50/p95 和各轮范围。测真实 Tool 调用与同来源 publication 成本。若没有超出基线波动的收益或出现可复现回退，撤回候选并保留结果。 / Run five alternating rounds per revision, validate outputs and work, and report p50/p95 and ranges. Measure the real Tool entry point and publication. Drop the candidate if its improvement is within baseline noise or a reproducible regression appears.

## 5. 校对入口并留存收据 / Review entry points and record evidence

**Files**　`docs/reference/{ARCHITECTURE,FEATURE_LOCATOR,SUBSYSTEM_ROUTING,REDLINES,PLUGIN_SYSTEM,MCP_CAPABILITY}.md`、`docs/research/Everything-externally-composable-is-a-Capability.md` 及本轮 `docs/superpowers/runs/` 回执。 / Current references, original research, and the evidence receipt.

- [x] 用当前代码校对角色表、调用路径、MCP 两个方向、manifest 示例、Cold 与 Ready，并从研究历史导向现行入口。 / Cross-check responsibilities, entry points, both MCP directions, manifest examples and Cold vs Ready, and link historical research to current guidance.
- [x] 运行 `python3 qa/docs/check_markdown_links.py --root "$PWD"`。识别基线遗留和本次改动，修复本次新增缺链。 / Check Markdown links and remediate newly introduced broken links.
- [x] 留存各轮样本、哈希、production / tests / docs 行数、控制组、错误及未覆盖平台。检查提交和 Git 工作树，独立审阅可见风险后复测修正。 / Record observations, hashes, scoped line totals, controls, errors and platform gaps. Review the branch, rerun corrected paths and confirm Git state.
