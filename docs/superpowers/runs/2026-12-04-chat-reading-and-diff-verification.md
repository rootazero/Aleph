# 会话阅读与差异验收 / Chat reading and diff verification

基线为 `7baabe3d9`。候选版本为 `refactor/chat-presentation` 上本记录随附的实现。设计中的对照表记录了 graphify 定位的入口和实际检出源码。 / Baseline `7baabe3d9` is paired with the implementation accompanying this record on `refactor/chat-presentation`. The design comparison identifies the entry points found through graphify and the checked-out source used to evaluate them. [设计和源码对照 / Design and source comparison](../specs/2026-12-04-chat-reading-and-diff-design.md)

## 行为与入口 / Behavior and entry points

| 范围 / Area | 实现 / Implementation |
| --- | --- |
| 转录折叠 / Transcript folding | Rust 在同一 run 内投影连续只读调用。Panel 虚拟列表应用可见顺序增量，按调用身份保留编辑入口、成员展开、输出阅读器和跳转。TUI 继续使用共享只读分类和步骤边界。 / Rust projects consecutive eligible reads within a run. Panel applies visible-order changes while keeping call identity for edits, expansion, output and reveal. TUI continues to share read-only classification and step boundaries. |
| 差异 / Diff | Panel 外观设置和 TUI `/diff auto\|unified\|split` 各自保存选择。宽度不足时显示单栏，扩大后恢复所选布局。来源为已记录的文件变更，双栏按 hunk 配对并保留两侧行号。 / Panel Appearance and the TUI `/diff` command persist their own modes. A narrow view uses unified and restores the chosen layout when space returns. Both layouts use recorded changes, with hunk-local pairing and separate line numbers in split mode. |
| 活动和问答 / Activity and clarification | Panel 允许分别展开计划和子代理。Panel 与 TUI 根据宽度排列问答预览，按既有问题身份和输入状态提交。短终端为聊天与输入保留空间。 / Panel plan and agent disclosures open independently. Question previews adapt to width while retaining the existing question identity and draft. Short terminals reserve space for transcript and input. |
| 主题 / Themes | Panel 沿用系统明暗、强调色和字体缩放，TUI 沿用 `/theme`、社区 JSON 和终端字体。两端共享差异及活动颜色的语义角色。 / Panel uses its existing appearance, accent and font scale. TUI retains `/theme`, community palettes and terminal fonts. The presentation shares semantic change and activity colors. |

## 实测 / Measurements

同一台 macOS 27.2.1 主机，Node `26.13.1`，Rust `1.99.1` release。用 `(user, assistant text, read, read)` 重复构造指定尺寸的转录，每组 read 有独立 run。把第三条 read 追加到末尾同一组。基线执行从 `7baabe3d9` 提取的 `groupToolCalls`，候选执行生产 `GroupProjection::replace` 并以 `serde_json::to_vec` 序列化补丁。每端交替运行 5 个进程，每进程预热 1,000 次、取样 9,000 次，比较各进程 p50、p95 的中位数。断言可见行数、组数、组成员及无需可见顺序 splice。 / On the same macOS 27.2.1 machine, Node `26.13.1` ran the baseline helper from `7baabe3d9` and release Rust `1.99.1` ran the production projection and JSON serialization. Fixture rows repeat `(user, assistant text, read, read)` with distinct run IDs per group, then append a third read in the final run. Five alternating processes per version each warmed up 1,000 times and measured 9,000 iterations. The table reports the median process p50 and p95. Assertions checked visible count, group count, final members and absence of a visible-order splice.

| 既有行 / Existing rows | 基线 p50 / p95 (µs) | 候选 p50 / p95 (µs) | p50 加速 / Speedup | 基线访问 / Baseline visits | 候选旧/新局部行 / Candidate old/new neighborhood |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 1.375 / 1.916 | 0.417 / 0.459 | 3.30× | 101 | 2 + 3 |
| 1,000 | 13.250 / 16.250 | 0.417 / 0.459 | 31.77× | 1,001 | 2 + 3 |
| 10,000 | 223.625 / 325.541 | 0.417 / 0.459 | 536.27× | 10,001 | 2 + 3 |

