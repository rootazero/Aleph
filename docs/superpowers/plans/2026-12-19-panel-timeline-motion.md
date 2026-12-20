# 桌面 Panel 对话时间线动效 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让思考状态、正文、工具和 Markdown 高度变化连续衔接，在相同工作量下不增加可复现的资源与交互成本。

**Architecture:** Rust Core 继续控制内容、顺序、授权和完成状态。五个隔离工作树从同一基线开始，各自使用共享 Panel 的 NSH 虚拟列表和同一行为契约。原生窗口实测选优，交付一套实现。

**Tech Stack:** NSH TSX、QuickJS、Rust、Python、Swift、Node、hyperfine。

**Spec:** [已批准的设计](../specs/2026-12-19-panel-timeline-motion-design.md)

## Global Constraints

- V0 产品源自 `34504061ea`。所有版本使用相同测试夹具、依赖、构建选项、字体、窗口、电源与刷新率。并行开发，串行测量。
- 每秒 50–400 个字素，步长 10，默认 100。正常收尾不提速。保留减少动态效果、历史锚点与虚拟化。无工作不申请动画帧。
- 不改 Core、协议、授权、TUI、主题或用户配置。现有详细模式的 `settled_run_id` 思考块按真实到达时间处理，不伪造实时思考。
- macOS release 桌面 IPC 为主证据。Web、Linux、Windows 分列。没有实际呈现证据时不报告屏幕帧率。证据和构建放隔离临时目录，避免写入用户数据。代码注释用英文。
- 以下 `chat/` 指 `interfaces/panel/modules/chat/`，`qa/` 指 `qa/nsh_s3_chat/`，但 `qa/nsh_` 开头的完整路径从仓库根目录解析。执行命令从仓库根目录运行。每项只提交该项文件，候选提交仅在各自分支保留。

## Review Focus

1. 切会话后复用同名行，旧测量不能写回新窗口（任务 2）。
2. 离底时非末行工具展开、收缩或被移除，阅读锚点不被劫持（任务 2）。
3. 跨包组合字符、代理对与停顿相邻，最终字节正确且不提前消费等待时间（任务 2）。
4. 后台途中收包、调速和取消，恢复至多提交一次，不重播（任务 2、6）。
5. 代码围栏闭合、后置引用和 Mermaid 成型时，复制与最终全文一致（任务 5）。

---

### Task 1: 固定回放与 V0

**Files:** 修改 `qa/fixture_provider.py`、`qa/run.py`，新增 `qa/motion_compare.py`、`qa/test_motion_compare.py`、`qa/motion_capture.swift`、`qa/motion_bench.mjs`。复用 `qa/motion_gateway.py`、`qa/panel-motion.cjs` 与 `qa/nsh_s2_shell/winlist.swift`（最后一项为仓库根路径）。

**Interfaces:** `cases() -> dict[str, list[tuple[int, str, str]]]` 以毫秒、事件类型和载荷表示输入。`summarize(samples: list[dict], refresh_ms: float) -> dict` 消费单调时间、阶段、可见字素、锚点 y、输入框 y、进程 CPU 时间和 RSS。`motion_compare.py capture VERSION OUT` 与 `motion_compare.py compare ROOT` 输出原始 JSONL 和按场景分组的 JSON。`OUT` 须不存在，`ROOT` 是各轮输出目录的父目录。

