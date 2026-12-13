# Core Regression Closure Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (- [ ]) syntax for tracking.

**Goal:** 原 70 项逐一通过并恢复整库信号。 / Restore the full library run and verify each original failure.

**Architecture:** Rust Core 持有授权，来源执行，客户端仅处理协议。 / Core authorizes. Capability sources execute. Clients adapt protocols.

**Tech Stack:** Rust 1.99.1, Cargo, Tokio, syn, Python 3, GitHub Actions.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-12-core-regression-closure-design.md)

## Global Constraints

- 隔离分支起点 6829dccf25。未经确认不合并或推送。 / Isolate work, no main merge or push.
- 保留所有原测试、授权、协议和 104,185 B 上限。 / Preserve names, coverage, authorization, wire contracts and 104,185 B ceiling.
- 用下列环境一次构建一个 Core。任何测试过滤必须核对命中名与退出码。 / Build one Core at a time. Verify exact names and exit codes on every filtered run.

~~~bash
export CARGO_TARGET_DIR="$PWD/target/verification" ALEPH_HOME="$PWD/target/verification-home"
export RUST_MIN_STACK=134217728 CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256
mkdir -p "$ALEPH_HOME" target/evidence
~~~

## Review Focus

1. 后置失效引用不应部分填写。 / A later stale ref must not cause partial writes (1).
2. 指定远端绝不能误删本机记录。 / Explicit remote never deletes locally (2).
3. 断连后不能误报结果或重发。 / No false outcome or resend on disconnect (2).
4. 缺少归属的事件不得全局投递。 / Missing ownership must not broadcast (3).
5. 单跑通过不能掩盖进程状态泄漏。 / Isolated passes must not hide leaked process state (4).

## Task 0 · 基线 / Baseline

- [ ] 校验 git submodule status，skills 6c90f1b707，plugins b35ad47fe8，与锁定值一致且干净。 / Check clean pinned gitlinks.
- [ ] 用 cargo test --locked -p alephcore --lib --no-run --message-format=json-render-diagnostics 取唯一测试产物，保存 target/evidence/base-lib。 / Retain the unique library executable.
- [ ] 在独立 ALEPH_HOME 运行下列精确集合与全量。比较 21,825 项结果，记录缺失、恢复、新失败和 panic 位置。 / Compare exact and full runs against the old inventory. Record every delta.

~~~bash
select_cases() {
  python3 - "$1" <<'PY'
import json, sys
names=json.load(open('docs/superpowers/runs/2026-12-12-browser-provider-verification/core.json'))['still_failed']
assert len(set(names)) == len(names) == 70
for part in sys.argv[1].split(','):
    bounds=list(map(int,part.split('-')))
    print(*names[bounds[0]-1:bounds[-1]],sep='\n')
PY
}
# Run with Bash. Retain logs even on a failing baseline.
run_group() { "$1" --test-threads=1 --exact $(select_cases "$2"); }
run_group target/evidence/base-lib 1-70
target/evidence/base-lib --test-threads=1
~~~

原始编号按上述 still_failed 的顺序从 1 起。每组保留原测试签名与具体断言，新增反例使用同模块私有测试。以下文件含复现位置，已恢复项无需改动。各组独立提交，主控复编复验。 / Use one-based inventory positions. Preserve test signatures and assertions. Add local counterexamples. Listed files include reproduction sites. Leave recovered cases alone. Review each commit and rebuild centrally.

### Task 1 · Browser 执行与工具 / Execution and tools

**Files:** `src/browser/cdp_backend/actions.rs`, `src/browser/cdp_backend/snapshot.rs`, `src/browser/engine/registry.rs`, `src/utils/source_scan.rs`, `src/browser/page_state/mod.rs`, `src/browser/page_state/fetch_chromium.rs`, `src/browser/page_state/../../../crates/aleph-browser-provider/src/browser/page_state/roles.rs`, `src/builtin_tools/browser_tools/tabs.rs`, `src/builtin_tools/browser_tools/mod.rs`, `src/browser/mod.rs`, `crates/aleph-browser-provider/src/dispatch.rs`, `crates/aleph-browser-provider/src/browser/backend.rs`

