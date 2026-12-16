# 思考档位和双端动作验收记录

2026 年 12 月 16 日，`codex/thinking-level`。目标是让 Panel、TUI 用同一组动作控制实际请求，并在 Desktop IPC 和 Gateway 上验证授权、持久化与兼容行为。[操作和协议参考](../../reference/THINKING_LEVELS.md)。

## 环境与复现

本机 macOS arm64，14 个逻辑核，Rust 1.99.1、Python 3.14.2、NSH 0.8.0、just 1.59.0。服务端使用默认 `dev` 配置，客户端测试另用 `CARGO_PROFILE_TEST_DEBUG=0`。需要 `nsh`、Node、tmux、Rust 工具链和 Python `websockets`。完整动作检查会离线编译 Rust 接收测试，需预先装好依赖。服务使用独立临时身份、目录和回环模拟供应商。macOS 通过 `sandbox-exec` 限制外连。未调用付费端点。

本机原始证据在 `graphify-out/thinking.42LuYm7r/`，下文记为 `RUN`。任务 7 的输出在 `t7/`，以 `7cb2f28398` 为起点的终审修复证据在 `final-fix/`。该目录由 Git 忽略。基线 `baseline-server` 由任务 1 前的 `dc1fe6deac` 源码归档构建，与 `729baee384` 仅相差计划文档。`baseline.tar` 与 `git archive 729baee384 interfaces/panel interfaces/tui shared/protocol` 逐字节相同。`qa/chat_action_baseline.json` 来自该归档，含 32 个本地词、5 个别名和 4 个 Shell 动作。完整检查无需查找本机旧输出。

在仓库根目录按下列命令复跑。`BASE` 指向上面的只读服务副本。另机需要从对应源码用同一命令构建基线。每次使用新输出目录，测量期间停止本工作树的其他测试。

```sh
mkdir -p graphify-out
BASE="$PWD/graphify-out/thinking.42LuYm7r/baseline-server"
OUT=$(mktemp -d "$PWD/graphify-out/verify.XXXXXXXX")
export CARGO_BUILD_JOBS=5
cargo build -p alephcore --bin aleph-server
TARGET=$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
cp "$TARGET/debug/aleph-server" "$OUT/server"
SERVER="$OUT/server"
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_TARGET_DIR="$OUT/targets"
just panel-tsx-test
python3 qa/chat_action_parity.py --self-test
just test-chat-actions "$SERVER" "$OUT/after"
python3 qa/thinking_dual.py "$SERVER" "$OUT/dual"
cargo fmt --all -- --check
git diff --check 729baee384
python3 qa/thinking_benchmark.py "$BASE" "$SERVER" "$OUT/bench"
```

`just check-wiring` 先运行 `just check-chat-actions` 的三个目录负例。`just test-e2e` 使用已构建的服务调用 `just test-chat-actions`，再运行原有设置页场景。本轮单独执行完整动作入口，未把设置页场景计入通过项。任务 7 的动作夹具曾写入 `interfaces/panel/`。终审修复将测试文件和带跟踪的模块副本放进 `interfaces/ActionProbe…/` 临时目录，负例另用 `interfaces/BrokenChat…/`，宿主仍指向 `interfaces/panel/`。本次完整动作回放与 `just panel-tsx-test` 保持串行。

## 分阶段证据

以下数字来自各任务结束时的测试和复审，同一测试可能重复出现。各阶段日志保留在 `RUN`、`graphify-out/t3-fix3/` 或 `.superpowers/sdd/2026-12-16-thinking-level-sdd/` 对应报告列出的本机路径。

| 阶段 | 通过项与边界 |
|---|---|
| 1 `1869a07794` | 七档、旧 `max`、数字别名及旧词表。`aleph-slot-api` 401 通过、2 忽略，Core `thinking` 70 通过，工作流编译 32 通过。 |
| 2 `8b620be1e9` | 端点、无效映射和关闭约束。请求矩阵从 6 失败改为 15 通过。供应商回归 1745 通过、2 忽略。验证本地构造的请求。 |
| 3 `b47a068486` | 两后端、版本、恢复、旧行标题与隐藏字段。最终两组 271 和 175 通过，见 `graphify-out/t3-fix3/{final,extra}`。 |
| 4 `48cba5f7a8` | 资源授权、并发写入及同名跨端点变更。18 项专项、248 项相关检查通过，3 项竞争测试重复 30 轮通过。 |
| 5 `ae90b14b4a` | 复审修复后选择器专项 Panel 16、TUI 10 通过。真实 macOS 1100×810 与 Chrome 390×810 各一次，使用独立生产选择器与内存 SDK。完整聊天为无头测试。隔离 tmux 连接真实 TUI，认证桥注入的刷新事件只能证明消费路径。 |
| 6 `f9111b68aa` | TUI 709 加 8 通过、2 忽略，共享协议 487 通过、2 忽略。上轮 Panel 857 项通过后类型检查失败，随后只改了类型声明。配对 Web 专项 `web_socket_requires_hello_and_keeps_member_scope` 通过，见 `r2/parent-chrome.log`。 |

