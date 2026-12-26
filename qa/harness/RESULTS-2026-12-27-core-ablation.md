# Core 构建与长历史预算消融

2026-12-27，`perf/harness-core-ablation`，起点 `40f549f8e501e3a1ea8b37a0afa99728a376a85a`。沿用[方案 B](../../docs/superpowers/specs/2026-12-26-harness-long-history-design.md)和[验证手册](README.md)。

**任务未完成。** 保留 `811155426a` 的组合输入修复，生产授权读取和预算计算均保持原样。没有可供本轮回放的匹配服务端。主指标和正式矩阵的有效配对数均为零，整体加速比、成功率变化和真实模型费用均未知。

## 对照范围

起点与当时 `origin/main` 相同。运行期间其他工作将主线推进到 `7582212549`，其中 `request.rs`、`think.rs`、`Chat.tsx` 和用例均有变化。本轮未混入这些改动。图谱使用 Graphify 0.9.121，完整提取进度长时间停在 1,700，改从主仓图谱副本用 `GRAPHIFY_MAX_WORKERS=1 graphify update .` 无模型增量刷新，重新提取 10 个文件，得到 202,813 个节点和 495,671 条边。判断以起点源码为准。

Rust 1.101.0，`Cargo.lock` SHA-256 为 `25c3ab75694d4fa2b02110865a5ede0b422debd1e198bb97686f57f2b59806bc`。从本地 Git 对象导出 `plugins` 的 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 和 `skills` 的 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。历史归档 long-history、fixed-cost、runtime-cost 和 e2e 分别校验 99、187、1,015 和 1,005 项。fixed-cost 的 `final-all`、`final-summary2` 每版分别有 560、70 条成功记录，未采用中断的 `final-summary`。历史成绩不能补本轮缺对。

## 为什么保留读取与预算

Gateway 通过 [HarnessRunner](../../src/orchestrator/harness_bridge/runner_impl.rs) 进入共享调度。[请求装配](../../src/context/compact/request.rs)先取授权快照，再加载事件和适用的折叠或投影，返回前复核版本和策略。`current` 仅将 `FoldChanged` 转成过期，来源错误向上传递。[来源检查](../../src/session/raw_view.rs)前后验证授权。[SQLite](../../src/session/store.rs) 的 `query_rows` 过滤退役行并解码范围记录，`raw_snapshot` 还校验版本、重置和退役证据。读同一张表不能证明两次读取可以互换。未确认任何可在同一事务内安全省略的调用，未引入缓存。

[实际请求](../../src/harness/agent/think.rs)可能没有预检测量，可能直接复用，也可能因消息变化或预算设置变化重新估算。追加增长提示会重测，工具返回后的请求另计。旧探针主动测量再复用，不能回答生产路径的重复率。隔离副本改用真实 `preflight`，记录预检期间 `measure_prompt` 次数、是否提供测量和复用阶段重新测量次数。新旧两次 `cargo check --locked -p alephcore --bin context_lab` 均通过。独立审查确认计数要求独占预算且串行执行，交接摘要可能使一次预检测量多次。重建脚本校验生成顺序和最终源码。尚未链接运行，也未测到[标准适配器](../../src/providers/protocols/openai_chat/adapter.rs)编码完成的耗时。

Linux 隔离实验先复现 `中a` 在比例 3.5 下估算为 1、遍历为 2 次，一次遍历断言失败。核对 `pressure.rs` 起点对象 `538dbf614c` 和候选 `74577520b8` 后，仅在副本合并扫描。候选通过一次遍历断言。37,752 次文本比较与 6,300 次拆分后算术比较均一致。将两个模块副本置于隔离的 `aleph-slot-api` 测试中，原有两套模块测试和差分测试共 47 项通过。实际编译的文件摘要与本地副本一致。

真实 `UnifiedMessage` 比较共 2,916 次，6 个文本模式 × 9 个重复长度 × 6 种消息形态 × 9 个比例。空串重复后相同，去重为 46 种文本。覆盖用户文本、含文本的推理、纯推理、图文、字符串和结构化工具结果，以及非正比例、无穷和 NaN。按推理、其他、工具结果和总 token 比较，两版无差异。它验证两版在这些输入上相等，无法排除共同错误，也未验证完整压力决策、窗口、折叠、授权事件或最终请求等价。

## 编译停测

构建使用单任务、无增量、无调试信息、禁用组外包装器，按秒采样，组 RSS 上限 10 GiB。Core 全量均使用同版本沙箱 provider、`PROPTEST_CASES=1024`、`RUST_MIN_STACK=33554432` 和 `cargo test --locked -p alephcore --lib`。Linux 另用 systemd 限制资源组内存 10 GiB、禁用交换，保守地在内存压力停顿指标 PSI 的 10 秒均值非零时停测。两平台压力指标不作横向比较。

