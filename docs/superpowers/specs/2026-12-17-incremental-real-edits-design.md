# 真实源码增量编译与 RPC 配对实验设计

2026-12-17 · 待审批 · 基线 `be07c3a5549c55fdba25e1c2b68f7079ab6b63f0`

## 目的与边界

定位 Prompt、工具调度、Gateway 开发循环里主导等待的构建目标，检验 `09ad673019` 对真实编辑的净收益。上轮指纹失效和 IR 计数无法回答这两个问题。交付 Python 标准库工具、测试、可复现证据摘要和 `report.md` 第 9 节及以后内容。保留前八节。只推荐一个可回滚试点，架构修改和 RPC 回退另行确认。遵守[任务书](../prompts/2026-12-17-incremental-real-edits.md)全部验收约束。

## 方案选择

用户选择 A，同一绝对源码路径、每版独立热缓存。代价是每次切换后需单独重建和验证。B 用双工作树再交换版本，额外占用磁盘和预构建时间。C 固定双树，路径与版本效应难分离。A 在正式计时前清除切换造成的失效，禁止调指纹和回拨时间戳。

## 隔离与复现

从干净 main 建立 `perf/incremental-real-edits` 工作树。测量只在本轮专用工作树串行执行，外置本轮专用 Cargo home、target、原始证据和恢复日志。拒绝原仓库、已有无归属目录、并发写者。记录起始状态、路径、Git blob、锁文件与资源哈希、子模块、磁盘余量和依赖树。当前 macOS arm64，两个子模块未初始化，原树 Panel bundle 约 17 MiB，卷可用约 237 GiB。复制并校验同一份 Panel 资源。若资源不兼容，在隔离树统一重建。按组检查剩余空间，必要时仅释放本轮已归档且无需再测的缓存。

建议固定 Rust/Cargo 1.99.1、hyperfine 2.0.0、8 jobs、dev、incremental 开、禁用 wrapper，记录有效配置、链接器版本、OS、特性、工具版本、依赖源与本地前置修正。保持 `--locked`，不改全局配置、发布配置、服务或其他工作树。只编译变体，不运行产品。

## 场景

每个目标先测热缓存无改动。统一 `cargo build --locked --message-format=json`，以下分别追加目标参数。每种目标配置独立 target，RPC 再按版本隔离。

| 目标参数 | 单次只改一处 |
|---|---|
| `-p alephcore --bin aleph-server`、`-p alephcore --lib` 分测 | `src/harness/agent/prompt.rs`、`src/tools/scoped/dispatch.rs`、`src/gateway/execution_engine/shell_authority.rs` 各一组 |
| `-p aleph-nsh-shell --features tsx-panel` | `desktop/nsh-shell/src/shell_operator.rs` 展示文案，核对 Core 是否重编 |
| `-p aleph-cli`，含 `al` 与 `aleph` | 共享客户端编辑、`interfaces/cli/src/commands/gateway_cmd.rs` 编辑各一组 |
| `-p aleph-tui` | 共享客户端编辑、`interfaces/tui/src/tui/mod.rs` 编辑各一组 |
| `-p aleph-nsh-shell --features tsx-panel` | 共享客户端编辑、`desktop/nsh-shell/src/deep_link.rs` 编辑各一组 |

共享编辑优先 `shared/client/src/config.rs` 中两版相同的私有逻辑。`connection.rs` 当前 blob `96b194d42365d92218c7ed36d139c383406d35c0` 与上轮终点相同，旧版只替换为 `59b61ff558` 的该文件，差异含仅测试时编译的新增测试。校验生产差异仅为 RPC 抽取，保留握手、超时、取消、错误映射和不重发语义。

编辑清单固定原始 SHA-256、唯一锚点、等长 A/B 字面量、函数、启用条件及预期目标。核对模块引用、实际 cfg、dep-info，在非计时探测构建核实变体文本进入对应产物。优先日志或展示文本。`PanelRefusal::stage` 经多个拒绝路径返回，须先追踪消费方，若涉及协议或行为则改用同模块安全诊断并记录原因。禁止修改授权分支、签名、协议、注释或空白来模拟失效。具体安全锚点、工具文件拆分由实施者确定。

## 采样与恢复