这是同一追加操作的分组投影微基准。候选时间聚集在计时器粒度附近。完整的 JS 消费、FFI、列表测量、重绘和首屏延迟均在计时范围外。 / This microbenchmark isolates projection on the append workload. Candidate samples cluster near timer resolution. JS application, FFI, list measurement, repaint and initial display are outside the timing.

用相同尺寸另测首次分组和前插四条历史行。基线重建可见列表和成员映射。候选首次建立索引和可见分组，前插则更新索引并序列化增量。每个版本仍交替运行 5 个进程，每进程预热 300 次、取样 1,200 次。首次分组耗时增加，前插仍需重编后续行索引。 / The same sizes also cover the initial projection and prepending a four-row page. The baseline rebuilds visible order and membership. The candidate builds its index and visible groups at initial load, then reindexes and serializes a patch on prepend. Five alternating processes per version each warmed up 300 times and measured 1,200 iterations. Initial projection took longer, and prepend still reindexes the following rows.

| 操作 / Operation | 既有行 / Existing rows | 基线 p50 / p95 (µs) | 候选 p50 / p95 (µs) |
| --- | ---: | ---: | ---: |
| 首次分组 / Initial | 100 | 1.958 / 6.083 | 4.667 / 10.000 |
| 首次分组 / Initial | 1,000 | 13.584 / 51.375 | 54.542 / 108.916 |
| 首次分组 / Initial | 10,000 | 265.250 / 648.917 | 584.250 / 1,140.125 |
| 前插 / Prepend | 100 | 1.500 / 4.541 | 2.708 / 2.875 |
| 前插 / Prepend | 1,000 | 13.875 / 49.166 | 21.417 / 57.417 |
| 前插 / Prepend | 10,000 | 260.792 / 619.916 | 210.917 / 642.208 |

本机微基准命令为 `node baseline.mts` 和 `cargo run --offline --release --bin aleph-fold-benchmark`（追加），以及 `node baseline-more.mts` 和 `cargo run --offline --release --bin extra`（首次分组和前插）。使用 `/tmp/aleph-chat-fold.XJYnEt/` 中的临时运行器与已构建二进制，构建时间排除在样本之外。缩放复用同布局投影，仅在越过阈值时重算。缩放已做行为回归，本轮没有端到端耗时数据。 / Local harness commands in `/tmp/aleph-chat-fold.XJYnEt/` were `node baseline.mts` and the release `aleph-fold-benchmark` binary for append, plus `node baseline-more.mts` and the release `extra` binary for initial and prepend. Samples exclude compilation. Resizing reuses the projection within each layout and recomputes when it crosses the threshold. Resize was checked functionally without end-to-end timings.

### 代码行数 / Source size

以下统计各目录的 `.rs`、`.ts` 和 `.tsx` 物理行，保留内联测试，排除文件名中含 `test` 的独立用例。两个版本使用相同口径，目录外的设置和宿主代码另计。 / Physical lines below use the same scope in both revisions. Include `.rs`, `.ts`, and `.tsx`, keep inline tests, and omit files with `test` in the name. Settings and hosts outside these directories are outside the subtotal.

| 目录 / Directory | 基线文件 / Files | 候选文件 / Files | 基线行 / Lines | 候选行 / Lines | Δ |
| --- | ---: | ---: | ---: | ---: | ---: |
| `shared/ui_logic/src/transcript` | 22 | 23 | 7,661 | 8,076 | +415 |
| `interfaces/panel/modules/chat` | 23 | 23 | 3,359 | 3,403 | +44 |
| `interfaces/tui/src/tui/widgets` | 20 | 20 | 9,025 | 9,540 | +515 |
| 合计 / Total | 65 | 66 | 20,045 | 21,019 | +974 (+4.86%) |

删除的 `toolGroups.ts` 和 `toolGroups.test.ts` 由 Rust 投影及补丁测试接替。新增双栏绘制、窄尺寸布局和问答测试后，行数减半目标未达成。 / Rust projection and patch tests replace `toolGroups.ts` and `toolGroups.test.ts`. Split rendering, responsive layout and question tests increased the measured source size, so the 50% reduction target remains unmet.