- [ ] 写 `test_missing_frame` 断言 `summarize([{'ms':0,'phase':'moving'},{'ms':32,'phase':'moving'}],16)['missed']==1`。`test_idle` 将第二帧改成 idle，断言 `missed==0`。`test_incomplete` 对缺失末标记的回放断言 `assertRaises(ValueError)`。缺少可选字段不生成对应统计。
- [ ] 运行 `python3 -m unittest discover -s qa/nsh_s3_chat -p test_motion_compare.py`，确认因缺少分析器失败。
- [ ] 实现 `cases()`，沿用 `MOTION_PROMPT` 六批 48 段，另加 1000、10000、100000 字，100/1000/5000 字突发，复杂 Markdown，100 次工具变化，1000 条历史，停顿、回改、取消、交互和重连。工具事件用现有脚本模型驱动真实 Core，核对发送与接收标记、思考事件可见性及终态。相同输入生成相同摘要。
- [ ] 在 `run.py` 加 `--motion` 入口，复用隔离环境、窗口 PID 校验、`focus_composer` 和发送路径。`capture` 调用该入口，使用 `target/release/aleph-server` 和 `target/release/aleph-nsh-shell`，只录隔离窗口。用 Swift ScreenCaptureKit 采样时间戳及稳定文字区域，记录采集丢帧，与系统呈现跟踪交叉核对。分开运行不录屏的 CPU、内存采样和带追踪的画面采样。对参考视频按原始 PTS 提取同类事件的行高归一化位移与相对亮度，人工抽核锚点漂移。无法分类的帧记为未知。
- [ ] 实现 `summarize`，连续运动相邻样本按 `max(0, round(dt / refresh_ms) - 1)` 计错过周期，捕获缺口另记。`motion_bench.mjs` 用 Node 内置 TS 擦除加载纯出字与滚动模块，固定时钟、输入和最终校验，批量执行并输出工作量。用空载校验启动成本。该结果只代表纯计算。
- [ ] 重跑单测应全绿。运行 `just panel-tsx-bundle panel-tsx-web && cargo build --release --locked --bin aleph-server && cargo build --release --locked -p aleph-nsh-shell --features tsx-panel`。每个工作树用 `cargo metadata --no-deps --format-version 1` 确认实际 target 路径。用 `swiftc -O qa/nsh_s2_shell/winlist.swift -o "$OUTROOT/winlist"` 编译窗口工具，`OUTROOT` 由 `mktemp -d` 创建。
- [ ] 运行 `python3 qa/nsh_s3_chat/motion_compare.py capture V0 "$OUTROOT/V0-01"`，核对内容、交互、输入框和录屏。按任务 8 的采样规则采集 V0/V0 原始轨迹，分析器在任务 8 判定噪声。提交 `test(panel): 建立桌面对话动效回放基线`，核对产品路径对 V0 无差异。

### Task 2: 五版共用的可观察契约

本任务的前三步在 V0 上完成一次。后两步在任务 3–7 各自的工作树内执行，与各版特有行为一起验证后提交。将任务 1 的提取与采样工具固定到同一提交，后续评分工具只读取证据。不要在同一工作树并发写入。

**Files:** 扩展 `chat/liveTextReveal.test.ts`，新增 `chat/transcriptFollow.test.ts`，在 `qa/test_motion_compare.py` 建立桌面轨迹断言。候选分别修改 `chat/TranscriptList.tsx`、`chat/MessageBody.tsx`、`chat/liveTextReveal.ts`、`chat/transcriptFollow.ts`，仅必要时修改 `interfaces/panel/modules/Chat.tsx`。

**Interfaces:** 保持 `createLiveTextReveal(readSpeed: () => number)` 的 `update(text, phase, nowMs)` 和 `frame(nowMs)`，以及 `createTranscriptFollow(writeOffset: (offset: number) => void)` 的 `measure`、`observe`、`frame`、`reset`、`interrupt`、`resume`。测试以位置写入序列和可见前缀为准。

- [ ] 写 `split_surrogate` 断言 `r.update('a\ud83d','live',0); expect(r.frame(0).text).toBe('a')`，补齐后 `expect(r.frame(100).text).toBe('a😀')`。`idle_credit` 先显示 `e`，10 秒后追加 `\u0301` 和 100 字，断言 `expect(r.frame(10000).text).toBe('e\u0301')`。覆盖旗帜、ZWJ、CRLF 和速度 50/100/400。
- [ ] 写 `late_measure`、`anchor_removed`、`background_cancel`，分别断言 `self.assertEqual(stale_writes,0)`、`self.assertEqual(anchor,nearest_survivor)`、`self.assertEqual((resume_commits,pending_frames),(1,0))`。离底改宽保留行内偏移并限制到有效范围。增加审批可点、失败对齐、全文切换、惯性滚动、减少动态效果、停止后无帧与旧回调乱序测试。
- [ ] 运行 `nsh test interfaces/panel` 和任务 1 回放，保存 V0 每项实测结果，确认新增失败源于真实行为。用人为注入旧代次和跳底的轨迹确认检查能报错。将新增契约作为隔离测试补丁应用到各候选，不能把红测合入主线。
- [ ] 每版先实现共同规则。文字即时可读与视口跟随独立，实时布局变化覆盖非末行。手动接管、卸载、切会话使旧回调失效。后台仅按事件时间更新累计进度，恢复一次呈现。已知字素不拆分，末字素允许重分段。用任务 1 桌面轨迹验证 NSH 贴底交接及唯一写入者。
- [ ] 每版运行 `just panel-tsx-test` 和任务 1 原生契约回放，全部通过后才提交该版的契约及实现。用同一测试补丁摘要核对五版。

