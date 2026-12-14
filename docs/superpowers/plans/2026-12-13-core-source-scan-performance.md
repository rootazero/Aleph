# Core and Browser Provider source checks implementation plan / 源码检查实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Preserve findings and reduce repeated source checks. 保留诊断，减少重复扫描。

**Architecture:** Use batch-local declaration lookup. Evaluate immutable fixed-root results separately. 每轮独立解析父声明，单独验证固定根结果复用。

**Tech Stack:** Rust standard library, Cargo, Python 3, existing QA tools. 使用现有工具链。

**Spec:** [Approved design / 已批准设计](../specs/2026-12-13-core-source-scan-performance-design.md) · [Commands and acceptance / 交接命令与验收](2026-12-13-core-source-scan-performance-handoff.md)

## Global constraints / 全局约束

- Compare `bf02e5536814030992c75c97425e55f51b6050cc` with isolated commits. Use per-tree `CARGO_TARGET_DIR` and the handoff environment. 独立产物，短路径临时 HOME，禁止发布或合并。
- Preserve names, budgets, error paths, first-source order, ignored reasons and runtime behavior. No extra dependencies. 保留名单、预算、错误位置、首个来源、忽略原因和运行时行为，不引入依赖。
- Use `docs/superpowers/runs/2026-12-13-core-source-scan-performance` as `$run`. Commit each passing unit by path. 每项验证后按路径提交，拒绝无收益的复杂实现。

## Review focus / 审阅重点

1. A standalone test crate must resolve protocol aliases. 独立集成目标可解析协议别名。
2. Identical file labels across roots must stay independent. 不同根的同名文件隔离。
3. Mid-file tests must preserve production line numbers. 中段测试不能移走生产行。
4. DOM checks must retain literals after a stripped view. 两种视图互不污染。
5. Failure during protocol reads must allow recovery. 协议读取失败后可以恢复。

---

### Task 1. Restore the independent test / 修复独立入口

**Files:** `tests/gateway_method_census.rs`, `src/gateway/source_census.rs`, `src/gateway/method_census.rs`.

**Interfaces:** Reuse `StrConsts::with_protocol(src: &[(String, String)]) -> Self` and `resolve_in(&self, expr: &str, file: &str) -> Option<String>`.

- [ ] Run `cargo test --locked -p alephcore --features test-helpers --test gateway_method_census` before changes. Verify `E0433` at the resolver call. 用正式目标确认失败。
- [ ] Include the existing `source_census.rs` by path and expose it in the test's `gateway` module. 按库的模块结构接入已有实现。
- [ ] Repeat the command. Require `a_constant_resolves_through_its_qualifier_and_through_an_alias` and all old tests to pass. 核对旧测试与新增项。
- [ ] Commit `tests/gateway_method_census.rs` alone. 单独提交。

### Task 2. Share parent declarations / 单轮复用父声明

**Files:** `src/utils/source_scan.rs`, `src/gateway/{method_census,source_census}.rs`, `crates/aleph-browser-provider/src/browser/source_guards.rs`, `$run/diff.py`.

**Interfaces:** Add `ModuleDeclarations::default()`, `production_text(&mut self, path: &Path, src: &str) -> String` and `production_code_text(&mut self, path: &Path, src: &str) -> String` as batch methods. Retain the free functions.

- [ ] Add `batch_declarations_follow_the_root_and_refresh_between_scans` with two sibling roots, one test declaration and one production declaration. 交替读取、并行读取，切换声明后新扫描必须可见。Add `batch_preserves_production_lines_after_tests` with CRLF and a mid-file test. Assert both views against the single-file oracle.

```rust
assert_eq!(batch.production_text(&child, text), production_text(&child, text));
assert_eq!(batch.production_code_text(&child, text), production_code_text(&child, text));
assert!(ModuleDeclarations::default().production_text(&child, text).contains("after"));
```