## 任务 7 回放

三种负例依次产生 `缺失动作`、`同键冲突`、`插件残留`。其中插件在两端都残留，同键用 `mod+h` 和 `ctrl+h` 的归一化结果。移除负例后通过。最初 `--self-test` 因缺少位置参数退出 2，见 `t7/red.log`。记录在 `t7/self-test.log`、`t7/gate.log` 和 `t7/after/`。

单独运行 `just panel-tsx-test` 退出 0。857 项通过，`nsh check interfaces/panel` 通过，Web 宿主 57 项通过，详见 `t7/panel-alone.log`。首次并行时 857 项也通过，但 `nsh check` 扫描到动作回放生成的临时 `ActionFixture`，其额外 `aleph.disconnect` 属性触发 `TS2353`。见 `t7/panel.log`。串行复跑前确认临时文件已经清理。

`just test-chat-actions` 退出 0。TUI 动作 25 项、Panel 动作 49 项、Panel 分派 296 项和生产接收测试 1 项通过。两端授权目录均有 252 项。记录按名称分派的动态命令 214 个、每端生产解析到的工具目标 209 个、本地名称 36 个、键盘事件 16 项。数字按各层分别计数。`t7/after/negative.log` 中，额外绑定、错误目标、别名撤销和漏分派等变异均被拒绝。`negative-shell.log` 的三次断言失败是注入损坏夹具的预期结果。`effects.json` 记录记忆设置跨通道读回，以及成员写会话、刷新模型和申请查看授权时的拒绝。

`qa/thinking_dual.py` 退出 0。`t7/dual/requests.jsonl` 有 13 条带工具的模拟请求。`t7/dual/proof.json` 记录同一主体共享默认、不同主体隔离、拒绝陈旧写、双通道并发、关闭网络后的 IPC 请求、重启读回 `high`。两次模拟主路 503，首路分别发送 `high` 和省略推理字段，回退均按原始 `high` 发出 Claude 预算 15360。覆盖 Chat Completions、Responses、Claude 自适应及预算、Gemini 档位及预算。

## 任务 7 默认值读取

基线 `turn_thinking.rs` 经 `engine.rs` 的 `session_preference` 取一次会话元数据。候选在 `read_thinking_intent` 读取同一份元数据，再按主体调用 `thinking_default`。两后端都调用 `Cache::level`，在读锁内查内存表。启动时才加载文件或偏好表，写入时同步持久化和缓存。见 `t7/default-read.txt` 和[偏好存储](../../../src/gateway/session_store/thinking.rs)。

用 `PYTHONPATH=qa python3 -B "$RUN/t7/cache.py" "$SERVER" "$OUT/cache-file"` 验证默认文件后端。保存 `high` 后，将临时偏好文件访问时间重置为 `1000000000000000000` 纳秒。直接读取和重启使它变化，新会话查询与真实模拟请求后保持原值。临时移开偏好文件，下一次模拟请求仍发出 `high`。`cache-sqlite.py` 同样运行，显式选择 SQLite，在临时库内改名偏好表，新会话与模拟请求仍得到 `high`，恢复表并重启后读回 `high`。见 `t7/cache-file.log`、`t7/cache-sqlite.log`。最初把默认后端当成 SQLite，`t7/cache.log` 报表不存在，改为按实际后端分别验证。证据针对默认值读取，不排除原有会话、消息、日志等磁盘访问。

## 任务 7 性能方法

两份服务在同一机器上独立启动，使用文件后端、长期连接、单客户端串行请求。`t7/fingerprints.json` 的 Cargo 配置、编译器、默认功能、目标与 `rustflags` 一致，`profile` 均为 `14708038009795334320`。`t7/sha256` 记录基线 `e33b2175…` 和候选 `c981294b…` 与各自编译产物的核对。原先工作目录的调试二进制配置不同，已重建并在测试前单独复制。候选源码起点为 `f9111b68aa`，调整模块声明顺序后重建所得哈希相同。

