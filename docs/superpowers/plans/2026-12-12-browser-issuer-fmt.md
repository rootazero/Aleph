# 浏览器授权、重连和格式检查 / Browser grants, reconnection and formatting implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Resolve the five reproduced failures, preserve authorization and make format checks repeatable. 修复五项回归，保留授权行为，使格式检查可重复。

**Architecture:** Core owns grants. The provider executes browser actions. Both exercise the shared disconnect test. Core 签发授权，Provider 执行浏览器操作，两侧复用断开测试。

**Tech Stack:** Rust 1.99.1, Tokio, Cargo, rustfmt, Python 3, GitHub Actions.

**Spec:** [已批准的设计 / Approved design](../specs/2026-12-12-browser-issuer-fmt-design.md)

## Global Constraints

- 在 `.worktrees/` 从 `1da04e12d6` 对照，同机、同工具链和配置。仅在各自隔离分支写入。 / Compare against `1da04e12d6` in isolated worktrees on the same host and build profile.
- 不新增依赖、协议、权限、注册表或跳过项。产品行为变化须单独说明。 / No new dependencies, protocol fields, permissions, registries or skips. Identify behavior changes separately.
- 先保留失败证据，再验证成功和负向对照。拒绝零匹配。 / Record failures first. Check passing assertions and negative controls. Reject zero matches.

## Review Focus

1. 仅导航不得收到画面。 / Navigation alone cannot receive frames.
2. 可转换但相加溢出的期限也要拒绝。 / Deny deadlines that overflow only on addition.
3. 同一绑定不得替换来源。 / Reusing a binding cannot change provenance.
4. 旧租约不能撤销新登记。 / A stale lease cannot retire a newer registration.
5. 释放期间重新获取必须保留新控制。 / A concurrent reacquisition keeps its control.

## 1. 基线与测量工具 / Baseline and measurement

**Files:** `docs/superpowers/runs/2026-12-12-browser-issuer-fmt/{bench.patch,measure.py}`. The patch instruments `src/browser/live/issuer_tests.rs` and `crates/aleph-browser-provider/src/browser/live/tests.rs` only in benchmark worktrees. 补丁只在测量工作树生效。

- [x] 运行设计中的两个命令及 `cargo fmt --all -- --check`，记录名称、退出码、规范化路径。 / Run the two spec commands and the workspace format check. Record test names, exit codes and normalized paths.
- [x] `bench_issue` times `BrowserViewerIssuerState::issue` with owned `Frames` and foreign user requests, checking `assert_eq!(result.is_ok(), owned)` and stored permissions. Revoke successes outside timing. / 验证结果后在计时外撤销成功授权。
- [x] `bench_reconnect` uses the provider fixture, releases the last viewer, reacquires and binds control, then checks `assert!(control.is_live())` and successful mutation. / Provider 计时覆盖断开至重新操作，失败另计。
- [x] `python3 measure.py BASE_CORE NEW_CORE BASE_PROVIDER NEW_PROVIDER` runs exact test names. Warm each workload, alternate AB and BA for ten paired rounds. Record raw durations, counts, medians, p95 and spread. / 预热后交替十对，核对样本数。保存脚本和样本，不提交临时源码改动。

## 2. 授权与来源 / Issuance and provenance

**Files:** `src/browser/live/{issuer,issuer_tests,grant}.rs`. Keep `BrowserViewerIssuerState::issue` and `ViewerGrantStore::issue_until` signatures. 保持接口不变。