- [ ] Run `CARGO_MANIFEST_DIR="$PWD" CARGO_PKG_NAME=alephcore rustc --edition=2021 --test src/utils/source_scan.rs -o target/evidence/scan` and verify the new API is missing. 先确认失败。
- [ ] Move the parent lookup into the batch, key successful `cfg_test_item_heads` by resolved parent path. Keep original lookup order, path fallback and item stripping. 读失败不记录，单文件调用独立。
- [ ] Run `target/evidence/scan` after recompilation. Require old and new cases to pass. 独立入口全过。
- [ ] Reuse one batch in both RPC views, one per event source list and one per Provider traversal. Retain `provider_code()` and independent wire inputs. DOM 视图保留字面量。
- [ ] Run `python3 "$run/diff.py" ../core-source-scan-base .` against identical inputs. Compare all views, lines, paths, unknowns and errors. Include duplicate methods, BOM, CRLF, comments, raw strings, conditional and external modules, bad siblings and symlinks. 违规夹具须命中预期原因，恢复通过。Run the shared scanner and Provider guards in both library binaries. Include `an_omitted_page_state_wire_field_is_rejected` and the DOM guard.
- [ ] Commit passing paths and preserve the stage-one executable and source tree for Task 4. 单独保留首阶段产物。

### Task 3. Test fixed-root reuse / 验证固定根复用

**Files:** `src/utils/source_scan.rs`, `src/gateway/{method_census,source_census}.rs`.

**Interfaces:** Preserve `sweep_rpc_methods() -> (BTreeMap<String, String>, Vec<String>)` and `all_topic_producers() -> Vec<TopicProducer>`. Use `OnceLock` per fixed result. Keep `scan_rpc_methods(sources: &[(String, String)])` independent.

- [ ] Add `incomplete_sources_are_not_published` for invalid UTF-8 in each tree, then repair and race two readers. Empty input must leave the cell empty. 两个根分别失败并同进程恢复。

```rust
assert!(cell.get().is_none());
assert_eq!(recovered, expected);
assert_eq!(cell.get(), Some(&expected));
```

- [ ] Run `cargo test --locked -p alephcore --lib incomplete_sources_are_not_published` and verify the failure. 先确认失败。
- [ ] Track completion in legacy discovery and both Core and protocol input paths. Share only complete nonempty fixed results. Keep ordering, errors, unknown findings and direct inputs. If completion cannot be proved, drop sharing. 完整性无法保证就撤回。
- [ ] Repeat the test. Run `cargo test --locked -p alephcore --lib -- method_census source_census` and Task 1. Compare against uncached inventories. 对照未共享结果并验证单项运行。
- [ ] Commit the independently tested stage. Keep or revert by Task 4. 单独提交，按下步数据决定去留。

### Task 4. Measure and verify / 测量与验收

**Files:** `$run/{measure,compare,diff}.py`, `$run/` raw samples, `docs/superpowers/runs/2026-12-13-core-source-scan-performance.md`, `docs/reference/{FEATURE_LOCATOR,BROWSER_PROVIDER,GATEWAY}.md` and directly affected references.

**Interfaces:** `python3 "$run/measure.py" BASE CANDIDATE` and `python3 "$run/compare.py" BASE CANDIDATE` take checkout roots. Reject empty, missing, failed or newly ignored cases. 基线和候选均使用本树产物。

- [ ] Prove comparison rejects an omitted passing name, changed ignore reason and incorrect root. Verify fixture recovery. 负对照先失败再恢复。
- [ ] Run adjacent comparisons and final versus base. Use one warmup and at least ten alternating pairs for each group. Record the design metrics and reproduce historical `scan.py`. Require `median(savings) > MAD(savings)` and positive medians in both orders. Revert unproven changes and retest. 分别核算启动、共享、整组和整库，记录归因、规模与保留成本。
- [ ] Follow both handoff command blocks and focused selectors. Require zero losses, both Core modes, Provider, exact 70 and ten, standalone Harness, checker and integration results. Run applicable Linux and Windows checks. 区分历史格式差异与本次改动。
- [ ] Repeat isolated `fill.py` and `qa/browser_live/provider_authorization.py` per handoff. Verify all control and viewer assertions including zero control frames. 验证撤销、接管、断线、导航、销毁和兄弟页。
- [ ] Run historical `line_counts.py`, link checks and `git diff --check`. Update references and bilingual evidence. Obtain independent review, correct and retest findings, then commit by path. 核对行数、链接及工作树状态，禁止发布。