**Interfaces:** `production_text(path: &Path, src: &str) -> String`

- [ ] 变异错误引擎、零构造、wire 省略必须被拒。验证后置过期引用的零写入、正确顺序和截图错误脱敏。 / Reject wrong-engine, absent builder and omitted field controls. Check stale batch and redaction. `assert_eq!(writes, 0); assert!(error.is_err());`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 1-12`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 按真实 Provider 路径共享守卫，保留 Core 接线断言。若能部分写入，在执行源校验整批，保留非引用诊断。 / Share live Provider guards and retain Core wiring assertions. Preflight stale references at source if writes precede rejection.
- [ ] 复验 / Verify `cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1` and `run_group target/evidence/candidate-lib 1-12` → 12 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Execution and tools" -- <changed paths>`.

### Task 2 · 绑定删除 / Bound deletion

**Files:** `src/gateway/server/connection/rpc/tests.rs`, `interfaces/cli/src/commands/cli_args.rs`, `interfaces/cli/src/lib.rs`, `interfaces/cli/src/commands/memory_cmd.rs`, `src/gateway/server/connection/dispatch.rs`

**Interfaces:** `memory_cmd::delete(server_url: &str, config: &CliConfig, id: &str, desktop_ipc: Option<&Path>, json: bool) -> CliResult<()>`

- [ ] 同一记录验证所有者重放、拒绝后仍可读、隐藏等同缺失、撤销拒绝。测试显式双目标冲突、无端点不回退和提交后断连。 / Verify owner replay, no change on denial, hidden equals missing, revocation, conflicting targets, no fallback and lost acknowledgement. `assert_eq!(hidden["error"], missing["error"]); assert_eq!(delete_attempts, 1);`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 40`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 显式 --desktop-ipc 使用 connect_local、system.hello、单次键。保留 --server 来源并拒绝冲突。丢回执报告结果未知，不重发。 / Use explicit IPC, preserve server provenance, reject ambiguity and report unknown outcome on lost reply.
- [ ] 复验 / Verify `cargo test --locked -p aleph-cli` and `run_group target/evidence/candidate-lib 40` → 1 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Bound deletion" -- <changed paths>`.

### Task 3 · Gateway 授权与登记 / Authority and registration

**Files:** `src/gateway/event_visibility.rs`, `src/gateway/handlers/channel.rs`, `src/gateway/isolation_acceptance.rs`, `src/gateway/method_census.rs`, `src/gateway/server/connection/off_loop.rs`, `src/gateway/source_census.rs`, `src/gateway/visibility.rs`, `src/security/audit.rs`, `src/gateway/subagent_tree_relay.rs`, `src/gateway/server/connection/rpc.rs`, `src/gateway/lane.rs`

**Interfaces:** `Lane::for_method(method: &str) -> Lane, dispatches_off_loop(method: &str) -> bool`

- [ ] 缺归属与真实非所有者均不得收私有事件。校验动态注册负例、撤销、同键重放、禁用及非法策略零副作用。 / Exercise private event isolation, unknown calls, revocation, replay and channel denial. `assert!(!dispatches_off_loop("skills.refresh")); assert_eq!(Lane::for_method("skills.refresh"), Lane::Mutate);`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 25,30-31,33-37,39,41-42,58`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 复用现有注册常量并保持未知项失败，核对审计与角色。显式唤醒走现有变更通道，状态查询不唤醒。 / Resolve actual registrations, audit and roles. Keep explicit wake on mutation dispatch and passive status.
- [ ] 复验 / Verify `cargo test --locked -p alephcore --lib -- gateway::server::connection:: --test-threads=1` and `run_group target/evidence/candidate-lib 25,30-31,33-37,39,41-42,58` → 12 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Authority and registration" -- <changed paths>`.

### Task 4 · 隔离与调度 / Isolation and scheduling