基线 IPC 未挂载 `session.create`，见 `t7/probe.log`。两版统一通过无会话键的 `chat.send` 创建会话。预试的基线在第 8 次预热时因 `chat.history` 轮询触发 `-32002`，同期另一个项目集中编译。此后只在两版隔离夹具内将每窗口 `rpc_default` 和 `rpc_heavy` 额度分别设为 50000 和 500。两通道共用进程试跑时，切回 IPC 后两版各有 80 个请求报管道断开，连带各有 800 条读取缺少有效会话，未计入正式结果。见 `t7/bench/`、`t7/bench-final/`。正式测量按通道分别启动独立的一对基线和候选服务，Gateway 配对前关闭初始化用的 IPC 连接。任一块无成功请求时停止，避免把缺少样本的读取算成服务失败。每版每通道分别预热 50 次请求与 50 次读取。随后分五块交替，每块 20 个新会话请求和 200 次最近完成会话的 `chat.history`。请求计时从发送到读回对应运行的模拟答复，含 5 毫秒轮询、服务处理和本地请求记录。逐次核对唯一工具请求、消息标记和推理参数。读取核对会话键和回复所属运行。使用 `perf_counter_ns`，表中为成功样本中位数和按最近秩计算的 P95。`t7/bench-verified/samples.jsonl` 中负索引是预热，两个版本的请求体分别在 `t7/bench-verified/{ipc,gateway}/{baseline,candidate}/requests.jsonl`。

## 任务 7 实测结果

每行是每版的正式样本数，时间单位为毫秒。两版预热和正式样本均无失败。每组请求连同预热核对了 150 个不同的运行编号，基线省略 `reasoning_effort`，候选发出 `medium`。

| 通道与操作 | 每版样本 | 基线失败 | 候选失败 | 基线中位数 | 候选中位数 | 基线 P95 | 候选 P95 |
|---|---:|---:|---:|---:|---:|---:|---:|
| IPC 读取 | 1000 | 0 | 0 | 0.520 | 0.536 | 0.775 | 0.794 |
| IPC 请求 | 100 | 0 | 0 | 92.448 | 93.959 | 102.933 | 102.363 |
| Gateway 读取 | 1000 | 0 | 0 | 0.689 | 0.708 | 0.818 | 1.197 |
| Gateway 请求 | 100 | 0 | 0 | 92.697 | 92.949 | 100.204 | 105.283 |

`t7/bench-verified.log` 记录五块的中位数。两通道读取中位数分别增加 0.016 和 0.019 毫秒。Gateway 读取 P95 增加 0.379 毫秒，上一轮 `t7/bench-isolated.log` 为 1.239 降至 1.207 毫秒。两轮都保留 4800 条样本，后一次补上整块失败的处理。计时与本工作树的测试、编译串行，机器仍有其他服务活动，见 `t7/load-verified-*.log`。固定顺序、文件后端、轮询间隔和开发构建均会影响数值。两轮不足以判定稳定的尾延迟变化，也不能推断发布版性能。

## 任务 7 通用检查

- `git diff --check 729baee384` 与三个变更脚本的 `ruff check` 通过。两篇新增文档的 10 个相对链接均可解析。
- 基线 `cargo fmt --all -- --check` 通过。候选首次仅报 `shared/protocol/src/lib.rs` 的 `chat_actions` 模块顺序，调整后通过。见 `t7/fmt{,-base,-final}.log`。
- `just check-wiring` 在两版均止于 `check-config-wiring` 的 `ComputerUseConfig`、`PermissionMatch`、`ResourceLimitConfig`。后续检查未由该命令执行。见 `t7/wiring-{base,final}.log`。
- 单独执行 `just check-doc-wiring`，先纠正了模型目录对 `xhigh`、`max` 与自适应关闭选项的旧说明。复跑两版均报 663 个错误和 24 个提示，逐条比较含重复次数完全相同。基线用临时 Git 索引、完整文档及同名 `target/`、`graphify-out/` 顶层目录，避免审计器按目录是否存在跳过路径。见 `t7/docs-base-final.log`、`t7/docs-corrected.log` 和 `t7/docs-delta.txt`。

## 终审修复与独立回放

以下路径相对 `RUN/final-fix/`。每个操作有同名前缀的 `.command`、`.log` 和 `.exit` 文件，早期失败保留。旧任务的计数不与本节相加。

- Core `e7dde83485`。`core-red.log` 复现旧行增加一层后仍然提交、Gemini 型号截断原因缺失。`core-green.log` 记录 259 项通过，`core-extra.log` 记录同一测试产物的模型目录、转发和会话等 147 项通过，范围有重叠。隔离 SQLite 用总深度 126 和 127 的旧行，验证成功归档、超限拒写、关闭重开、后续修改、旧 `max` 读为 `high`、隐藏模型绑定不生效、损坏数据不会被覆盖。普通补丁不能改写归档键。
- TUI `04f8c31330`。`tui-final.log` 记录 713 加 8 项通过，2 项忽略。测试向真实终端渲染器输入工具开始、中间进度和结束结果，检查四档画面及改绑键展开、折叠。另测已结束的只读工具组、降档列表与重试。重试必须核对本次客户端已接受的无附件请求与最新历史。
- `server.log` 和 `fingerprints2.log` 对应默认开发构建 `21d13df1…`，与任务 7 基线 `e33b2175…` 的编译器、配置、功能、目标及编译参数一致。`dual.log`、`dual/proof.json` 和 `dual/requests.jsonl` 记录 13 次本地模拟请求，覆盖双通道、离线 IPC、身份隔离、陈旧写拒绝、重启、两路故障转移和实际预算字段。