### Task 3: V1 最小改良

**Files:** 任务 2 的公共文件。**Interfaces:** 沿用 `tailLayout(key: string, ref: ViewRef | undefined)` 与现有阻尼。

- [ ] 写 `tool_after_text`，在 200 像素新增高度、未开启减少动态效果时断言 `self.assertTrue(0 < first_delta < 200)`，再断言 `self.assertLessEqual(abs(final_gap),1)`。
- [ ] 用任务 1 命令重放 V0 并核实即时跳底路径，再执行任务 2。让工具状态即时呈现，位置沿用同一动画，保留显式返回和快照定位。
- [ ] 运行 `just panel-tsx-test` 和 `capture V1`，确认上述断言及公共契约通过，提交 `feat(panel): 分离消息显示与列表跟随`。

### Task 4: V2 连续速度

**Files:** `chat/transcriptFollow.ts` 及对应测试，另含任务 2 文件。**Interfaces:** `frame(nowMs: number): boolean` 返回是否续帧。

- [ ] 写 `retarget` 与 `long_pause`，固定时间序列 `[0,8,25,42,5000]`，上调目标再收缩，断言 `expect(writes.every(Number.isFinite)).toBe(true)`、`expect(Math.max(...writes)).toBeLessThanOrEqual(300)`、`expect(f.frame(6000)).toBe(false)`。另用等时长 60/120Hz 轨迹核对到位误差不超过 1 像素。
- [ ] `nsh test interfaces/panel` 核对基线差异。执行任务 2，在 `frame` 使用临界阻尼解析解，误差 `x=position-target`，`b=v+w*x`，`x'=(x+b*t)*exp(-w*t)`，`v'=(v-w*b*t)*exp(-w*t)`，时间单位秒。接管、收缩越界和重置时清速度，阻尼由回放确定。
- [ ] 运行 `just panel-tsx-test` 和 `capture V2`，检查连续重定向无越界或回弹，提交 `feat(panel): 连续追踪变化的滚动目标`。

### Task 5: V3 增量排版

**Files:** `chat/MessageBody.tsx`、新增 `chat/stableMarkdown.ts` 与 `chat/stableMarkdown.test.ts`，另含任务 2 文件。**Interfaces:** `stableEnd(text: string): number` 返回可复用前缀的 UTF-16 结束偏移，不确定返回 0。

- [ ] 写 `ambiguous_tail`，断言 `expect(stableEnd('```ts\nx\n\n')).toBe(0)` 和 `expect(stableEnd('[x][id]\n\n')).toBe(0)`。逐包检查表格、列表、引用、Mermaid、回改和代码横滚，桌面断言 `self.assertEqual(copied,full_render_copy)`。
- [ ] 运行 `nsh test interfaces/panel` 确认缺少模块。检查固定版本 `nsh/base` 的 `TextView` 是否已增量解析，记录解析与布局成本。执行任务 2，只复用可证明独立的块，跨块影响或回改时失效，收尾恢复同一全文渲染，缓存随活动行释放。
- [ ] 运行 `just panel-tsx-test` 与 `capture V3`，核对跨块选择、链接、空白、复制、文本和长文峰值。无法保真则记录淘汰证据。通过时提交 `perf(panel): 复用稳定的正文排版`。

### Task 6: V4 统一帧调度

**Files:** 新增 `chat/motionFrame.ts` 与 `chat/motionFrame.test.ts`，另含任务 2 文件。**Interfaces:** `createMotionFrame(step: (now: number) => boolean): { request(): void; cancel(): void }`，由视口持有。

- [ ] 写 `coalesce`，同帧请求 100 次后断言 `expect(calls).toBe(1)`，取消并投递旧回调后仍为 1。`slow_measure` 在测量尚未完成时断言 `expect(nextText.length).toBeGreaterThan(previousText.length)`。后台 0ms 显示首批 4 字，1000ms 收到 100 字，1100ms 以 100 字素/秒恢复，断言 `expect(r.frame(1100).text.length).toBe(14)`。
- [ ] `nsh test interfaces/panel` 确认缺少调度器。执行任务 2，合并同帧请求，按文字、已有测量、位置写入的顺序处理，最新布局失效只安排一次测量，异步返回重新唤醒，等待期间无空转。
- [ ] 运行 `just panel-tsx-test` 和 `capture V4`，核实后台调速、挂起测量、重入与空闲，提交 `perf(panel): 合并活动视口的逐帧工作`。

