# 启动版验证 / Startup measurements

本目录以本地 `9b4680d629501444657f6cbc3a170be1f0bda725` 为对照。历史、未修改程序和故障注入结果分别记录。失败实验保留，单次通过不抵消另一次失败。时间戳只能在同一时钟域内相减。 / The control is the local commit above. Historical, unmodified and injected trials are separate. Keep failed attempts even when a repeat passes. Subtract timestamps only within the same clock domain.

| 证据 / Evidence | 范围 / Scope |
|---|---|
| [Auto](auto-gap.md) · [72](auto-20ca8daccfef.json) | 34 条有 Core 内部时序，其余使用边界时间。旧公告缺失的桥接区间无法追溯。 / 34 have internal Core spans. The rest use boundary times. The original announcement lacks a recoverable bridge interval. |
| [Shell](shell-gap.md) · [原版 / original](batch5-shell.json) · [自由运行 / live](free1-shell.json) · [冻结 / frozen](frozen1-shell.json) · [时序 / spans](shell-spans-livea-icea-iceb-liveb-livec.json) | 首次挂起、实际审批和最终回收是不同事件。冻结仅用于因果对照。 / First suspension, actual approval and final reap are distinct. Freezing is a causal control only. |
| [Rust](rust-gap.md) · [Windows](windows-focus.jsonl) · [Debian](rust-startup.md) · [复测 / trials](debian-focus.jsonl) | Windows 聚焦程序 `8c4dc04ba8d73a6023811613e551f3cb1f25e8d2ab74c78b976aac2e62fa8929`，31 项单独运行，29 失败，两个项目技能用例通过，另有四组。未计作全量。 / 29 of 31 Windows singletons failed. Both project skill tests passed. Four more runs tested groups. This focused binary does not establish full coverage. |
| [Windows Web](windows-web.jsonl) · [重复 / repeat](windows-web-repeat.jsonl) · [Debian IPC](debian-ipc.jsonl) · [工具 / tools](schema-delta.json) | 固定 32 条脚本输入，初次两平台模式与工具名一致。重复组保留一次握手超时及一次系统提示摘要差异。 / On the first scripted pass, modes and tool names matched across 32 inputs. The repeat retains a handshake timeout and a system prompt digest difference. |

`archive-windows.json`、`windows.inventory.json`、`debian.inventory.json` 记录历史清单。原始计时、退出码和失败名保留，用户目录经过替换，未发布模型正文和命令行。 / The three inventory files describe historical runs. Timings, exit codes and failing names are preserved. Home paths are masked and model bodies and invocation commands are omitted.