- [x] 复现 `issuer_tests.rs` 三处失败。 / Reproduce the three issuer failures. For `permissions_narrow_without_implicitly_adding_frames_and_ttl_clamps` assert `assert_eq!(info.permissions, requested)` for each nonempty subset of `Frames`, `HumanInput`, `Navigate`. Deny empty sets and every set containing `CaptureElement`. Retain both TTL caps. 清除错误注释。
- [x] `absolute_store_expiry_never_extends_and_invalid_ttls_deny` checks zero, `Duration::from_millis(i64::MAX as u64)` and `Duration::from_secs(u64::MAX)` with `assert!(result.is_err())`. Use checked conversion and addition in test-only `ViewerGrantStore::issue`. / 拒绝转换和加法溢出。
- [x] `capture_requires_matching_owned_design_resource` checks invalid provenance and unchanged binding rejection. Use a separate target and matching managed provenance for the valid path. Keep `assert_eq!(grant.permissions, vec![ViewerPermission::Frames, ViewerPermission::CaptureElement])`. / 保留跨用户、会话、状态拒绝。
- [x] `cargo test --locked -p alephcore --lib browser::live::issuer::` must pass. Commit the issuer changes separately. / 全通过后独立提交。

## 3. 注册与断开 / Registration and disconnect

**Files:** `src/browser/live/{owner_registry,native,attachment_tests}.rs`, `crates/aleph-browser-provider/src/browser/live/tests.rs`. Keep `register_operation_fresh` and `finish_lease_release(&self, target_id: &str, session: &SessionId, epoch: u64)` contracts. 保留接口。

- [x] Confirm both recorded failures. In `same_profile_and_target_different_sessions_do_not_cross_route` assert `assert!(!fresh)` and `assert_eq!(repeat.epoch(), a.epoch())`. Check `old_registration_and_late_callbacks_fail_closed_after_replacement` rejects stale retirement. / 验证不同会话路由与过期租约。
- [x] 对齐 `8cdb5e9a6e` 的锁顺序和释放分支。 / Match provider lock order and branch conditions. Retire viewer control only after the session, epoch and reference recheck. Preserve explicit target closure.
- [x] Run `releasing_the_last_viewer_keeps_the_target_mutable` in both packages. Require `assert!(!control.is_live())`, `assert!(owner.route_available("T1"))` and successful mutation. Run `release_recheck_under_lifecycle_lock_spares_a_concurrent_reacquire` and stale, multi-viewer and destruction cases. / 重跑设计中两组筛选，无失败后独立提交。

## 4. 画面权限与自动检查 / Frame permission and CI

**Files:** `src/gateway/server/{browser_viewer_route,browser_provider_viewer}.rs`, `.github/workflows/aleph-core-ci.yml`.

- [x] 检查两条传输路径。 / Check both transports with a ready frame and a control-only grant. Assert `assert!(!received_frame)` with a live connection and `assert!(received_frame)` for `Frames`. Use the existing WebSocket fixture and a provider transport test. Confirm removing either frame check breaks its test, then restore it.
- [x] Run `cargo test --locked -p alephcore --lib -- --test-threads=1 gateway::server::browser_viewer_ gateway::server::browser_provider_viewer` with nonzero matches for both paths. / 两侧均匹配并通过，独立提交。
- [x] 单独运行并提交 `cargo fmt --all`。 / Isolate mechanical formatting. Compare normalized paths, run `git diff --check`, the existing six-package CI command and `cargo fmt --all -- --check`. All must exit zero.
- [x] Add browser provider paths to both triggers. Run the provider library live tests and workspace formatting in CI. Check workflow syntax and execute the same commands locally. / 验证工作流与本地等价命令，单独提交。

## 5. 交付 / Evidence and references

**Files:** `docs/reference/{FEATURE_LOCATOR,BROWSER_LIVE_VIEWER}.md`, `docs/superpowers/runs/2026-12-12-browser-issuer-fmt.md` and its evidence directory. / 验收记录及同名证据目录。

- [x] 重跑设计筛选和新增测试，核对原有用例未消失。 / Run the approved filters and added tests. Compare original and final test names. Record failures separately.
- [x] 按设计的 Rust 文件并集计行。 / Count lines over the specified Rust path union. Separate mechanical changes, tests, production, CI and documents. Run the paired measurements from task 1. Report noise and failed samples.
- [x] 校对两份双语参考，验证链接、命令、当前工作树与分支差异。 / Verify bilingual references, links, commands and the final branch diff. Commit evidence by path. Review independently before reporting. Do not merge or push.