## 验证路径 / Verification paths

| 路径 / Path | 结果 / Result |
| --- | --- |
| `cargo test --locked -p aleph-tui -p shared-ui-logic --features shared-ui-logic/panel` | 1,079 通过，2 忽略 / 1,079 passed, 2 ignored. Covers split widths, focused previews, short terminal layouts, preference fallback and group snapshot/patch agreement. |
| `CARGO_TARGET_DIR=<isolated> just panel-tsx-test` | 230 NSH 和 50 Web host 通过，NSH 类型检查通过。共享 Cargo target 一度给 rustdoc 提供旧依赖。单次全量中的早到流式事件用例超时，单测与全量复跑均通过。 / 230 NSH and 50 Web host tests passed, and NSH type checking passed. An isolated target resolved a stale dependency seen by rustdoc in the shared target. An early-stream test timed out once and passed both individually and on a full rerun. |
| `CARGO_TARGET_DIR=<isolated> just panel-tsx-web` and `just panel-tsx-bundle` | Web Wasm 约 11.7 MB，原生可嵌入 bundle 构建成功。 / Web Wasm about 11.7 MB and the embeddable native bundle both built successfully. |
| `cargo test --locked -p aleph-nsh-shell --features tsx-panel` | 109 通过 / 109 passed. |
| macOS Desktop IPC + `qa/nsh_s3_chat/run.py --rich` | 原生窗口送出提示词，真实 Core 执行 Write/Edit，并核对临时文件。该次使用本机现有 Core 二进制。改用当前检出的 Core 后，组合夹具在窗口可见性检查停止。 / Native shell submitted the prompt, and the existing local Core binary ran Write/Edit and produced the expected fixture bytes. Combined-fixture retries against the current checkout’s Core stopped at the macOS onscreen-window check. |
| 普通 Chrome / Ordinary Chrome | 当前 Core 的 HTTPS 资源加载与配对成功。真实编辑完成后，夹具暂缓最终回复，在 1540 px 检查 Before/After，缩至 650 px 等待单栏的编辑内容可见，再放行并看到最终回复。 / The current Core served and paired the packaged panel over HTTPS. After the actual edit, the fixture held the final reply while the probe checked Before/After at 1540 px and waited for the unified edit at 650 px. The probe then released and observed the final reply. |
| 真终端 / Real PTY | 当前 Core 上运行 `/diff split`、真实 Write/Edit、135→63 格缩放及 `/diff unified`，验证本地偏好和值以及文件字节。实测 truecolor 与 256 色各自产生 RGB 与索引色转义。Ratatui 测试覆盖双栏 gutter、窄屏回退、选项换行与高亮跟随。 / Against the current Core, PTY runs used `/diff split`, ran real Write/Edit, resized from 135 to 63 columns and saved `/diff unified`. Truecolor emitted RGB escapes and the 256-color terminal emitted indexed escapes. Ratatui tests cover the gutters, narrow fallback, option wrapping and scrolling with the selection. |

独立审阅发现组内非首成员的输出阅读器会被提前清理、终端长选项会被截断、短终端的活动区和长草稿可能挤掉转录，以及同布局缩放会重复投影 diff。行为测试复现了折叠和终端问题，修复后通过。缩放修复把投影依赖限制为布局、展开状态及来源内容。复核超时前留下的高亮占满选项区问题也有复现测试。 / Independent review found premature reader cleanup within folded groups, clipped option labels, dock and draft crowding, and repeated diff projection during same-layout resize. Functional tests reproduced the folding and terminal issues and passed after the fixes. Resize now keys projection on layout, expansion and source content. The follow-up review timed out after identifying the selection that exactly fills the options pane, which also has a regression test.

原生 GUI 验证覆盖本机 macOS。Linux、Windows 和发布包签名安装没有实测。上一轮会话恢复与活动验收见原记录。 / Native GUI checks cover local macOS. Linux, Windows and signed installation remain unverified. The previous record covers the earlier continuity and activity work. [先前验收 / Prior verification](2026-12-04-conversation-presentation-verification.md)