**Files:** `src/builtin_tools/strategy_manage.rs`, `src/config/patcher.rs`, `src/gateway/handlers/config/terminal_tests.rs`, `src/memory/dreaming/lifecycle_tests.rs`, `src/memory/dreaming/recompute/tests.rs`, `src/skill/preprocess/tests.rs`, `src/tools/scoped/skill_inline_tests.rs`, `src/utils/paths.rs`, `src/gateway/handlers/plugins/handlers/tests.rs`, `src/orchestrator/harness_bridge/context_blocks.rs`, `src/skill/mod.rs`

**Interfaces:** `IsolatedDiscoveryHome, LoopRegistry::get(&self, session_id: &str) -> Option<LoopState>`

- [ ] 按设计三组前置重复两轮。独立验证 Dream 的 home 守卫和无效响应后恢复。 / Repeat all order probes twice, check Dream isolation and recovery. `assert!(store.get(&goal_key("sess-loop-only")).unwrap().is_none());`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 15-16,32,51-52,61,64-66,68-69`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 优先局部注入或现有临时目录。不可复位的进程发布用带命中数检查的子进程。等待实际就绪。 / Scope fixtures, isolate process-once publication and await readiness.
- [ ] 复验 / Verify `cargo test --locked -p alephcore --lib -- memory::dreaming:: --test-threads=1` and `run_group target/evidence/candidate-lib 15-16,32,51-52,61,64-66,68-69` → 11 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Isolation and scheduling" -- <changed paths>`.

### Task 5 · 会话与架构检查 / Sessions and architecture

**Files:** `src/config/tests/save_incremental.rs`, `src/gateway/continuation_lifecycle.rs`, `src/gateway/execution_engine/btw_wire_tests.rs`, `src/gateway/execution_engine/slash_command.rs`, `src/gateway/execution_engine/slash_command_body/tests.rs`, `src/gateway/projection_reconciler.rs`, `src/orchestrator/dispatch.rs`, `src/orchestrator/harness_bridge/replay_adapter.rs`, `src/orchestrator/harness_bridge/tests.rs`, `src/runtimes/specs.rs`, `src/session/store.rs`, `src/skill/frontmatter.rs`, `src/tools/usage/store.rs`, `src/utils/scratch.rs`, `src/utils/source_scan.rs`

**Interfaces:** `production_code_text(path: &Path, src: &str) -> String`

- [ ] 移除真实清理、调度标记、结算或会话传递必须失败。验证只改变排版不会丢失检查。 / Mutate retirement, model pin, settlement and context. Preserve checks across formatting. `assert_eq!(pin_calls, 1); assert!(!production_sites.is_empty());`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 17,24,26,28-29,38,53-55,57,59-60,67,70`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 对照当前生产路径，复用现有扫描与 syn 解析。区分浏览器与会话生命周期，核实真实消费与撤销逻辑后再校正清单。 / Use production paths and existing syntax tooling. Verify consumers and revocation before reconciling lists.
- [ ] 复验 / Verify `cargo test --locked -p alephcore --lib -- utils::source_scan:: --test-threads=1` and `run_group target/evidence/candidate-lib 17,24,26,28-29,38,53-55,57,59-60,67,70` → 14 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Sessions and architecture" -- <changed paths>`.

### Task 6 · 资源、工具与 MCP / Resources, tools and MCP

**Files:** `src/capability/projection_host.rs`, `src/builtin_tools/code_exec/seatbelt_live_tests.rs`, `src/config/tests/skill_doc_drift.rs`, `src/executor/builtin_registry/definitions.rs`, `src/extension/context_adapter.rs`, `src/extension/validation.rs`, `src/gateway/execution_engine/btw_wire_tests.rs`, `src/mcp/tool_bridge.rs`, `src/tools/budget.rs`, `src/tools/handlers/builtin.rs`, `src/mcp/manager/test_support.rs`, `src/bundled/mod.rs`

**Interfaces:** `registry_schema_bytes_ratchet(), table_size_matches_expected_count()`