1. 先写测试覆盖锚点冲突、哈希不符、异常退出、第三方改动、恢复幂等、断点、JSON 校验、配对与统计。每次变更前持久化原件及预期状态，校验后原子替换。中断后只恢复已知变体。遇未知内容立即停机保留现场。核对全部受控文件、工作树差异及资源，禁止批量重置。
2. 每组先预构建，另测全 fresh 对照。每次 RPC 换版后在计时外装入该轮起始态，构建并复跑到全 fresh，保存切换成本和验证日志。任一依赖仍失效则暂停排查。避免把切换引发的客户端重编算给调用端。
3. 建议每个正式样本单独运行 `hyperfine --warmup 1 --runs 1 --prepare ... --conclude ... --export-json ...`。奇数轮从 A 开始，预热到 B，正式回 A，偶数轮相反。无改动组全程不写源码。每对两版方向相同，正序每轮旧→新，反序每轮新→旧，各 7 个有效配对。单边场景至少 7 个正式样本。准备、哈希校验、恢复与解析均在计时外，计时只含同口径 Cargo 命令及 JSON 重定向。先用小样本验证钩子在预热与正式轮次的实际顺序。
4. 逐轮保存命令、顺序、哈希、退出码、stderr、hyperfine JSON 和 Cargo JSON。要求成功结束且 `build-finished.success` 为真，按 package ID、target name、kind 去重 `compiler-artifact` 中 `fresh=false` 的集合。无改动应为空。真实编辑须命中所属目标，调用端不得重编客户端。先用预实验核定各组目标集合，若版本间传播不同，复核后分别登记，保留真实差异。锁等待、哈希不符、缺失产物、失败或意外失效独立记录，查因后补测。有效慢样本全部保留。
5. 以基线、环境、工具和编辑清单摘要绑定进度，原子落盘单样本。续跑验证证据完整性，从首个缺失项恢复，保留已验证结果，标记跨中断配对。每个场景另做同方向 `--timings` 构建，归档 HTML、`cargo tree -e normal` 与反向 `-i` 证据。

## 样本口径与前置失败处理

重构前后只比较同一目标、同一文件、同一编辑方向、同一序号下的旧版与新版。空跑是各配置独立的 7 次热对照，单列报告，不从配对差扣除。若旧版无法编译，禁止连带还原其他文件，按任务书在同一测量路径改测相邻历史版本并披露外推限制。

A、B 是清单内两个不同的等长语义变体，原件另存。以奇数轮为例，先编译 A 并验证再次构建全 fresh。预热 prepare 校验 A 后写 B，预热 conclude 校验 B 及实际重编集合并保留 B。正式 prepare 校验 B 后写 A，正式 conclude 校验 A 及实际重编集合，证据落盘后恢复原件。偶数轮对调 A、B。使用自然写入时间，若文件系统精度不足则等待后重写并重新验证。预热和正式输出分开，任一编辑构建全 fresh 都无效。该实验测反复编辑的热增量，允许 rustc 复用历史工作。另存首次编辑与重复编辑的非计时探测结果，避免外推到首次修改。若 Gateway 找不到安全锚点，沿 `execution_engine` 查找同模块日志或展示函数，记录替换依据。

复用本轮工作树，原始证据保存在该工作树外同卷专用临时目录，交付时列出路径并保留。只复制 Cargo registry 和 git 依赖缓存作为离线种子，不复制凭据。缺项时仅在隔离环境按锁文件补取公开依赖。Panel 以文件清单、哈希与启用 tsx-panel 的预构建验证，失败先定位资源原因。按目标串行完成两种顺序并归档，不因耗时减少场景或样本。

## 分析与验收

按任务表列出前后中位数、后减前秒差、相对前值百分比、前除以后倍数和实际目标。单边只填现状。附原始样本、含端点线性插值四分位距、1.5 IQR 围栏异常标记、同轮差值及反序结果。建议只在两种顺序配对差中位数同向、各至少 6/7 对同向且幅度超过相应热空跑波动时称为方向稳定，另报编辑组离散度与实际秒数。顺序敏感或效应小于噪声时保留不确定结论。RPC 若稳定变慢，列回退门槛与回归验证，不自动回退。

以基线最近 200 个涉及 `src`、`shared/client`、`interfaces/cli`、`interfaces/tui`、`desktop/nsh-shell` 的非合并提交为分母，按提交去重统计文件及模块命中和共同修改。结合 timings 关键路径、可消除秒数上界、迁移风险与可回滚性，列出唯一试点的前后无环依赖图、文件、调用方、接口、测试、回退与维持现状条件。Core 直接依赖实现仍可能重编，装配上移需实证。禁止用库与服务墙钟差估算链接。区分冷构建、热增量、check、完整链接与启动准备。

恢复候选后运行工具自测、`bash qa/nsh_s2_shell/test_nsh_dev_fast.sh`、`cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc -p aleph-client`、`cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel`、路由要求的相关检查及 `git diff --check`。按平台标明实测范围。逐文件审查，仅提交工具、测试、设计计划、报告、复现命令与机器可读摘要。大日志留隔离目录，不合并、不推送。
