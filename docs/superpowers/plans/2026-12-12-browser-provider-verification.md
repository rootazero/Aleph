# Browser Provider Verification Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 macOS 清零 Provider 失败，验证真实画面权限与生命周期。 / Clear provider regressions and verify frame permissions and lifecycle on real processes.

**Architecture:** Core 继续提供唯一授权，Gateway 持有租约，Provider 执行。测试替身限定在进程输出处。 / Core authorizes, Gateway leases and the provider executes. Only the process boundary accepts fixture output.

**Tech Stack:** Rust 1.99.1, Tokio, Cargo, Chrome CDP, Python, WebSocket.

**Spec:** [批准设计 / Approved design](../specs/2026-12-12-browser-provider-verification-design.md) · [命令与基线 / Commands and baseline](2026-12-12-browser-provider-verification-handoff.md)

## Global Constraints

- `3bd72ddd2bbb1a84bc7f47ab32f2ac0ab5e7f110` 为基线。仅隔离 worktree、本地提交。 / Use isolated worktrees and local commits only.
- 保留 963 项名称或等价替代、5 项忽略与真实进程隔离。先复现再修复。 / Preserve names or equivalent coverage, five ignores and containment. Reproduce before fixing.
- 延用交接环境，独立 `ALEPH_HOME` 和 Chrome 目录，日志在 `target/evidence`。 / Use the handoff environment, isolated homes and profiles, and redacted evidence.

## Review Focus

1. 参数冲突时用户目录不能接管隔离目录。 / Conflicting switches must preserve the managed profile.
2. 拒绝优先于无效路径。 / Refuse before resolving a missing executable.
3. `Refuse` 无存活目标时禁止启动新浏览器。 / No fresh browser under `Refuse`.
4. 枚举失败也可能返回零，必须检查 URL。 / Zero victims can mask a failed listing.
5. 旧帧先于新帧到达也要失败。 / Reject even one stale initial frame.

---

### Task 1: Baseline and stale contracts / 基线与过期契约

- [x] Run the handoff Provider suite and each `--exact` name. Require `950 passed; 8 failed; 5 ignored`, eight single failures and unchanged ignore reasons. / 整库与逐名检查。
- [ ] In `crates/aleph-browser-provider/src/browser/engine/chromium.rs` retain `argv_puts_the_contract_switches_after_the_operator_args`. Add conflicting profile and port arguments and assert the literal full ordered vector including macOS crash flags. / 加冲突参数并独立列出期望值。
- [ ] Run `cargo test --locked -p aleph-browser-provider --lib browser::engine::chromium:: -- --test-threads=1`. Require zero failures. Commit the argv test. / 单独提交参数契约。
- [ ] Confirm both `no_module_hand_rolls_the_cfg_test_prefix_cut` failures. Remove only the stale budget row from `src/utils/source_scan.rs` and correct stale counts. / 两侧复现，收缩登记。
- [ ] Run `cargo test --locked -p PACKAGE --lib no_module_hand_rolls_the_cfg_test_prefix_cut` for `alephcore` and `aleph-browser-provider`. Temporarily restore the deleted cutoff in `src/harness/tests/budget.rs` after compilation. Require both test binaries to reject the file. Restore the source, require both green and standalone Harness 3/3. Commit the scanner. / 负对照后恢复并提交。

### Task 2: Controlled CLI output / 受控进程输出

