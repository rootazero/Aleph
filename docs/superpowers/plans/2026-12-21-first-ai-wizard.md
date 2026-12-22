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
- `cargo test --locked -p alephcore --lib -- first_ai_ desktop_defers_default_write only_not_found_starts_setup system_hello`
- `cargo test --locked -p aleph-client --lib -- local_ipc_tests`
- `nsh test interfaces/panel --filter firstAI`

### Windows 验证记录

| 验证范围 | 结果 | 证据边界 |
| --- | --- | --- |
| NSH 首次接入 | 6 项通过 | 无窗口运行，模拟宿主和平台。覆盖已有配置跳过、发现与重试、密钥清除、仅聊天确认和用户主动发送首句。 |
| 本机 IPC | 2 项通过 | 真实 Windows 命名管道，检查首次握手状态和清除后的客户端状态。 |
| 模型发现和回复 | 3 项通过 | 独立编译生产逻辑，回环 HTTP 服务模拟模型列表，使用真实 `ProviderResponse` 检查工具调用、文本与无效回复。 |
| 配置分流和防覆盖 | 3 项通过 | 独立编译 `read_optional`、`load_effective`、`save_first_ai` 与对应测试。使用简化的配置类型和默认值依赖，文件操作与 TOML 解析使用真实实现。 |
| 运行进度 | 26 项通过 | `nsh test interfaces/panel --filter TeamsRunActivity`。首次对话期间，宿主可能拒绝超过 4 个普通请求的并发查询。仅对明确未派发的进度查询重试两次，切换会话或连接后停止。 |
| Windows 原生闭环 | 通过 | 真实 `aleph-server`、命名管道、NSH 原生窗口和临时用户目录。模型端使用回环流式测试服务。 |
| Core 测试程序 | Debian-test 12 项通过 | Windows 编译测试程序曾耗尽内存。Debian-test 成功生成完整测试程序，按上面的过滤条件运行 12 项，另有 22952 项未运行。 |

### Windows 原生复验

使用开发构建，设置 `CARGO_PROFILE_DEV_DEBUG=0`。执行 `cargo build --locked -j 1 --config profile.dev.package.alephcore.incremental=false --config profile.dev.package.alephcore.codegen-units=512 -p alephcore --bin aleph-server`。再执行 `nsh build interfaces/panel -o interfaces/panel/out-bundle` 和 `cargo build --locked -j 2 -p aleph-nsh-shell --features tsx-panel`。

在 `127.0.0.1:1234` 空闲时执行 `python qa/first_ai_desktop.py target/debug/aleph-server.exe --host target/debug/aleph-nsh-shell.exe`，可按实际构建目录替换两个路径。脚本用隔离目录和本地 LM Studio 协议测试服务，验证关闭后重进、仅聊天待确认时不落盘、工具响应、保存、重启后默认模型与凭据、删除重进、已有有效配置未设 AI、损坏文件保持原样。最近一轮五次启动到 IPC 握手耗时分别为 3555、3073、3123、3057、3267 ms，场景各异，不能据此推算 Panel 时延。

另外在 Windows 原生窗口中点击发现的模型，看到「AI 已接通」后点击「帮我设置 Aleph」，对话出现用户首句和测试服务回复 `OK`。重启直接进入 Panel。该检查验证消息收发，未验证真实模型的配置能力、在线密钥或浏览器登录。

### Linux 与 macOS 原生复验

两台主机均使用提交 `a95eb68437` 的产品代码、Rust 1.99.1 和 NSH 0.10.0。Unix 测试每次启动生成独立套接字路径，防止上次退出遗留的路径被当成就绪信号。两端 `nsh test interfaces/panel --filter firstAI` 各通过 6 项，`python3 qa/first_ai_desktop.py target/debug/aleph-server --host target/debug/aleph-nsh-shell` 均通过。模型端继续使用流式回环服务。

| 环境 | 原生窗口与交互 | 五次 IPC 就绪耗时（ms，按场景顺序） |
| --- | --- | --- |
| Debian-test，Linux x86_64 | 独立 Xvfb 和 D-Bus，1180 × 800。点击本机模型后进入接通页，点击引导首句收到 `OK` | 1080、568、616、638、657 |
| Mac-Mini-M4，macOS arm64 | CoreGraphics 按宿主进程确认 1180 × 800 的可见窗口，未接通时保持无配置。保存和重启通过 IPC 验证，未执行窗口点击 | 462、361、394、513、362 |

### 剩余性能验证

- 三平台用已有配置比较基线和改动版本从启动到 Panel 可操作的时间。记录预热次数、样本数、中位数和异常值。配置读取微基准单独报告。
