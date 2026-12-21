# 单聊接续的对照实验

本文保留旧版测量方法与失败记录。五版数据、最终统计口径与选择依据见[单聊切换 Agent 的五版实测](2026-12-22-agent-handoff.md)。

C1 固定[单聊接续设计](../specs/2026-12-20-desktop-chat-light-design.md)的旧版对照。`a72b5e0df1` 没有同聊切换能力。普通发送、读取历史和新建空草稿各自对照，接续速度以后用同功能的 A 版作分母。

## 复跑旧版

在当前工作树根目录执行。`../chat-light-base` 应为干净的 `a72b5e0df1` 工作树，使用 `cargo build --locked --release --bin aleph-server` 构建。脚本使用 Python 3.11 以上版本、`websockets`、Rust 工具链和 NSH CLI 0.10.0。每次为 `RUN` 选一个新目录，保留失败和成功样本。

```bash
BASE_SERVER=../chat-light-base/target/release/aleph-server
mkdir -p .superpowers/sdd/2026-12-20-desktop-chat-core/runs
RUN=$(mktemp -d .superpowers/sdd/2026-12-20-desktop-chat-core/runs/check.XXXXXXXX)
cargo test --locked -p aleph-protocol --lib chat_handoff
python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_handoff_bench.py'
python3 qa/nsh_s3_chat/handoff_bench.py --baseline --server "$BASE_SERVER" --out "$RUN/base"
python3 qa/nsh_s3_chat/handoff_bench.py --baseline --server "$BASE_SERVER" --seed -17 --out "$RUN/seed-negative"
python3 qa/nsh_s3_chat/handoff_bench.py --count ../chat-light-base --out "$RUN/count"
```

`base/result.json` 记录二进制 SHA-256、主机、种子、端口、资源和退出码。Gateway 使用独立数据根、文件会话库及回环 TLS WebSocket。独立进程运行 Anthropic 夹具。固定种子 `20261220`，同一会话连续发送两轮，首轮指定 `main`，第二轮复用会话键。冷、热指新启动进程中的第一轮和第二轮，未清理操作系统缓存。

- 从调用 `chat.send` 前起算，分别记录接纳回执、模型收到输入、首个非空文本增量及轮询确认运行结束的纳秒数。另计结束后一次 `chat.history` 往返。轮询间隔 50 毫秒，不将轮询时间当作 Core 处理时间。
- 正式模型请求带工具清单。逐字核对末尾独立的工作目录指示。第二轮另有包裹用户插话的 `<system-reminder>`，仅剥去协议规定的首尾，保留其中的正文。逐条核对夹具标识、顺序、角色和内容 SHA-256。
- 规划和标题请求各一次。根据系统指令识别用途，逐字核对首轮用户消息所在的完整提示，规划提示还需匹配操作系统和隔离目录。`auxiliary` 保存角色和夹具标识，正文、系统指令及提示各自只存摘要。未知、重复或缺失的请求使样本失败。
- 分开核对接纳和历史标识。`chat.send` 的 `message_id` 只保留 SHA-256。历史 `message_id` 必须唯一且跨轮稳定，回复 `run_id` 必须匹配发送回执。旧版模型线路没有存储标识和作者 Agent 字段，不能从会话归属推断历史作者。
- NSH 无窗口测试在隔离副本中运行旧版 `App.tsx`。测试宿主用本次 Gateway 的 `sessions.list` 会话行和 `chat.history` 结果回放历史。打开原会话并看到四条消息后，点击 `Start new conversation`。`panel_headless_ns` 从按下按钮前计到空草稿欢迎语出现，包含测试驱动开销，不含构建、启动、历史加载、存储核对或原生窗口绘制。检查输入框为空、旧消息消失，重开原会话后再次看到四条消息。新建期间仅允许 `agents.teams` 和 `thinking.get` 两种只读请求。
- 测试宿主不连接实时 Gateway。存储检查复用发送时的 Gateway、连接和数据根，比较会话键集合、原会话全部消息、会话目录树和文件 SHA-256。两层各有反例，不能将组件计时解释为端到端延迟。
- macOS 通过 `proc_pid_rusage` 记录 Gateway 进程生存期内存峰值及两次累计磁盘读写字节。该接口不提供分向读写次数，留为 `null`。库大小按退出后的会话目录文件字节求和。

## 旧版验证记录

本地证据位于 `.superpowers/sdd/2026-12-20-desktop-chat-core/runs/`。撤销 `resume/final/` 两个旧样本的草稿结论。原脚本直接读取初始草稿，跳过新建也能通过。以下数据取自 `fix-1-1/clean/result.json` 和 `fix-1-1/seed-negative/result.json`。两个样本的测量器、Gateway 和模型进程均退出 0。主机为 Apple M3 Max、APFS 固态盘，旧版 release 的 SHA-256 为 `a7d3d397b4fa17f02fef4c8a4dbdd4c50ed11d943931d012bcb8d561e4d66420`。

| 默认种子 | 实收正文条数 | 历史条数 | 接纳 ns | 模型收到 ns | 首段文本 ns | 确认结束 ns | 历史往返 ns |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 首轮 | 1 | 2 | 32538000 | 70304834 | 70781917 | 127883584 | 750500 |
| 第二轮 | 3 | 4 | 14844250 | 43479125 | 44142833 | 98423416 | 1267250 |