- [ ] Reproduce the six exact failures from Task 1 and retain native subprocess assertions on Linux. In `crates/aleph-browser-provider/src/browser/playwright_cli.rs` add `macos_refuses_before_resolution_or_spawn` checking `LaunchFailed { stage: "provider-containment", .. }` and absent execution marker for default drivers. / 真实拒绝与未启动验证。
- [ ] Add an instance-local test fixture in the same module. Feed `(session: &str, args: &[&str], timeout: Duration)` into raw `(status, stdout, stderr, elapsed_ms)` before classification in `PlaywrightCliDriver::spawn`. Keep `run`'s public signature and ensure the fixture cannot fall through to native launch. / 只替换进程输出，不改公开接口。
- [ ] Drive the three existing `attach_tests` cases with raw output on macOS, including `elapsed_ms < 5000` against 120 s, reattach to the same endpoint, retry and PID survival. Check `Refuse` without a child returns `NoSession` and never attaches. / 三项及无存活目标对照。
- [ ] In `crates/aleph-browser-provider/src/browser/playwright_cli_backend.rs` write `PNGDATA` to the actual argument path without making directories. Assert bytes and cleanup. Keep the Core test consumer in `src/browser/mod.rs` compiling. / 原后端验证截图暂存。
- [ ] In `crates/aleph-browser-provider/src/browser/manager.rs` inject the instance before use. Contrast rejection with success for both sweeps, capture the close-time live PID, final inactive state and both exact URLs. Check zero close commands in the successful listing. / 逐个证明 Manager 两条路径。
- [ ] Run `cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1 browser::playwright_cli browser::manager::` and exact counterparts. Require zero failures. Commit by behavior and rerun the entire suite. / 分项提交并复跑整库。

### Task 3: Live authorization / 真实授权

- [ ] Use `docs/superpowers/runs/2026-12-12-browser-issuer-fmt/chromium.py` with the Provider binary. Require one pass. In `crates/aleph-browser-provider/src/browser/chrome_mcp.rs` make the four opt-in fixtures use an explicit isolated loopback endpoint, disable auto-connect and check missing endpoint refusal before launch. / 隔离点选及 MCP，缺前提明确报告。
- [ ] Create `qa/browser_live/provider_authorization.py` using `qa/browser_provider/measure_linux.py` and `qa/browser_live/lifecycle-driver.cjs` as references. `async def run(args)` owns temporary credentials, local changing pages, isolated Gateway, real Provider, paired owner RPC and cleanup. Use actual browser tool publication, versioned approval and four separate grants. / 保留真实签发链路与进程清理。
- [ ] Drive consume, exchange, AuthHello and Attach per grant. Validate the checker with missing state, stopped source, leaked binary and stale first-frame negative cases. Require matching state before and after each overlap, three changing decodable positive frames and zero control-only binaries. / 先验检查器，后验画面矩阵。
- [ ] Verify revoke, credential reuse denial, human takeover, refused Agent operation, disconnect and successful retry. Separately navigate with an active stream and verify termination plus the first and later new frames. Correlate `BrowserReceipt` and `ViewerAttachment`. Destroy one target and compare mutations on it and a sibling. / 核对代次、销毁隔离和控制权归还。
- [ ] Run `python3 qa/browser_live/provider_authorization.py --help` and the actual documented invocation on the real binaries. Commit reproducible checks and any independently demonstrated product correction separately. / 记录实际参数和脱敏结果，产品缺陷另提。

### Task 4: Regression and delivery / 回归与交付

- [ ] Compare Provider, Core baseline and final logs by name, count and status. Run all filters, budget, formatting, docs, memory and diff commands in the handoff. Record platform and remote CI availability. / 比较两版全库并复查筛选与门禁。
- [ ] Adapt `docs/superpowers/runs/2026-12-12-browser-issuer-fmt/{compare.py,measure.py,bench.patch,lines.py}` to current names and build paths. Alternate issue and reconnect trials, record successes separately from denials. Report sample counts, p50, p95, spread and source deltas. / 同机交替测量和分类计数。
- [ ] Check `docs/reference/{FEATURE_LOCATOR,BROWSER_PROVIDER,BROWSER_LIVE_VIEWER,HARNESS_PHILOSOPHY}.md` against the observed behavior. Publish `docs/superpowers/runs/2026-12-12-browser-provider-verification.md` and named evidence directory. Rerun local checks and obtain independent branch review. Commit results locally. / 校对、独立复审、提交可复验收据。
