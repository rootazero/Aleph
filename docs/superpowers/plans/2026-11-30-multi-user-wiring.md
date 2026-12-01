# 多用户授权与房间连线实施计划 / Multi-user Authority and Room Wiring Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkbox syntax for tracking.

**目标 / Goal** — 让当前用户状态贯穿频道接入、设备兑换与房间可见性。 Apply current user state across channel admission, device exchange, and room visibility.

**架构 / Architecture** — 绑定事实由配对存储提供，用户状态来自 `SecurityStore`，房间权限来自名册。 The existing pairing store, security store, and room roster each retain authority for their own data. The existing SQLite exchange transaction owns device and ticket mutations.

**技术栈 / Tech stack** — Rust, Tokio, SQLite, Leptos/WASM, Gateway RPC, Node.js QA.

**设计 / Spec** — [2026-11-30 multi-user wiring design](../specs/2026-11-30-multi-user-wiring-design.md).

## 全局约束 / Global constraints

- 在 `refactor/multi-user-wiring` 实施。 Use the isolated branch and existing Capability and wire contracts.
- 频道 tier 和房间名册语义延续现状。 Preserve channel tiers and room roster semantics.
- `web_v1` 仅接收绑定票据。 Keep the WS legacy unbound-ticket policy and device ID/name compatibility.
- 新建绑定仅支持 Group。 Existing thread rows remain listable and removable.

## 审查重点 / Review focus

- 旧配对行主体为空时仍可按已有策略接入。 Verify legacy null-principal rows remain admissible under the existing policy.
- 存储错误或用户停用时停止调度。 Assert lookup errors and inactive bound users prevent dispatch.
- 票据兑换写入失败后可重试。 Verify the transaction rolls back ticket, token, and device writes.
- 已绑定设备使用未绑定旧式票据重配时保留主体。 Assert unbound re-pairing preserves an existing binding.
- 新建失败与存量解绑的行为独立。 Assert unsupported creation leaves state intact and existing thread rows can be removed.

## 任务 1 / Task 1 — Channel admission and approval

**文件 / Files** — `src/gateway/pairing_store.rs`, `src/gateway/inbound_context.rs`, `src/gateway/inbound_router/{permission,executor,mod}.rs`, `src/gateway/handlers/{pairing,users}.rs`, `src/bin/aleph-server/commands/start/builder/subsystems.rs` and the production builder caller.

- [x] 补现有频道准入测试。 Pin `legacy row -> admitted with no user`, `active binding -> resolved user`, `inactive binding or lookup error -> Err` at `check_permission`, and bound approval's current user check in `handlers::pairing::tests`.
- [x] 用 `PairingStore::approved_sender(channel, sender_id) -> Result<Option<ApprovedSender>, PairingError>` 提供一次审批读取。 Carry the resulting `Option<String>` on `InboundContext`, validate live user state in admission, stamp it in the executor, and share the existing user-update lock with bound approval.
- [x] 运行 `inbound_router`、`handlers::pairing` 与 `pairing_store` 定向测试。 Verify the production builder wiring and the normal text and slash-command entry points.

## 任务 2 / Task 2 — Device exchange transaction

**文件 / Files** — `src/gateway/security/store/{bootstrap_tickets,users}.rs`, `src/gateway/security/device_token_manager.rs`, and the existing WS and `web_v1` tests.

- [x] 补兑换回归测试。 Assert a failed token write leaves the ticket usable and the device write absent, a successful retry consumes the ticket, inactive effective principals are declined, and an unbound re-pair preserves the existing user.
- [x] 两个 manager 入口共享原子写入。 Preserve `exchange_bootstrap_ticket` and `exchange_principal_bound_bootstrap_ticket` signatures. Reuse the existing ticket transaction for both policies and call the transaction-local device/token writes after checking the effective user.
- [x] 运行 `gateway::security` 及连接测试。 Check both callers and their transaction rollback paths.

## 任务 3 / Task 3 — Binding and live room verification

**文件 / Files** — `src/gateway/handlers/projects_channel.rs`, `interfaces/cli/src/commands/cli_args.rs`, `interfaces/webchat/src/components/project_page/channel_bindings.rs`, `qa/rooms_channel_bind/drive_bind.mjs`.

- [x] RPC 测试断言新 Thread 返回参数错误，旧 Thread 可列出并解绑。 Verify group remains supported and creation changes emit no success receipt for unsupported kinds.
- [x] Core 在写入前拒绝 Thread。 Remove the create affordance from Panel and use a bind-only CLI parser if the CLI parses locally. Keep the shared type and unbind parser accepting stored Thread rows.
- [x] 使用真实 Gateway 检查成员移除前后的列表与内容事件，保留现有群组入站场景。 Use an existing responder or subscription topic with a positive remaining-member control and check the targeted roster refresh separately.
- [x] 运行 `gateway::handlers::projects_channel`、CLI 参数校验与 `cargo check -p aleph-panel --target wasm32-unknown-unknown`。 Build `aleph-server` and CLI from the branch and run the applicable isolated real-Gateway QA.

## 任务 4 / Task 4 — References and integration

**文件 / Files** — `docs/reference/{FEATURE_LOCATOR,GATEWAY,SECURITY}.md`.

- [x] 校对当前机制与兼容行为并链接代码和验收证据。 Update the current architecture and compatibility notes and preserve dated historical observations.
- [x] 全分支审阅、`git diff --check`、定向验证与最终提交。 Review the complete branch and record exact validation status.

## 验证记录 / Verification record

- 原生 `aleph-server` 与 `aleph` 构建通过，`aleph-panel` 的 `wasm32-unknown-unknown` 检查通过。 / Native server and CLI builds and the Panel WASM check passed.
- Gateway 和项目工具定向测试 304 项通过，1 项沿用忽略。真实 Gateway QA 通过 154 项，分别为房间绑定 70、团队房间 46、多用户审计 38。 / Targeted Rust tests passed 304 with 1 ignored. The three live Gateway fixtures passed 70, 46 and 38 assertions respectively.
- Gateway 全量测试在实现分支通过 5,130 项，失败 10 项，忽略 8 项。基线 `405fc4798` 通过 5,126 项，失败 10 项，忽略 8 项。两次失败用例的名称集合相同。 / The same ten failures occurred in the baseline and implementation runs.
- 房间 QA 使用实际的文件会话后端与 notes 索引，并通过 `projects.bind_workspace` 验证目录选择授权。项目工具的 tier 判断由 `builtin_tools::project_manage::tests` 验证。 / Live QA exercises the workspace RPC, and the project tool's tier check is covered by its Rust tests.
- 产品与回归实现 / Product and regression changes — `6b92a85eb`.
