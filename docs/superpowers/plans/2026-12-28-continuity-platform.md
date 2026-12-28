# 工作连续性平台复验实施计划

> 使用 superpowers:subagent-driven-development 分项执行，沿用 A 方式。各项独立实施、规格审阅、质量审阅，最后做全分支审阅。

**目标** 在同一检出上重验中断恢复，避免测试阻塞和缺失外部记录的报告误过发布门禁。
**依据** [已批准设计](../specs/2026-12-22-work-continuity-recovery-design.md)第八节与[原计划 T17](2026-12-22-work-continuity-recovery.md#t17-固定跨端整机与性能验收)。
**架构与工具** 保持 Rust Core、Desktop IPC 和 Gateway 契约。Rust 测试子进程传送故障点，Python 标准库观察、复核。CI 与本机使用同一入口。

## Global Constraints

仅在本轮工作树修改。隔离 HOME、ALEPH_HOME、端口与服务。临时输出在 target/qa，证据在本树 .superpowers/verification/2026-12-28-continuity-platform。禁止强关机器和外发数据。编译、图谱按守护准入。复用主线同提交产物须核查路径，区分实测与未重编的覆盖缺口。每项保留失败输入、复测记录和提交。禁止减少用例、弱化 FULL 或把进程终止当作断电。

## Review Focus

重点核查故障点的精确匹配、独立观察和可核查的日志来源。合成输入只用于测试校验器，来源真实性仍须人工复核。

### Task 1: 故障注入的单线程复现

- [ ] 核对 tests/work_continuity.rs 和 qa/work_continuity/probe.py。以 RUST_TEST_THREADS=1 重现 artifact_cleanup_does_not_require_an_unused_store 阻塞，限时回收本次进程。两种线程数对照原始标记。
- [ ] 给相关子进程增加最小回归。隔离测试框架前缀，精确匹配故障标记，避免同模式遗漏。用相同输入复验，单列未能重编的范围，按路径提交。

### Task 2: 外部证据采集与复核

- [ ] 对 qa/work_continuity/acceptance.py 的 --release 先用缺失日志的 32 组合成负例确认误通过，新增独立测试。补齐重复、缺项、错误平台、伪造自报、较弱同步、证据丢失。保留原 17 项检查。
- [ ] 在 qa/work_continuity/ 下复用现有字段，提供从外部观察者分阶段记录、复核的脚本。逐项核对提交、机器、种子、故障点、确认、效果、回执、重启读回、拒绝原因与越权计数。限制读取到报告包内。保留三平台及单平台入口，缺报告继续失败。
- [ ] 在 .github/workflows/aleph-core-ci.yml 运行新回归并绑定本次提交。用临时日志做 CLI 正反测试，保留人工验源要求，按路径提交。

### Task 3: 复测与文档

- [ ] 按 T17 复测可用的客户端、进程矩阵和基线，记录条件、真实跳过和限制。没有可靠对照时不改性能关键代码。
- [ ] 校对 docs/reference/WORK_CONTINUITY.md、docs/reference/FEATURE_LOCATOR.md 和 docs/reference/GATEWAY.md 的相关入口、证据格式和保证范围。核对链接、命令与 CI，按路径提交。