### Task 7: V5 原生合成

**Files:** 任务 2 文件与 `qa/test_motion_compare.py`。**Interfaces:** 沿用 `MessageBody` 和 `TranscriptList` 组件属性，原生能力仅通过当前 NSH 公共接口调用。

- [ ] 写 `native_fade` 断言 `self.assertLess(new_luma,settled_luma)`、`self.assertEqual(hit_action,expected_action)`，在暗色与亮色中以相对底色的绝对亮度差定义 `new_luma` 和 `settled_luma`。`cancel_transform` 断言 `self.assertLessEqual(abs(visual_y-hit_y),1)`。
- [ ] 在隔离窗口验证 NSH 的透明度、裁剪、位移、取消和命中是否由原生层支持，保存可复现的正反样本。执行任务 2。优先使用可取消的合成位移，坐标无法同步时仅使用原生渐显与列表偏移。均不可用则保留最小复现并标为受阻。
- [ ] 运行 `just panel-tsx-test` 和 `capture V5`，核对选择、滚动、点击、辅助功能和 GPU 成本。通过时提交 `perf(panel): 使用原生层呈现新增内容`。

### Task 8: 交叉评估、选优与复验

**Files:** `qa/motion_compare.py`、`qa/test_motion_compare.py`、`qa/README.md`、获胜版产品文件、`docs/superpowers/plans/2026-12-19-panel-timeline-motion-results.md`。**Interfaces:** 复用任务 1 的 `compare ROOT`，报告按版本、场景、轮次索引。

- [ ] 写 `test_noisy_pairs` 与 `test_repeat_regression`，噪声界限 2 时两组配对中位差 `[3,1]` 判不确定、`[3,4]` 判退化。`test_wrong_digest` 断言不等量结果不得排名。运行任务 1 单测确认捕捉到错误判定。
- [ ] 实现设计中的噪声界限、两组独立复测与正确性优先排序。每场景至少 5 轮配对，轮换顺序。报告分组中位数、范围、P50/P95/P99、配对差、异常样本和缺失项。静止续帧、丢字、抢滚动或清理失败直接淘汰。检查所有核心指标，诊断计数不作单独淘汰依据。
- [ ] 从各个工作树按任务 1 重建并分别保存二进制与资源摘要，逐次用 `capture VERSION "$OUTROOT/$VERSION-$ROUND"` 测原生窗口。执行 `hyperfine --warmup 3 --runs 10 --export-json "$OUTROOT/bench.json" "node $V0/qa/nsh_s3_chat/motion_bench.mjs" "node $V1/qa/nsh_s3_chat/motion_bench.mjs" "node $V2/qa/nsh_s3_chat/motion_bench.mjs" "node $V3/qa/nsh_s3_chat/motion_bench.mjs" "node $V4/qa/nsh_s3_chat/motion_bench.mjs" "node $V5/qa/nsh_s3_chat/motion_bench.mjs"`，变量为各工作树绝对路径，受阻版明确剔除。检查工作量、方差与异常值，保留完整输出。
- [ ] 执行 `python3 qa/nsh_s3_chat/motion_compare.py compare "$OUTROOT"`。盲看同类场景录屏，对照参考运动与亮度，交叉审查候选失败样本。只移植被独立验证的收益，组合后按相同协议作为 Final 复测。运行 `hyperfine --warmup 3 --runs 10` 补测 Final 与 V0 的同批回放并单独导出 JSON。无合格版则保留 V0 并报告具体阻塞。
- [ ] 重跑 `just panel-tsx-test`、任务 1 单测、原生与 Web 回放；按 `qa/nsh_s3_chat/README.md` 记录其他可用桌面宿主的验证结果。将稳定行为断言接入现有测试入口。对照 V0 统计生产、测试与脚本行数，列明倍数适用范围和未达目标的实测原因。
- [ ] `git diff --check` 应无输出。检查最终差异只含一条生产路径，证据可定位且不含个人数据，提交 `perf(panel): 交付实测选出的时间线动效及回归验证`。
