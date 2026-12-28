# Core 构建资源验证 Implementation Plan

> **For agentic workers:** 使用 superpowers:executing-plans 按项执行并记录结果。

**Goal** 在固定资源上限内分别验证全量测试和 release 服务，保留可复核的失败证据。

**Architecture** 在 macOS 由独立进程采样、执行准入与清理。构建脚本只管理树内依赖、命令和结果。产品授权、预算与发布配置冻结。

**Tech Stack** Rust 1.101.0、Python 3、macOS、Graphify 0.9.121。

**Spec** [既定长历史方案](../specs/2026-12-26-harness-long-history-design.md) 和主仓本地 `.superpowers/verification/next-core-build-2026-12-27/PROMPT.md`。

## Global Constraints

- 基线 `4b3b9c7fce`，默认功能，锁文件不变。图谱单进程无 AI。测试、计时、编译和 UI 互斥。禁用增量、缓存包装器和调试信息，Cargo 单任务。
- Mac 压力等级须为 1。启动可用比例至少 60%，交换至多 5300 MiB，无外部构建。运行每秒采样，可用低于 35%、交换增加超过 128 MiB 或超过 5350 MiB、进程组 RSS 超过 10 GiB 即停。
- 只在已授权环境操作。保留工作树，禁止合并发布。只记录合成数据，不归档身份、密钥及正文。

## Review Focus

1. 绝对和相对交换限制取较严者，等号允许。
2. 采样失败须停止，不能把未知当零。
3. 孙进程脱组须停止并回收，不能误杀其他任务。
4. 主进程先退出时仍要检查留存进程。
5. 已有证据禁止覆盖，外部编译不可打断。

## 执行

- [x] 用 `qa/harness/test_build_guard.py` 验证上述边界，记录现有守护缺口。实现 `qa/harness/build_guard.py` 后运行 `python3 -B -m unittest discover -s qa/harness -p test_build_guard.py -v`，补真实进程实验，独立复核后提交。
- [ ] 校验归档和可用构建来源，在独立树运行单变量小样本。确认收益后才尝试受保护构建，记录每进程峰值、阶段与退出原因。分别核对完整清单和 release 程序来源。
- [ ] 按[实验手册](../../../qa/harness/README.md)检查新基线、消融和双端。无匹配构建时继续独立回归，保留缺对原因。更新报告、定位表与参考资料，复核差异、预合并及摘要后单独提交。