| 种子 | NSH 无窗口新建 ns | 可见消息数，原会话、草稿、重开 | 保留会话 | 新增会话 | 关停后会话库字节 |
| --- | ---: | --- | ---: | ---: | ---: |
| 20261220 | 23566000 | 4、0、4 | 1 | 0 | 1679 |
| -17 | 24593000 | 4、0、4 | 1 | 0 | 1649 |

默认样本关停前的进程峰值为 60081352 字节，累计读取 4096 字节、写入 970752 字节。每个种子在表中各列一次，不能据此判定提速。

`fix-1-1/ns-final-skip.log` 记录跳过点击后等不到空草稿，`ns-final-normal.log` 记录正常路径。`write-final.log` 记录向同一 Gateway 注入真实 `session.create` 后会话从 1 条增至 2 条，测量器拒收。`base/`、`base2/` 和 `base3/` 在进入草稿前未通过第二轮历史校验。修复前脚本也出现过回复 `run_id` 与回执不符，见 `previous2.log`。上述失败保留在 `fix-1-1/`，不计入成功样本。

## 旧版空草稿与第二轮用量写回

本机 `.superpowers/repro/report.md` 的 `r14` 用 `2bdf28423c` 和种子 `-17` 复现了一种误报。第二轮的独立历史终读已有正确的 `run_id`，标题已是 `Fixture`，但 `sessions.list` 仍报输入 100、输出 12。首份快照同时读到旧的 `metadata.json` 和含两轮用量的 `.aleph_atomic_*.tmp`。随后临时文件消失，新元数据与临时文件逐字节相同。两轮用量为输入 200、输出 24，总计 224，未计价调用从 1 增至 2。会话键和四条消息未变，检查却报 `files_removed, files_changed`。

旧版文件后端从磁盘读取 `metadata.json` 来填充 `sessions.list`。固定两轮夹具沿用标题检查的 20 秒期限和 50 毫秒轮询间隔。目标行的 `last_run.run_id` 须与已核对回执的末条回复一致。仅接受原有的临时标题或 `Fixture`，用量只允许首轮或两轮的精确组合。标题为 `Fixture` 且两轮用量齐备后才取首次文件快照。快照仍包含临时文件，文件读错或前后不一致都会失败。等待发生在历史计时结束后、无头新建计时开始前。

`r14` 在观察到第二轮回复的 `run_id` 后才放行该轮首次 `chat.history`。历史 `fix-seed-negative` 的首个空闲页还缺这个字段，且未保留两次文件快照和恢复历史。现有证据无法确定那次失败的原因。无头 NSH 只回放本地响应，未测量真实按钮到 Gateway 的写入，也未比较性能。

在仓库根目录运行离线回归。`c470d302fc` 上的首个用例报上述文件差异，`14e273850c` 上通过。

```bash
PYTHONPATH=qa/nsh_s3_chat python3 -B -m unittest \
  test_handoff_bench.DraftTests.test_waits_for_second_usage_before_snapshot \
  test_handoff_bench.DraftTests.test_pending_usage_expires_before_panel \
  test_handoff_bench.DraftTests.test_rejects_usage_replacement_after_snapshot
```

以下命令需要本机的 `.superpowers/repro/replay.py`、旧版服务和私有 NSH 构建缓存。每条 Python 命令启动一次旧版服务和无头 NSH。复跑时请换用新目录名。`stamp` 控制首次历史读取时机，无法保证命中用量写回窗口。

```bash
D=.superpowers/repro
python3 -B "$D/replay.py" fresh-before 2bdf28423c stamp short
python3 -B "$D/replay.py" fresh-after 14e273850c stamp short
```

修复后 `fix01` 命中首轮用量，下一次列表显示两轮用量，之后才读取文件。`fix02` 自然运行和 `fix03` 长首句延迟标题也通过。三个样本均显示 `[4,0,4]`，前后各四个文件的字节相同。可用 `python3 -B .superpowers/repro/fix-verify.py` 离线复核本机记录。

## 固定代码量分母

`handoff_bench.py` 的 `SCOPE` 列出 C2 至 C6 命名的源文件及测试。`count/counts.json` 逐路径列出 `git ls-files` 在两棵工作树中的物理行数，含空行与注释。旧版固定范围含 24,557 行生产代码、18,947 行测试、0 行生成文件。旧版缺失项只报净增。

- `qa`、测试目录、测试文件、两份 CAS 测试及 rustfmt 排版的 `#[cfg(test)]` 项单列。生成目录和文件头带 `@generated` 的文件单列。变更排版或引入新命名时需核对分类。
- 变更的 Rust、Python、TypeScript、JavaScript 和 Swift 文件自动纳入。范围外文件只计净变化，移动逻辑不会扩大旧版分母。其他路径用 `--include 路径` 追加。先按路径暂存新文件，避免遗漏未跟踪文件。
- 全仓对 `a72b5e0df1` 执行 `git diff --no-renames --numstat`，含文档和配置。二进制单列文件数。C1 的实施起点 `db18c9b352` 已含 486 行设计与计划和两张图片。

`fix-1-1/count/counts.json` 记录 C1 结果。固定范围含 39 个源文件和测试路径。C1 的协议模块及注册计入生产增量，模块内测试和测量器计入测试增量。下表按相同脚本统计。

| 范围 | 旧版 | C1 | 净增 |
| --- | ---: | ---: | ---: |
| 生产 | 24557 | 24620 | 63 |
| 测试 | 18947 | 19726 | 779 |
| 生成 | 0 | 0 | 0 |

全仓文本新增 1392 行，删除 0 行，净增 1392 行，另有两张二进制图片。