- [ ] 核对资源实际加载、沙箱拒绝、MCP stdio 无登录、远端撤销、工具逐项预算。 / Verify resources, sandbox denial, transport-specific login, revocation and schema inventory. `assert!(total_bytes <= 104_185); assert!(!stdio_login_live);`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 13-14,18-20,22-23,27,49-50,62-63`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 从实际注册逐项核对，压缩重复描述不改 schema 字段与权限语义。修夹具传输、可信安装和异步上下文。 / Reconcile live declarations, trim redundant copy, fix transport, trust and runtime fixtures.
- [ ] 复验 / Verify `cargo test --locked -p alephcore --lib -- registry_schema_bytes_ratchet mcp::tool_bridge:: --test-threads=1` and `run_group target/evidence/candidate-lib 13-14,18-20,22-23,27,49-50,62-63` → 12 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Resources, tools and MCP" -- <changed paths>`.

### Task 7 · 生成、导出与路径 / Generation, export and paths

**Files:** `src/export/markdown.rs`, `src/generation/probe.rs`, `src/generation/providers/openai_compat/mod.rs`, `src/generation/providers/tests.rs`, `src/projects/store.rs`, `src/generation/providers/mod.rs`

**Interfaces:** `supports_image_editing(&self) -> bool`

- [ ] 区分别名与默认模型、编辑端点有无、嵌套与相邻链接。无效编码在不支持该文件名的平台也必须走到校验。 / Separate aliases, defaults, editing endpoints, adjacent and nested links. Exercise invalid encoding independent of filesystem support. `assert_eq!(nested.matches("<a ").count(), 1); assert_eq!(adjacent.matches("<a ").count(), 2);`
- [ ] 复现 / Reproduce `run_group target/evidence/base-lib 21,43-48,56`. 对已恢复项核对资源或前置条件。 / Explain recovered cases using fixtures or predecessor controls.
- [ ] 依据生产适配器与文档定位契约，保留拒绝分支。使用内存路径输入验证非法编码。 / Pin active adapters and negative branches. Validate invalid in-memory paths.
- [ ] 复验 / Verify `cargo test --locked -p alephcore --lib -- generation::providers:: export::markdown:: --test-threads=1` and `run_group target/evidence/candidate-lib 21,43-48,56` → 8 exact passes. Candidate uses Task 0's executable capture after rebuild.
- [ ] 核对差异并按实际改动路径提交。 / Check the scoped diff and commit with `git commit --only -m "core: Generation, export and paths" -- <changed paths>`.

### Task 8 · 整库与交付 / Whole suite and delivery

**Files:** .github/workflows/aleph-core-ci.yml, scripts/check_core_regressions.py, docs/reference/FEATURE_LOCATOR.md, docs/reference/GATEWAY.md, docs/reference/BROWSER_PROVIDER.md, docs/superpowers/runs/2026-12-12-core-regression-closure.md

- [ ] 实现 / Implement check_core_regressions.py with check(log: str, required: set[str]) -> None. 用缺名、重复、忽略、失败、截断结果自测。 / Reject missing, duplicate, ignored, failed and truncated controls. Reuse the manifest and explicit platform applicability. Require mapped Provider names in the existing matrix.
- [ ] 复现 cron_manage_create_is_visible_to_rpc_with_its_creators_scope 的 32 MiB 中止，对过大 future 在调用处减栈，复核原环境。 / Reproduce at 33554432 bytes, reduce confirmed stack pressure and repeat the original run.
- [ ] 运行 / Run run_group target/evidence/candidate-lib 1-70, cargo test --locked -p alephcore --lib -- --test-threads=1, and env -u RUST_MIN_STACK PROPTEST_CASES=1024 cargo test --locked -p alephcore --lib. Require zero failures, zero new ignores and no coverage loss. Repeat the three order probes twice. Exercise disposable Gateway IPC and real Provider flows. Run cargo fmt --all -- --check, git diff --check and actionlint.
- [ ] 交替执行基线与候选各 10 轮相同命名扫描，记录原始时间、命中与输出，比较 p50/p95。 / Alternate ten paired same-name scan runs. Report time, matches, outcomes and p50/p95. Count production, test and documentation changes separately from 6829dccf25.
- [ ] 独立审阅，修复后复跑，校对相关双语入口，提交验收与证据。 / Independently review, correct, reverify, update affected references and commit bilingual receipts with per-case evidence. Verify git status --short and unchanged main.
