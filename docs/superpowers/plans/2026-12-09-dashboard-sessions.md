# Dashboard Sessions Implementation Plan / 仪表盘会话实现计划

> **For agentic workers:** Use superpowers:executing-plans to implement the steps in the requested worktree. Steps use checkbox syntax for tracking.

**Goal** · Move the ordinary and team conversation directory into Dashboard / 将普通会话与群聊目录迁入仪表盘。

**Architecture** · Remove the top-level Rust Panel declaration, add the shared Dashboard section, and reuse the Sessions component in a read-only directory mode. / 移除 Rust Panel 顶层声明，新增共享仪表盘子页，并复用 Sessions 组件的只读模式。

**Tech stack** · NSH TSX, Rust Panel model, Web v1 hash routing.

**Spec** · [Design / 设计](../specs/2026-12-09-dashboard-sessions-design.md)

## Steps / 步骤

- [x] Route the wide menu, compact menu, programmatic entry points and old history bookmark to Dashboard section `sessions`. Preserve session and agent landing intents. / 接入宽窄屏菜单、现有导航及旧书签，保留会话和 Agent 定位。
- [x] In the reused Sessions component, fetch and show both groups on entry, share search, and use Chat for opening a row. Keep management controls on the Chat surface. / 复用会话组件加载并展示两组数据，共享搜索，通过对话打开条目，管理入口留在对话界面。
- [x] Verify saved-layout reconciliation, legacy and canonical Web paths, Dashboard navigation and loading/searching both groups. / 验证旧布局恢复、新旧 Web 路径、仪表盘导航及两类会话的加载与搜索。
