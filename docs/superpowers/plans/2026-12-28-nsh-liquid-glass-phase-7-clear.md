# 第七轮可靠清空会话 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让旧事件连接在首次注册完成后也能可靠清空当前会话，同时保留合法拒绝。

**Architecture:** 在 Unix Core 中通过主库结构查询判断绑定表的存在性。注册、准备和退役复用判断方法，保留各自原有事务、错误映射与恢复流程。用两个真实连接确定性复现，再用无探针服务验收。

**Tech Stack:** Rust 1.101.0，rusqlite 0.40.2，随包 SQLite 3.53.2，Python 3，NSH 0.11.0。

**Spec:** [已批准的清空设计 26614eea5b](../specs/2026-12-28-nsh-liquid-glass-phase-7-clear-design.md)

## Global Constraints

- 工作树 `.worktrees/nsh-glass-phase7`，分支 `feat/nsh-glass-phase7`，起点 `09b4523f99f4be41e9e059162135c55e27d63c0d`。按路径本地提交，不签名、不合并、不推送。
- 仅在该树与核实过 owner 和创建清单的 Debian-test 私有目录运行。隔离 HOME、缓存、临时文件与合成数据，`CARGO_BUILD_JOBS=1`、`PYTHONDONTWRITEBYTECODE=1`，macOS 重构建用 `qa/harness/build_guard.py`。无授权不增加运行时和树外写入。
- 不重建损坏授权，不放宽校验、吞错、增加定时等待或重试，不调整 `sessions` 检查或事务边界。代码注释用英文，文档用中文。
- 本地归档根 `E=$PWD/.superpowers/verification/phase7`。原服务哈希 `d1bd55ae0f7230e9e5620d4dc98f50c314e5d0fb1368a9ee9f0662d78215a0ce`。原版和候选各自使用匹配的源、产物和日志。

## Review Focus

1. 旧连接在注册提交后立刻退役，应清除一次且能安全重复。
2. 另一个连接删表或删行而授权仍在，应拒绝且有效事件不变。
3. 带大小写差异的主表仍有效，临时库和附加库同名表不得作为主表证据。
4. 只有同名视图、索引或触发器时，即使没有授权目录也应拒绝。
5. 清空时旧回执、队列和另一会话不得污染新消息，重启和离线恢复不能找回已清空内容。

---

### Task 1: 用两个连接锁定回归并统一三处判断

**文件**　`tests/work_continuity.rs` 承担真实退役与恢复测试，`src/session/continuity/revocation.rs` 承担判断和私有函数单测。

**接口**　使用现有 `event_store`、`revocation_fixture::{setup,session}`、`publish_with_protection`。增加私有 `fn has_recovery_bindings(conn: &Connection) -> rusqlite::Result<bool>`。不变更外部接口。

- [ ] 在 `missing_replica_registration_cannot_skip_invalidation` 邻近增加 Unix 用例 `retirement_observes_registration_on_another_connection`。在 `session` 前持有已读原结构的 `store`，经第二连接创建与发布受保护记录。旧连接不做额外读操作，执行下列断言。

```rust
assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 1);
assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 0);
assert!(event_store(&path).load_all_events(&scope.session).await.unwrap().is_empty());
assert!(reopen(&root, scope, protection).is_err());
```

- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity retirement_observes_registration_on_another_connection -- --exact`。先看到 `replica protection unavailable`，其他错误单独处理。
- [ ] 增加 `recovery_bindings_use_only_main_schema` 与 `recovery_bindings_reject_other_object_types` 单测。先让私有函数使用旧的 `table_exists` 作为对照，再执行 `cargo test --locked -p alephcore --lib recovery_bindings_`，确认旧实现不满足以下断言。

```rust
// TEMP or attached table only
assert!(!has_recovery_bindings(&conn).unwrap());
// Mixed case in main
assert!(has_recovery_bindings(&conn).unwrap());
// Each isolated main schema with a view, index or trigger of that name
assert!(has_recovery_bindings(&conn).is_err());
```

- [ ] 在 `register_local`、`before`、`prepare` 复用私有函数。一次 SQL 读取 `main.sqlite_schema`，按 `COLLATE NOCASE` 匹配 `session_recovery_bindings`。存在真实表返回真，无同名对象返回假，只有其他对象则返回错误。沿用原错误映射。
- [ ] 重跑以上两条命令，核对有效执行数。再运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- --test-threads=1`。核对删表和删行后 `retire_from` 报错、有效事件仍为 1，覆盖注册中断、提交失败、清理重试、重启和离线恢复。检查 `rustfmt --edition 2021 --check src/session/continuity/revocation.rs tests/work_continuity.rs` 与 `git diff --check`。
- [ ] 通过后按路径提交 `git commit --no-gpg-sign -m "fix: 让清空会话读取当前事务可见的副本绑定表" -- src/session/continuity/revocation.rs tests/work_continuity.rs`。

### Task 2: 验证两路真实服务与失败边界

**文件**　沿用 `qa/nsh_s3_chat/test_handoff_live.py`、`qa/harness/dual_channel.py`、`qa/work_continuity/acceptance.py` 和 `$E/commands/` 的隔离运行器。仅为没有覆盖的行为增加自动断言。

**接口**　输入同配置 `aleph-server` 和 `ALEPH_TEST_SERVER`。输出每组方法、后端、延时、成功与失败数、事件与历史计数、同一调用起止耗时、监听端口、退出码及产物哈希。只记录脱敏数据。

- [ ] 在独立候选目录运行 `cargo build --locked --offline --bin aleph-server -j 1`。先核实两个服务哈希不同、原版未变，正式运行不含任何诊断标记。
- [ ] 两种存储先原样运行 `test_clear_discards_queued_message` 和 `test_send_after_clear_while_old_model_is_held`。再用 `$E/commands/clear-delay.py` 及隔离运行器做立即、延后 1 秒各三对，基准与候选交替。候选原始 4 项、立即 12 项、延后 12 项均执行成功，每组原有 5 条事件均退役。延后只用于对照，耗时排除等待。
- [ ] 运行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p test_handoff_live.py -v` 与双通道夹具。核实旧回执不可见、清空后首发模型上下文只含新消息、切换会话无串扰。缺少覆盖时补 `test_clear_preserves_other_session`，断言非目标会话清空前后历史相同。分别核实 IPC 无 TCP 监听、Gateway 只监听回环，界面 `--rich` 另验。
- [ ] 运行 `python3 -B -m unittest discover -s qa/work_continuity -p test_acceptance.py -v`、`python3 -B qa/work_continuity/acceptance.py --release --report "$E/recovery/report.json"` 及当前 CI 受影响项。分别记录已有失败、环境限制和跳过。若新增测试，逐路径提交。

### Task 3: 冻结、独立终审与记录

**文件**　核对 `docs/reference/{FEATURE_LOCATOR,WORK_CONTINUITY,GATEWAY}.md`、`qa/nsh_s3_chat/README.md`，写入 `docs/superpowers/runs/2026-12-28-nsh-liquid-glass-phase-7-clear.md`。

**接口**　输入冻结提交与任务 2 的原始证据，输出可复算的分组、边界和报告。

- [ ] 重新核对基准与候选的耗时、样本量和代码行数，报告异常、范围、真实界面及未验证项。校验链接、脱敏日志、清单与离线复算，按路径提交有变化的文档。
- [ ] 独立评阅整段差异，修正后复测受影响样本。保留后续平台验收需要的匹配服务，按创建清单回收本任务其余私有进程与文件。第七轮最终交付时串行完成非 AI 图谱刷新、总报告与完整清理。
