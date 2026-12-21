# 首次 AI 接入实施与验收计划

以[最终设计](../specs/2026-12-21-first-ai-wizard-design.md)为准。所有验证都在隔离工作树中进行，真实启动使用独立的 `ALEPH_HOME`。

| 范围 | 实施入口 | 验收条件 |
|---|---|---|
| 配置加载 | `src/config/load.rs`、`src/bin/aleph-server/commands/start/` | 复用配置读取，缺文件不写默认值，权限和解析错误保留原文件 |
| 本机握手 | `shared/protocol/src/system_hello.rs`、`shared/client/src/connection.rs`、`desktop/nsh-shell/src/panel_host.rs` | 只在本机缺文件时传递首次状态，既有配置不增加往返 |
| 分流与引导 | `interfaces/panel/App.tsx`、`interfaces/panel/shell/FirstAIWizard.tsx` | 向导期间没有 Panel 业务请求，失败和退出均不能跳过验证 |
| 发现与验证 | `src/providers/local_discovery.rs`、`src/providers/probe.rs` | 两个本机服务并行、有超时和响应上限，测试工具不执行，纯文本回复需要确认 |
| 保存 | `src/gateway/handlers/wizard/first_ai.rs`、`src/config/save.rs` | 复核权限，失败回滚，配置不含密钥，不覆盖并发出现的文件 |
| 聊天 | `interfaces/panel/shell/Shell.tsx`、`interfaces/panel/modules/Chat.tsx` | 主动发送第一句，保留日常故障修复入口 |

## 验证分片

- `cargo test --locked -p aleph-protocol --lib system_hello`
- `cargo test --locked -p alephcore --lib -- first_ai_ desktop_defers_default_write system_hello`
- `nsh test interfaces/panel --filter firstAI`
- 在 Windows、macOS、Linux 分别用本机 NSH 宿主验证退出重进、手动删除、损坏配置、接通并重启。用已有配置比较基线和改动版本从启动到 Panel 可操作的时间。记录预热次数、样本数、中位数和异常值。配置读取微基准单独报告。
