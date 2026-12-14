# Desktop 与 TUI 独立外观实测 / Desktop and TUI appearance verification

[后续平台复测](2026-12-14-surface-platforms.md)更新了 Linux 字体别名、Windows DirectWrite、两端退出行为和验证范围。下文保留首轮结果。 / [Platform follow-up](2026-12-14-surface-platforms.md) covers font aliases, DirectWrite and idle exit. The initial measurements below are preserved.

2026-12-14 · Linux x86_64 · Rust 1.99.1 · NSH 0.8.0 · `73d303f437` → `b9baab4ca3` · QA `4070d9de23`

系统字体和字号分别作为两端的默认值。Desktop 可用设置页或单行 `/config`。独立 TUI 字体只通过命令设置，主题保留 `/theme`。原生跨端操作要求同机连接证明。浏览器只改当前来源。主题计算中位耗时缩短至基线的 20.75%。100 倍与生产代码减半均未达到。

Both clients inherit family and size independently. Desktop accepts Settings and direct commands. Standalone TUI typography is command-only and the theme picker remains available. Cross-client edits require verified local access. Browser edits stay within their origin. Median theme computation took 20.75% of baseline time. Neither the 100× speed target nor the 50% line reduction was met.

[操作与范围 / Usage and scope](../../reference/DESKTOP_SHELL.md#panel-appearance) · [终端限制 / Terminal limits](../../reference/TUI_THEMES.md#terminal-font) · [原始计时 / Raw timings](2026-12-14-surface-appearance.jsonl)

## 对照与接线 / Reference comparison and integration

| 参考 / Source | 核查与取舍 / Finding and decision |
|---|---|
| pi `8d91521bf5` | 预览与保存分离。Aleph 保留选择器，另报保存值和生效状态。 / Separate preview and persistence. Keep the picker and distinguish saved from active values. |
| awesome-pi-themes `a268b1aca4` | 主题变量映射到语义色。保留社区 JSON，不把终端字体写入主题。 / Keep community semantic colors separate from terminal typography. |
| pi-cc-extensions `9c06da2226` | 图标有文本回退。按宿主区分继承、缺失、未验证和需要重开。 / Follow host-aware fallback and report inheritance, missing faces, unverified results and reopen requirements. |
| [NSH 应用 / Apps](https://nsh.dev/apps/) · `examples/embed-gpui/src/theme.rs` | 界面与等宽字体分工。沿用主题覆盖与缩放，保留显式等宽文本。 / Use the UI family override and scale while preserving explicit monospace. |
| Aleph `73d303f437` | 旧 TUI 将三条测试命令全部转交 Gateway。现在解析器在问卷、排队和发送前处理直接输入。 / All three baseline commands routed to Gateway. Direct input now reaches the shared parser before prompts, queuing and sending. |

- `shared/ui_logic/src/prefs/{config,store,tui_theme}.rs` 统一语法、校验和本机存储。两个版本化文件分别锁定和原子替换。按字段导入，监听按目标和修订号去重。确认权限后才处理跨端请求，写入前复核。 / Shared parsing, validation, per-file locks, atomic replacement, field migration, revision filtering and scope checks before writes.
- `interfaces/tui/src/tui/theme.rs` 移除旧文件写入及重复的主题读取逻辑。旧文件只在新记录缺主题时迁移。字体编辑不覆盖启动主题。命令队列上限 8 项，锁等待上限 500 ms。 / Retire the legacy writer, share validation and import only when the saved theme is absent. Font edits preserve the startup theme. Queue at most eight commands and bound lock waits to 500 ms.
- `interfaces/panel/shell/Shell.tsx` 的旧外观写入路径由 `appearance.ts` 接管。原生导入成功后从旧偏好分离外观字段。Web 保留原有存储。沿用宿主调用声明，未增加 Agent 可调用的设置 RPC。 / Consolidate Panel edits, separate imported native appearance from other preferences, retain Web storage and keep these controls local to the UI.
- 已校正参考文档中把玻璃列为第四种模式、固定正文 13 px、运行时搜索垫层透明度以及旧主题保存位置的说明。 / The references now describe three schemes, independent translucency, adjustable body text, precomputed veil opacity and the current theme store.

## 性能 / Performance

使用 `qa/nsh_prefs/surface_appearance.py` 在同机交错执行五对独立 release 进程。每条路径预热 20 次，每轮 100 次。合并每条路径的 500 个样本，按最近秩计算分位数。共 5,000 次操作计时，另有 10 个 30 秒空闲窗口。候选 `111d8f80de` 与最终版本的 `shared/ui_logic` 相同。其他构建同时运行，绝对耗时受调度影响。

Five alternating pairs of release probes ran on one machine. Each path had 20 warmups and 100 measurements per run. Nearest-rank percentiles pool 500 observations per path. The measured shared Rust code is unchanged in the final tree. Concurrent builds affected absolute timings. These measurements exclude application startup, IPC and drawing. Only the last row includes disk and notification delivery.

| 路径 / Operation | 基线 p50 / p95 | 候选 p50 / p95 |
|---|---:|---:|
| 暗色色板切换及主题值生成 / Dark palette and tokens | 180,039 / 203,082 ns | 37,363 / 47,226 ns |
| 反序列化恢复 / Restore | 1,261 / 1,628 ns | 1,179 / 1,478 ns |
| 切换字号档并取倍率 / Size preset and factor | 89 / 95 ns | 106 / 123 ns |
| 重复同一档并序列化 / Repeat preset and serialize | 613 / 675 ns | 592 / 646 ns |
| 命令解析 / Parse command | — | 174 / 188 ns |
| 原子写入至监听后重读 / Persist, notify and reread | — | 6.472 / 13.332 ms |

首轮主题中位耗时从 99,687 增至 135,043 ns。随后把固定色板的对比度搜索移到测试，运行时直接取垫层值。十种色板、三档透明度和两种背景逐项重算，前后对比度报告相同。最终五对主题中位数都改善，合并中位数提速 4.82 倍。字号操作中位数增加 17 ns。没有测量屏幕刷新提速。

The first comparison regressed from 99,687 to 135,043 ns for theme computation. Moving the fixed palette search to tests preserved the contrast report across ten palettes, three translucencies and two backdrops. All five final pairs improved, with a pooled 4.82× median speedup. The size operation took 17 ns longer at the median. No screen refresh speedup was measured.

| 探针进程 / Probe process | 基线 / Base | 候选 / Candidate |
|---|---:|---:|
| 活动峰值 RSS / Active peak RSS | 3.180 MiB | 3.063 MiB |
| 空闲峰值 RSS / Idle peak RSS | 2.848 MiB | 2.813 MiB |
| 每 30 秒 CPU 时间 p50 / p95 · CPU time per 30 s | 20 / 171 µs | 33 / 173 µs |

基线无监听，候选订阅 Desktop。空闲仅五个样本，p95 是最大值。 / Only the candidate had a Desktop subscription. Idle p95 is the maximum of five samples.

按相同的变更文件全集统计物理行，含空行与注释。Rust 按语法树剔除测试模块，单列测试文件和夹具。生产 20,016 → 22,072 行（+10.27%），测试 25,728 → 27,392 行，QA 新增 560 行。清单 237 → 242，锁文件 15,143 → 15,146。三份参考文档净增 46 行。旧 TUI 主题模块删 488 行、增 59 行，共享主题模块新增 492 行，迁移计入总数。

Physical lines over the same set of changed files include comments and blanks. Test modules identified by Rust syntax, fixtures, QA, manifests, locks and docs are separate. Production grew by 2,056 lines. The count includes the shared theme loader and removes the displaced TUI implementation. Reference docs grew by 46 lines, excluding the design, plan, measurements and this report.

## 验证与限制 / Verification and limits

| 测试 / Test | 结果 / Evidence |
|---|---|
| Rust · `aleph-client`, `aleph-tui`, `shared-ui-logic`, `aleph-panel-ui` | 1,298 通过，3 项默认忽略。另跑对比度报告通过。两个依赖已有 Gateway 的浏览器、模型接收测试未运行。 / 1,298 passed. The contrast report passed separately. Two existing live tests requiring a provisioned Gateway remained ignored. |
| `aleph-nsh-shell --features tsx-panel --lib` | 117/117。较早一次语音队列超时，原样单跑 10 次及两轮后续全量均通过。 / One earlier voice queue timeout, then ten successful repeats and two successful suite runs. |
| Panel | `nsh check` 与打包通过，新增定向测试 20/20，Web host 56/56。 / Type check and bundles passed, 20 focused cases and 56 Web host tests passed. |
| Panel 全量 / Full Panel | 串行 752/752，14 分 18 秒。并行 750/752，中文「更多」和语音停用各有一条 5 秒等待超时。相同断言串行耗时 2.1 和 4.2 秒。原因未确认。 / Serial passed all 752 in 14m 18s. Two 5 s waits expired in parallel. The same More and Voice cases passed in 2.1 s and 4.2 s serially. The cause remains unconfirmed. |
| 实际 Core / Live Core | 网络关闭启动 IPC，开启 Gateway 后并行运行，路由重叠 3 对、执行重叠 4 对。网络关闭后 IPC 仍可用。 / Started over IPC with networking off. Three routing pairs and four execution pairs overlapped. IPC remained usable after network shutdown. |
| TUI + Web + Desktop IPC | 导入 Jade，17 pt 重启保留，旧文件改为 Iris 不覆盖新记录。通过本机验证的 TUI 可改 Desktop，未验证的第二个 TUI 及断线后跨端写入均被拒。第二窗口切换 Iris 后首窗口同步。外观用例模型请求为 0。 / Import and restart passed. A verified TUI edited Desktop. A second install without local proof and a disconnected client could not. Live Iris synchronization succeeded with zero provider calls in the appearance fixture. |
| Linux GTK + foot 1.28 | Sway 无头显示器上检查 1,100 × 800 和 360 × 900。中文字体与 20 pt 输入可见，Desktop 设置 TUI 为 Jade，TUI 切回 Desktop 深色。已有会话用 16 pt 字体重开，原窗口保留。 / Verified CJK, narrow input and both directions on a headless compositor. Reopened the same session in a second foot window, leaving the original open. |
| Chrome 159.0.8154.58 | 13.1 MB 的 Web 包实测 1,170 × 820 和 390 × 800。刷新保留字体、20 pt 与深色，重置字体不改主题，浏览器改 TUI 被拒，原生两文件逐字节不变。窄屏权限文字原右边界 409.5 px，修复后 343 px。 / Reload, reset, scope and file isolation passed. The permission label now ends at 343 px within 390 px. |
| 格式与文档 / Formatting and docs | 28 个 Rust 文件、JS 与 Python 语法、差异空白检查通过。相同工具和仅跟踪文件的快照中，文档审计两侧输出逐字节一致，均为 648 项失败、24 项提示。 / Formatting, script syntax and whitespace checks passed. The documentation audit remains red with byte-identical findings in both tracked-only snapshots. |

较早一次全量中，Memory 用例在「更多」菜单项出现前点击。共享导航助手已改为等待目标行可见。该用例单跑及之后两轮全量均通过。 / An earlier Memory test tried to press a menu item before it appeared. The shared navigation helper now waits for the target. The test passed in isolation and both subsequent suites.

桌面以 NSH 聊天正文 15 个逻辑点为基准，Web 以 CSS 点数换算。浏览器验证了输入框的计算样式，无法据此确认每个字形的实际字体。原生 Linux 通过 Pango 核对名称，别名可能回退。macOS 和 Windows 未实机测试。没有升级 NSH，也未运行托管 CI 或全量 Core 测试。联调复用本机已有的 `aleph-server`。

Desktop scales from a 15 logical point body. Web uses CSS points. Browser computed style does not prove glyph selection. Linux checks Pango family names and aliases may fall back. macOS and Windows remain unverified. NSH stayed pinned. Live checks used an existing local server binary. Hosted CI and the entire Core suite were outside this run.

最后用本轮打包的 Linux 桌面程序，关闭网络并经 IPC 启动。设置页显示缺失字体的回退提示。选择 Noto Sans CJK SC 与 20 pt 后重启，字体、字号及排版保留。命令将 Desktop 设为深色、TUI 设为 Jade，再重置 Desktop 字体。确认字号和字体均恢复系统继承，两个主题均未变。显式继承在本机记录中使用空字符串，避免下次导入覆盖重置。

The final Linux bundle started on IPC with Gateway networking disabled. Settings showed fallback for an unavailable face. Noto Sans CJK SC and 20 pt survived restart. Resetting Desktop fonts restored both system defaults without changing Dark or Jade. The store encodes explicit family inheritance as an empty string to prevent a later import from undoing the reset.

当前没有验证通过的终端热切换适配器。只有本机 Linux foot、两项都已设置、字体可用且有可恢复会话时才提供重开。仅指定一项、SSH、复用器及其他宿主只保存并报告限制。未用第二台物理机器实测远程 TUI。 / No terminal adapter claims live font switching. Local Linux foot needs an available family, explicit size and a resumable session. Partial settings, SSH, multiplexers and other hosts retain preferences with a limitation notice. No second physical machine was tested.

## 复现 / Reproduction

在独立工作树中运行，`BASE` 指向基线检出，`OUT` 为新的输出目录，`SERVER` 指向已构建的 Core，`WEB` 指向含 index.html 的 Web 包。需要 tmux、Python websockets、Node Playwright 和 Chromium。 / Use a baseline checkout, fresh output directory, built server and packaged Web root. The browser probe uses tmux, Python websockets, Playwright and Chromium.

```sh
cargo test --locked -p aleph-client -p aleph-tui -p shared-ui-logic -p aleph-panel-ui
cargo build --locked -p aleph-tui
nsh check interfaces/panel
nsh build interfaces/panel -o interfaces/panel/out-bundle
cargo test --locked -p aleph-nsh-shell --features tsx-panel --lib
node --test interfaces/panel/web/host.test.mjs
nsh test interfaces/panel -j1
python3 qa/nsh_prefs/surface_appearance.py --base "$BASE" --candidate . --out "$OUT/bench"
python3 qa/auto_mode_dual.py "$SERVER" "$OUT/dual"
python3 qa/nsh_prefs/appearance_live.py "$SERVER" target/debug/aleph-tui "$OUT/live" --web-dir "$WEB"
python3 scripts/doc_wiring_audit.py
git diff --check 73d303f437
```

本机未跟踪的证据在 `.superpowers/appearance/`。Web 打包使用该目录内的 Zig 0.14.1 提供缺失的 Clang 和归档工具，并对新包运行仓库的 nonce 修补脚本。 / Local receipts live under `.superpowers/appearance/`. The Web build used isolated Zig 0.14.1 compiler and archiver wrappers plus the repository nonce patch on a fresh output directory.

| 数据 / Evidence | 相对位置 / Relative location |
|---|---|
| 首轮、最终计时和构建 / Timings and builds | `pairs/`, `pairs2/`, `contrast0`, `contrast1`, `count.py`, `countlast` |
| 测试 / Test logs | `rustafter`, `bundleafter`, `checkfinal`, `cfgfinal`, `webfinal`, `full3`, `full4`, `full5`, `auditbase2`, `auditend3` |
| 联调与截图 / Integration and screenshots | `baseline.log`, `dualfinal.log`, `livepeer.log`, `livepeer/`, `render1/continued.png`, `render2/`, `renderfinal/` |
