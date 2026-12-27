# Core 全库失败与测试隔离实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal**　验证同一冻结提交的完整 Core、对应平台清单及同配置 release 程序，之后才恢复方案 B。

**Architecture**　保留 Rust Core、Capability、预算和审批路径。只改变能独立复现的测试输入。各类故障分提交，旧版本、跨平台记录和当前结果分开。

**Tech Stack**　Rust/Cargo 1.101.0、Python 3、GitHub Actions 只读日志。

**Spec**　[长历史方案](../specs/2026-12-26-harness-long-history-design.md)、[构建条件](../../../qa/harness/README.md)、[上轮计划](2026-12-27-core-build-resources.md)。

## 全局约束

从 a5430e4fe6 开始。先运行守护自测，重任务串行，遵守手册的所有阈值。Linux 额外要求 MemoryMax=10G、MemorySwapMax=0、全机 PSI some/full avg10 均为零。保留 32 MiB 测试栈、1024 个属性测试样本，不提高超时，不放宽拒写和归属检查。需改变产品语义时停止该项并提交证据供决策。

## 审查重点与执行

[本轮报告](../../../qa/harness/RESULTS-2026-12-27-core-test-reliability.md)区分旧程序对照与新提交的验证范围。Windows 测试夹具在 macOS 复测，Windows 实机仍待复核。

1. [x] 日志写端发现失败会抢在指标采样之前。对 `qa/harness/test_build_guard.py` 注入写端超时，先确认原用例未到达 lost sample。分别验证两种失败的原因、退出码 75 和真实子进程退出。保留真实写端与脱组测试。运行 `python3 -B -m unittest discover -s qa/harness -p test_build_guard.py -v`，单独提交。
2. [x] Windows 同一时钟刻度会让模拟请求耗时为零。在 `qa/sandbox/test_gateway_shell_interaction.py` 用固定时钟复现，再给发送和接收提供两个已知读数，断言精确差及重置。运行 `python3 -B -m unittest discover -s qa/sandbox -p 'test*shell_interaction.py' -v`。只提交夹具，保留真实测量拒绝零值。
3. [x] 作业可能含多次 libtest、分块字节序标记和截断。按作业、平台和源码拆分，核对唯一记录数、汇总、忽略及失败。仅给完整 Core 日志运行 `scripts/check_core_regressions.py`。
4. [ ] 分别追查配置初始化、投影线程、预览监听与取消栈。用隔离程序对比空配置与预置、单例与组合、串行与并发。区分所有权和 HTTP，区分栈帧与 future 构造、轮询。无同条件复测时保留失败，禁止推测性修补。
5. [ ] 排除程序来源不明、构建压力与跨提交混用。按手册验证全库、清单、release 套件，再跑两批同机配对、语义差分、回归和真实双端。归档首次失败、命令与摘要，审查差异和预合并结果。
