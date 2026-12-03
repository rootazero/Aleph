# TSX Questionnaire Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clear obsolete question-refresh errors while retaining feedback about an unconfirmed submission or cancellation. / 清除过时的读取错误，保留提交或取消结果未确认的反馈。

**Architecture:** `useClarification` owns one flag for snapshot failures and one message for write feedback. Its existing `message` accessor presents the read error first, allowing `Questionnaire.tsx` to keep rendering the same retry control. / TSX 控制器分别持有读取错误和写入反馈，通过现有 `message` 入口驱动卡片。

**Tech Stack:** TypeScript, NSH 0.7.2, existing Panel SDK and Gateway RPCs. / 沿用已有 Panel SDK 和 Gateway RPC。

**Spec:** [TSX questionnaire recovery feedback](../specs/2026-12-03-tsx-questionnaire-recovery-design.md).

## Global Constraints / 全局约束

- Use `clarification.pending` and `clarification.resolve` with their current contracts. Retain session, request and question guards. / 沿用现有 RPC 契约及会话、请求、题目守卫。
- Reconcile uncertain outcomes with reads. Explicit user actions initiate writes. / 通过读取对账，写入由用户明确发起。
- Test on the shared TSX entry. Maintain bilingual reference documentation. / 在共享 TSX 入口测试，保持参考文档中英双语。

## Review Focus / 审阅重点

- Empty snapshot after a failed read removes the error and the idle card. / 失败后读到空快照应清除错误和卡片。
- An unconfirmed write followed by a failed read and later success keeps review answers and write feedback. / 写入结果不明并经历读错后，复核答案和写入反馈继续可见。
- The original write occurs once. Reconnect, cursor advancement and stale reads retain their existing protection. / 原写入只发生一次，重连、游标推进和过时读取继续由现有判据处理。

### Task 1. Repair and verify snapshot feedback / 修复并验证快照反馈

**Files:** `interfaces/panel/modules/chat/clarification.ts`, `interfaces/panel/App.test.tsx`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/TOOL_SYSTEM.md`, `qa/README.md`.

**Interfaces:** `useClarification(sdk: PanelSdk, session: () => string | null)` retains `message`, `ready`, and `refresh` for `Questionnaire.tsx`. Host notices trigger `clarification.pending`. Write feedback keeps its existing user-visible text. / 保留控件入口、快照通知与写入提示文字。

- [x] Add two `App.test.tsx` cases whose names contain `questionnaire refresh`. In the first, make `clarification.pending` fail on open, then return an empty list and send `stream.clarification_ended`. Assert `Could not refresh questions.` and `Refresh questions` are gone and the mock captured zero writes. In the second, prepare the last question using `answered: 2`, review an answer, throw on resolve, then throw on the following pending read. Retry via `Refresh questions` after restoring pending reads. Assert `Could not refresh questions.` disappears and `Could not confirm the action. Check the current questionnaire before trying again.` and `Hidden answer` remain. Assert the mock captured one exact guarded write. / 两例分别检验通知触发的空快照收起错误卡，以及手动重试带来的读错恢复保留提醒、草稿和一次写入。
- [x] Run `nsh test interfaces/panel/App.test.tsx --filter 'questionnaire refresh'`. Before the fix, the first case should time out waiting for the read error to clear and the second should time out waiting for the write notice to reappear. / 修复前分别复现读错未清除和写入反馈丢失。
- [x] In `useClarification`, replace the mixed message signal with `refreshFailed` and `writeMessage`. Clear `refreshFailed` only when applying a current snapshot or resetting the session. Read retry requests a snapshot through the existing function. Clear write feedback when resetting the session or starting a new explicit write. Derive `message` with the current read error taking precedence. / 在控制器拆分两类反馈并复用现有重试入口。
- [x] Run the focused tests, `just panel-tsx-test`, `just panel-tsx-bundle` and `just panel-tsx-web` with NSH 0.7.2 on `PATH`. / 运行定向和全量测试并验证两端构建。
- [x] Update the three reference entries with the recovery behavior and coverage, cross-check the staged diff, and commit on the isolated branch. / 校对三处参考文档并复核差异，提交隔离分支。
- [ ] Independent review. Three child review attempts timed out before returning findings. The parent reviewed the diff and verified the focused and full Panel tests, the type check, and both packages. / 三次子代理审阅都在返回意见前超时。主会话已复核差异，通过定向与全量 Panel 测试、类型检查和两端构建。