| 构建 | 停止时组 RSS（KiB） | 停止依据 | 退出码 |
| --- | ---: | --- | ---: |
| Debian Core | 5,593,868 | PSI 0.36% | −15 |
| Debian Core 复用依赖 | 9,819,156 | PSI 0.18% | −15 |
| Debian release 服务端 | 6,241,268 | PSI 0.18% | −15 |
| Debian release 单独资源组 | 10,217,576 | PSI 0.18% | −15 |
| macOS Core | 10,510,464 | 超出 10,485,760 KiB，压力等级 1，可用 58% | −15 |

第二次 Linux release 停止时资源组文件缓存只剩 192 KiB，清空前一阶段的缓存不足以解决问题。Mac 启动前检查 `mac-start` 记录可用 69%，Core 首次采样为 67%，两次均为压力等级 1、交换已用 3,725 MiB。本轮记录不能解释历史重启。没有完整测试日志，未运行回归清单、`context::budget` 定向或最终全量。下一步需要能在限制内构建同版本的环境或来源可验证的匹配产物。不能将异平台程序拼成同一组结果。

## 已执行回归

- macOS 仓库契约、Harness 行数预算 3 项、`bash qa/harness/check.sh` 通过。默认忽略的 `measure_control` 已由基准脚本另跑。Debian `tool_compat` 15 项通过。
- Panel 1,702 项、组合输入 10 项、Web 63 项通过。组合输入首次构建被外层等待超时终止，第二次系统压力等级 2 停测，竞争消失后重新运行通过。组词期间按钮禁用，结束后不编辑即可点击，只有一次 `chat.send`。保留快捷键、推理选项共享状态、会话切换清除和 GTK 回退。无法据此归因历史 `route2-phone` 或 `dual-turn2`。
- Python Harness 154 通过、2 跳过，分别缺真实审批服务与隔离 IPC、匹配的 Core 和子代理。Shell 10 通过。聊天 235 通过、24 跳过，其中 19 项缺真实服务、3 项缺旧版对照、2 项缺 handoff-bench。
- macOS 已构建 TSX bundle、release NSH 壳、release 子代理及其协议 v1 清单、窗口与辅助功能探针。Web 首次打包因 CLI 0.2.122 与锁定版本不符失败，树内离线安装 `wasm-bindgen-cli 0.2.129` 后通过。未更改系统 CLI。
- Debian 的 Cargo 元数据检查触发 rustup 自动添加 WebAssembly 目标，已撤销并核实其余目标。随后显式指定工具链。67 项远端记录回传校验后已删除专用目录。Windows 只读检查资源。没有修改桌面权限、解锁设备或调用真实模型。

## 性能和规模

`benchmark.py` 的两个标签来自同一版控制程序，SHA-256 均为 `2aaadd1c2856df48973937ec75dd7e544235e230ea7ad6a005cb6427c375cb1b`。`--paired` 每项每标签 20,000 次。直接、工具、重试和连续工具的 P50 两边均为 125、250、375、2,666 ns。合成历史 P50 为 16,917 与 16,833 ns，P95 为 17,500 与 17,542 ns。它只反映调度波动，不能替代主指标噪声。

SQLite 3.50.4 内存准入查询，每轮一次，累计 1,024 次调用，100 次采样。有既有索引的 P50/P95 为 1.278/1.294 ms，去掉索引为 63.677/67.147 ms。没有新增索引。生产和跟踪测试代码均增删 0 行。按 `benchmark.py` 同口径统计 Rust 2,050,553 行，含内联测试，Harness 7,028 行。距离历史 989,582 行目标还有 1,060,971 行。没有新增可计入整体 100 倍目标的收益。

## 研究与未测范围

| 研究证据 | 对本轮的约束 |
| --- | --- |
| Freehand Harnesses 第 3、5.2 节讨论单一命令工具、模型编辑历史及提示与工具消融 | 保留模型自主恢复，能力经 Capability 暴露，授权、审批、来源验证和原文审计仍由 Core 执行。外接 FreeHand 目录不可用，无法核实相对 `09a407e71f` 的变化 |
| The Bitter Lesson 强调可扩展的通用方法 | 不增加按任务写死的恢复策略。历史投影和预算仍需接受撤权、并发和等价验证 |

缺少匹配服务端，未运行 `qa/session_order/run.sh`、真实审批与回执的两类临时目录、正式回放、自摘要、完整授权及故障矩阵。主指标要求同进程暖请求、内存 SQLite、500 轮、每条 1 KiB、32 工具，从 `load_for_request` 至编码结束。尚缺两批冷暖配对、计时开关、重采样区间、独立复测及文件、磁盘、活动 actor 等分组。没有 Desktop 启动方式交错、Web 390/1100 与 TLS/反代、真实组合、336 token、写入回执或两个全新目录的连续双端验收。本轮这些场景均无有效分母，不能报告零失败。恢复条件和验收顺序见[实验设计](../../docs/superpowers/specs/2026-12-26-harness-long-history-design.md)。

去敏记录保留在本树 `.superpowers/verification/core-ablation/`。`logs/` 为 Linux，根目录保留 Mac 采样、脚本及失败日志，`inputs/` 为隔离测试输入。`reproduce.py` 从固定提交重建预检探针并核对源码。未合并、推送、发布或部署。
