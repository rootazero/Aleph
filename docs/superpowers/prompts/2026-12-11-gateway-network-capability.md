# 下一轮 Prompt / Next-session prompt

把本文件正文作为新会话任务。 / Use the body of this file as the next session's task.

---

## 中文

从合入 Desktop IPC 独立启动后的 `main` 开始，将 **Gateway 网络接入**收敛成由 Rust Core 管理、用户可开启和关闭的 Capability。开始前用自己的话重述目标，确认 `7f7ae21a13` 和 `0812ffc73a` 已在当前基线的历史中，并从最新 `main` 在仓库 `.worktrees/` 下建立独立实现分支。现有实现已经让 macOS/Linux 原生 Local 走独立 Desktop IPC，同一个 Core 可显式提供网络接入。下一轮要让用户可以管理网络接入的持久配置，并看到当前生效状态。

先阅读两份研究、实施计划和现行 Reference，追踪真实源码，按仓库红线解决冲突。区分 `Gateway` 目录里的 Core 控制面和 HTTP/WebSocket 网络接入。让 Gateway 的网络边界通过既有 Capability 设置和生产来源暴露，复用单 Core、`RpcExecutor`、`ChannelRegistry`、私有 IPC、授权、配置写入与 `capabilities.settings.list/set`。用当前规范、代码路径和一个真实启动夹具确认计划里的 ID、持久字段、状态投影及入口兼容矩阵，然后审阅重大设计决策。保留对旧配置、显式命令、Windows 发行门槛及既有网络鉴权的兼容。用共享 NSH 设置完成开关，关闭后仍可经受信本机入口重新开启。现有 CLI 走网络，先验证本机复用路径，再决定 CLI 的首批交付范围。

首批交付持久化开关和明确的待重启回执。分别验证保存意图和实际端口状态。关闭后原生聊天、会话与后台任务仍可通过 Core/IPC 继续使用，Web、Remote、入站 Webhook 以及依赖网络的入口按实际绑定状态公开。保持社会化通道自己的配置与运行边界。用真实进程覆盖关→启动→开→启动、故障恢复、端口冲突、授权、过期 revision、重复请求、会话恢复和双监听兼容。热切换另作子设计，先证明独立监听所有权、排空、发现撤销、远端回执及本机恢复，再决定实施。

执行前后对照，用相同配置和已知基线跑真实进程。表格报告启动、首握手、IPC 往返、监听表、功能回归和代码增删。修改参考文档与 `FEATURE_LOCATOR.md`，把新不变量写入类型和可执行测试，分批提交。最终交付提交、复现命令、原始证据路径、基线既有失败和未验平台。回复用中文，代码注释用英文，文档中英双语。

## English

Start from `main` with standalone Desktop IPC merged. Make **Gateway network access** a Core-managed Capability that an operator can enable and disable. Before editing, restate the objective, verify that `7f7ae21a13` and `0812ffc73a` are ancestors of the checkout, and create an isolated worktree under `.worktrees/` from current `main`. Native Local already starts through Desktop IPC on macOS and Linux. The same Core can explicitly provide network access. This iteration makes that access operator-configurable and observable.

Read the two research documents, implementation plan, and current Reference. Trace the actual code and apply the repository redlines. Distinguish the Core control plane under the `Gateway` directory from HTTP/WebSocket ingress. Expose the network boundary through the existing capability settings and production source. Reuse one Core, `RpcExecutor`, `ChannelRegistry`, private IPC, authorization, configuration persistence, and `capabilities.settings.list/set`. Validate the proposed ID, persisted field, status projection, and startup matrix against the current contract and a real process fixture. Review significant design decisions before implementation. Preserve existing config and command compatibility, Windows release gating, and network authentication. Wire the switch through shared NSH Settings and keep a trusted local recovery path when networking is off. The current CLI connects over the network. Verify whether it can reuse an existing local path before committing to CLI support in the first batch.

Ship persisted intent and an explicit pending-restart receipt first. Verify saved intent and actual port state separately. With networking off, native chat, sessions, and background tasks remain available through Core and IPC. Web, Remote, inbound webhooks and network-dependent actions follow actual listener availability. Existing channel owners retain their configuration and lifecycle. Exercise disable → start → enable → start, recovery, bind conflicts, authorization, stale revisions, duplicate requests, session recovery, and dual-mode compatibility with real processes. Design live switching separately and first prove independent listener ownership, drain behavior, discovery withdrawal, remote receipt delivery, and local recovery.

Compare identical baseline and candidate workloads with real processes. Tabulate startup, first hello, IPC round trips, listeners, regression checks, and code delta. Update `FEATURE_LOCATOR.md` and applicable references, encode invariants in types and executable tests, and commit in increments. Deliver commit IDs, exact reproduction commands, raw evidence paths, inherited failures, and unverified platforms. Respond in Chinese, comment code in English, and write bilingual documentation.

[实施计划 / Implementation plan](../plans/2026-12-11-gateway-network-capability.md) · [模块化研究 / Modularization research](../../research/aleph_modularization_plan.md) · [Capability 研究 / Capability research](../../research/Everything-externally-composable-is-a-Capability.md) · [能力设置 / Capability settings](../../reference/CAPABILITY_SETTINGS.md) · [架构红线 / Architecture redlines](../../reference/REDLINES.md) · [上轮实测 / Prior verification](../runs/2026-12-11-standalone-desktop-ipc.md)