- Panel `7e28a9731e`。`panel-suite.log` 记录 869 项、类型检查与 57 项 Web 宿主测试通过。历史省略附件字段时，有附件和重连未知均不截断、不重发。已接受的纯文字可以重试，五种不匹配被拒绝。另覆盖停止失败保留命令、降档标识、选择器首尾、宽屏差异布局。四档工具流验证开始、工作中、结束、结果与改绑后的实际显示。Panel 使用授权进度标记，不显示原始进度载荷。
- 完整动作回放 `parity.log` 在 Panel 全套结束后启动，退出 0。`after/` 下的 TUI 动作 28 项、Panel 动作 61 项、Panel 分派 308 项与生产接收 1 项通过。两端授权目录 252 项、动态名称 214 个、每端工具目标 209 个、本地按键事件 16 项。负例在进入该步骤前另移出扫描目录，见 `a6c34843e9`。`after/negative-shell.log` 和 `after/negative-chat.log` 的 3 项与 6 项失败均是注入错误后预期的断言结果。临时目录已清理。
- `cache-file.log` 与 `cache-sqlite.log` 重跑任务 7 的本地探针。移开偏好文件或改名偏好表后，新会话仍向模拟端发出 `high`。`final-checks.log` 记录格式、差异、两份夹具的 Ruff 和动作自测通过。

### 终审计时

继续使用任务 7 的开发构建与五块交替口径。首次 `bench.log` 开始时另一个项目正在编译，见 `load-during.log`。共 4800 条记录，含预热，失败 0。按 IPC 请求、IPC 读取、Gateway 请求、Gateway 读取顺序，基线与候选中位数分别为 128.409 与 123.394、2.263 与 2.279、128.686 与 129.291、2.773 与 2.750 毫秒。P95 及五块中位数范围见 `verify-bench.log`。

编译进程退出后复测，`bench-repeat.log` 与 `load-repeat.log` 仍有其他测试和服务活动。每版每通道预热各 50 次请求和读取，以下为正式样本。单位毫秒，范围取五块各自的中位数。`verify_samples.py` 核对两轮每轮 4800 条记录、每版每通道 150 个不同运行号和推理参数，均无失败。

| 操作 | 每版样本 | 基线中位数 | 基线 P95 | 基线范围 | 候选中位数 | 候选 P95 | 候选范围 |
|---|---:|---:|---:|---:|---:|---:|---:|
| IPC 请求 | 100 | 96.486 | 169.754 | 87.426–141.172 | 93.973 | 168.043 | 85.215–152.919 |
| IPC 读取 | 1000 | 0.531 | 0.700 | 0.520–0.567 | 0.540 | 0.771 | 0.521–0.580 |
| Gateway 请求 | 100 | 100.528 | 175.538 | 90.715–126.191 | 102.418 | 147.011 | 86.825–117.712 |
| Gateway 读取 | 1000 | 1.002 | 3.433 | 0.730–2.841 | 1.899 | 2.865 | 0.718–2.648 |

复测 Gateway 读取中位数增加 0.897 毫秒，首次反向变化 0.023 毫秒。两版的分块范围重叠，外部负载在变化，未做瓶颈剖析。现有证据无法判断稳定的快慢差异，也无法推断发布构建性能。

## 已知限制

- 配对 Web 的合成发布资源验证所有者可申请仅 `frames` 授权、消费一次后拒绝重放和撤销后拒绝。其他主体、Desktop IPC、未配对回环没有同等入口。该结果不能证明真实浏览器画面流。模型刷新两端均到达本地提供方并返回 `missing_credential`，未实测外部刷新成功。
- 未将完整 Panel 与 TUI 以同一身份同时接入做图形端到端验收。未验证系统输入法、读屏、所有终端键码、宿主保留键、Linux、Windows 及真实付费供应商。跨端即时通知未实证。目录切换失败可能保留空会话，草稿受保护。
- 同组连续只读工具调用折叠时，摘要只显示运行状态。在 `all` 模式下，展开工具组才能看到中间进度。
- 旧 SQLite 元数据归档后若超出 JSON 解码深度，写入会失败并保留原行。旧行已占用 `__aleph_legacy_metadata` 时，归档键会追加下划线。普通补丁不能覆盖归档。慢盘提交仍可能延长其他会话更新模型的等待时间。
