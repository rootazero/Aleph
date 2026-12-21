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

## Windows 启动测量记录

在同一 NSH headless 进程中，用 Windows 平台参数、900 × 768 窗口和模拟网关打开已保存的 Dashboard，等待 Settings 控件出现。基线来自 `4169b52262`。每轮交替两版的执行顺序，各运行 18 次，去掉各自前 3 次预热。36 次均到达目标控件。下表保留了预热后所有慢样本。

| 版本 | 样本 | 中位数 | 均值 | 样本标准差 | 超过 150 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 基线 | 15 | 97 ms | 114.87 ms | 48.36 ms | 3（20%） |
| 原生分流 | 15 | 93 ms | 115.07 ms | 49.66 ms | 3（20%） |

中位数下降 4.1%，均值增加 0.2%，差异小于运行波动。这个场景未显示明显增减。测量不含启动宿主、加载 Core 和建立真实 IPC 连接，不能据此推断整机冷启动耗时。

配置读取用 `rustc -O` 编译独立探针，`hyperfine -N --warmup 3 --runs 15` 测量，每个样本执行 2,000 次，已有文件为 830 字节。下表按批次时间折算单次中位数。变异系数为标准差除以均值。

| 操作 | 单次中位数 | 变异系数 |
| --- | ---: | ---: |
| 两次存在检查再读取 | 795.45 µs | 85.8% |
| 再加一次存在检查 | 945.77 µs | 13.4% |
| 直接读取 | 393.65 µs | 32.1% |
| 直接读取缺失文件 | 141.54 µs | 38.6% |

已有文件直接读取的中位数比原路径低 50.5%。样本波动较大，微基准只用于判断是否值得增加文件检查。实现直接处理读取结果，握手沿用已有请求。

## 验证分片

- `cargo test --locked -p aleph-protocol --lib system_hello`
- `cargo test --locked -p alephcore --lib -- first_ai_ desktop_defers_default_write system_hello`
- `nsh test interfaces/panel --filter firstAI`
- 在 Windows、macOS、Linux 分别用本机 NSH 宿主验证退出重进、手动删除、损坏配置、接通并重启。用已有配置比较基线和改动版本从启动到 Panel 可操作的时间。记录预热次数、样本数、中位数和异常值。配置读取微基准单独报告。
