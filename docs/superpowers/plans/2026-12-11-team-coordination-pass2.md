# Team Coordination Pass 2 Implementation Plan / 团队协作第二轮实施计划

> **For agentic workers:** Use the steps below to reproduce, implement, and rerun each change. / 按下列步骤逐项复现、实施和复测。

**Goal / 目标。** Preserve the Teams, Capability Group, and Persona contracts from the first pass while fixing stale dispatcher writes and coordination metadata lost updates. / 延续第一轮的 Teams、Capability Group 和 Persona 契约，修复调度器陈旧写入和协调任务 metadata 丢失。

**Approach / 方案。** Apply edits to the current row inside the existing SQLite store. Make dispatcher outcomes conditional on the selected task state. The alternative of a new durable attempt identity would also coordinate cleanup and review across successors, and would require a separate migration of the run protocol. / 在现有 SQLite 存储内对当前行应用编辑，并以选中任务的状态为调度结算前提。新增持久尝试身份还能协调继任运行的清理和评审，代价是另行迁移运行协议。

- [x] Reproduce lost metadata and stale completion in two connections to one database. / 用同一数据库的两个连接复现 metadata 丢失和陈旧结算。
- [x] Type metadata edits and route both public writers through the store transaction. / 为 metadata 编辑建模，将两个公开写入入口接入存储事务。
- [x] Make dispatcher state changes conditional, with a storage regression that checks rejected writes emit no events. / 对调度器状态变更增加前置条件，在存储回归中检查拒绝的写入不产生事件。
- [x] Run the same fixtures on baseline and candidate, measure successful operations, and record limitations in the run report. / 用同一夹具对照两侧、测量成功操作，并在验收报告中列明边界。
- [x] Update the Feature Locator and reference pages, and validate live links and route commands. / 更新 Feature Locator 与 reference，校验链接和验证命令。

See the run report for the native Core test and dispatcher artifact verification status. / Core 原生测试与调度器产物验证状态见验收报告。 [Run report](../runs/2026-12-11-team-coordination-pass2.md)
