# 2026-12-24 国际化合并后的桌面对话实测

Mac 双主题稳态各 53/53，Panel 全量 1581/1581。**暂不签署三端验收。** Windows-test 工作区无法容纳目标高度，短窗两条纯色断言仍失败。Debian 2× 已观察到折返，但有两次发布版未返回，缺少当次 GTK 派发证据。Windows 合并时的三个超时没有再现，原因未定。此次只修改探针、回归、CI 和资料。

## 来源与重建

以下哈希按采集时记录。远端历史重写后，复验可用 `79247d4325` 作为主线起点，产品代码与原起点一致。`git range-diff` 确认九个补丁逐项等价，原审查终点 `1f32c21f7e` 对应 `8b6eec9adb`，修正后 `80b245af58` 对应 `752d68048a`。

本地 main 与单独获取的 origin/main 均为 `da1862e1cb3af067a6529384dc21da568b98d01d`。新工作树 `.worktrees/mac-chat-1224`，分支 `codex/mac-chat-1224`。skills `eaf2d59234501b91021bd826a0f8a941b7a94da3`、plugins `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 与 gitlink 一致。两台 VM 使用同源归档和 Mac 原包。历史 [P15 整合](2026-12-22-desktop-integration.md)和 [P16](2026-12-23-desktop-p16.md) 仅供对照。沿用 C 分段历史的持久化取舍，不推断速度排名。

Mac mini M4，16 GiB，macOS 27.2.1 (26B131)，arm64，Rust 1.99.1，NSH 0.10.0 (138a434)。[预检](assets/2026-12-24-desktop-mac/mac/access.log)依次为解锁控制台、辅助功能、事件投递、录屏及可见工作区。仅操作隔离测试身份的本地网关和窗口，未调整系统设置。

```sh
graphify update interfaces/panel/modules/chat
just panel-tsx-bundle
cargo build --locked --release --bin aleph-server
cargo build --locked --release -p aleph-nsh-shell --features tsx-panel
```

整 Panel 离线图谱在 200/300 时遇到执行器 600 秒限制，缩到聊天模块后重建 96 个文件，9 个未提取到符号，1079 个节点、2745 条边。首次冷编译网关和 stale 筛选也被执行器中止，未计入用例失败。打包 179 秒，续跑网关 8802 秒、宿主 190 秒。同期另有其他工作树编译，本轮曾暂停自己的构建释放资源，不能用这些耗时推算优化幅度。[原始 SHA-256、字节数与偏移](assets/2026-12-24-desktop-mac/mac/hashes.log)来自工作树 `target/release` 和 `interfaces/panel/out-bundle`。将宿主读为字节串，逐一用 `host.index(path.read_bytes())` 搜索完整文件。JS 4,277,528 字节，偏移 30,762,616。能力清单 1,067 字节，偏移 35,040,144。

## Mac 实窗

[浅色选帧](assets/2026-12-24-desktop-mac/mac/light/frame-0.png) · [检查](assets/2026-12-24-desktop-mac/mac/light/report.json) · [深色选帧](assets/2026-12-24-desktop-mac/mac/dark/frame-4.png) · [检查](assets/2026-12-24-desktop-mac/mac/dark/report.json)。每色保存 8 张 2× 原始帧、帧哈希、布局、主题、事件与 AX 前后快照。报告中绝对路径是采集时位置，按文件名在同目录找原帧。光标隐藏、控制区避让、工具及末条操作可见等检查通过。原生采集退出均为 0，浅 39 秒、深 34 秒。

```sh
set -eu
out=$(mktemp -d /tmp/aleph-chat.XXXXXXXX)
export TMPDIR="$out"
swiftc -module-cache-path "$out/swift-cache" qa/nsh_s3_chat/p16_mac.swift -o "$out/p16_mac"
for t in light dark; do
  set -- --theme "$t" --server "$PWD/target/release/aleph-server" --shell "$PWD/target/release/aleph-nsh-shell"
  python3 -B qa/nsh_s3_chat/desktop_light.py --platform macos "$@" --out "$out/pixel-$t"
  python3 -B qa/nsh_s3_chat/p16_mac.py --pixels "$@" --out "$out/ax-$t"
done
```

交互首轮两色均退出 1，工作树上级目录未通过 IPC 校验。改用私有临时根后两色仍退出 1，标准窗上滚 35 点使第一条提问进入可见区，悬浮按钮消失，无法作同按钮比较。标准窗改为 12 点，短窗保留 35 点。第三轮 [浅](assets/2026-12-24-desktop-mac/mac/light/first.json) 99 秒、[深](assets/2026-12-24-desktop-mac/mac/dark/first.json) 95 秒，均退出 0。增加远离边界对照后，[浅色 76 状态](assets/2026-12-24-desktop-mac/mac/light/ax/states.json) 96 秒、[深色 76 状态](assets/2026-12-24-desktop-mac/mac/dark/ax/states.json) 101 秒，均退出 0。最终位置断言在该批归档上重放。

- 1200 × 815 末条下缘和可见底部为 610/694，1200 × 560 为 355/439。980 × 815 每色连续开合 20 次，展开约 580/664，收起 610/694，无人工回底、无回底按钮。[浅色逐轮](assets/2026-12-24-desktop-mac/mac/light/ax/cycles.json)与[深色逐轮](assets/2026-12-24-desktop-mac/mac/dark/ax/cycles.json)均无失败。悬浮条切换、点回原文、草稿 123 退格至 12、通知开关与还原通过。重启提示让位仅由无界面测试验证。
- 主动上滚 145 点，第二条 y 从 −63 到 82。收起至 96，与收起布局贴底坐标相同。重开换行高度恢复为 53，首条、第二条、末条仍整体下移 14 点，连续四次重开均为 96。再上滚 35 点，关前、收起、重开均为 131。两组回底键一直可见。支持滚动范围收缩时位置受限的解释，仍有首次偏移，未证明内部滚动算法。回放注入远离边界的 14 点漂移会失败。
- 左右完全收起或展开的目标左缘实测为 85、764。浅色两键采样为 216 → 124.5 → 216、1164 → 1013.5 → 1164，深色为 216 → 124.5 → 216、1164 → 1061.5 → 1164。各色 `ax` 下的 `left-events.json` 与 `right-events.json` 包含第二击前后轨迹。均未靠恢复操作通过。AX 采样仍有帧间空隙。
- 原 x∈[370,1060) 的 y=34、35 两行在两个高度、两色均不纯。标准按钮 x∈[810,1105)，短窗 x∈[774.5,1105)，y∈[4,36)。原范围和延伸至按钮右缘的范围均无按钮外异色，滚动前后变化像素数为 0。仅说明这些样本未检出正文透出。详见各色 `ax` 下的 `regular-rows.json`、`short-rows.json` 和四张对照图。反例在 2× 图的按钮内外各改一个物理像素，保留原纯色失败。

## Panel 超时与回归

Windows 合并树 `86ceb191809d973953402e5f70fa4e81d55b028b` 曾 1578/1581，耗时 66 分 55 秒。旧读在第一父提交对照也超时，顺序组另有 stale work 间歇超时。Windows-test 无原 D 盘日志。此前 P16 的 1547 项和本轮分开统计。[逐次耗时及临时诊断](assets/2026-12-24-desktop-mac/panel/timings.log)中各组首行为名称、退出码、墙钟秒数，`QA_STEP` 为进程内毫秒时间戳。

| Mac 未插桩用例 | 首轮秒 | 全量秒 | 追加三轮秒 |
|---|---:|---:|---|
| 旧响应 | 5.1 | 2.8 | 3.6、3.5、3.6 |
| light first | 5.1 | 3.4 | 4.0、4.0、4.0 |
| terminal first | 3.4 | 3.5 | 3.4、3.4、3.4 |
| missing | 3.5 | 3.4 | 3.5、3.4、3.4 |
| stale work | 3.4 | 3.4 | 3.4、3.4、3.4 |

`App.test.tsx` 的 `deferredReply` 进入处理函数才发出 started。NSH 138a434 的 [module.rs](https://github.com/longbridge/nsh/blob/138a434/crates/nsh-testing/src/module.rs) 先记录再入队，`serve` 等待异步处理函数。[run.rs](https://github.com/longbridge/nsh/blob/138a434/crates/nsh-testing/src/run.rs#L1405) 对整个测试体应用默认 30 秒时限。记录可见不能证明处理函数已挂起。理论上后一步若接走前一步未释放的请求，可能互等，本轮没有观察到该交错。

临时在两个测试的请求入口、等待前后、释放与断言前记录 `performance.now()`，加 `--verbose` 各跑一轮后移除。旧模型请求在 1327 ms 挂起，新会话读取在 1780 ms，3376 ms 才释放旧响应，输入后仍为 Low。light first 的 limit=1 与完成历史先后在 2042、2082 ms 挂起，先放轻量响应，观察 Ask 后在 4085 ms 放行完成响应。其余分支的 Confirmed answer、选项与告警断言均通过。未定位到稳定产品错误，不改等待时限、会话或渲染逻辑。

```sh
for f in 'thinking_picker stale read cannot overwrite' 'first mode saved at completion' 'desktop light pinned prompt' 'reopening the workspace at 980' 'manual reading counts'; do
  nsh test interfaces/panel --filter "$f"
done
just panel-tsx-test
nsh check interfaces/panel
node --test interfaces/panel/web/host.test.mjs
(cd qa/nsh_s3_chat && python3 -B -m unittest test_desktop_light test_desktop_light_linux test_desktop_light_macos test_desktop_light_windows test_sidebar_reverse_linux)
python3 -B -m unittest qa.test_workbench_docs
git diff --check 79247d4325..752d68048a
```

五个筛选各通过 1、4、2、1、1 项。全量命令 1749 秒，其中 NSH 28 分 55 秒，类型检查通过，Node 61/61，另跑两项均成功。保留 `TranscriptList.tsx`、`transcriptFollow.ts`、`transcriptFollow.test.ts` 的 196 → 250 → 223 → 196 二次测高和主动上滚反例。桌面 QA 首次 69 项因 P16 英文回放出现一错一失败，明确历史标签后依次通过 70、72、73 项。新旧语言、重复标签、回底键和阅读漂移反例均先验证失败。未改 Web、会话或活动读取，未重跑双窗交接。

## 独立审查与复验

对 `da1862e1cb..1f32c21f7e` 审查发现两个回放漏判，均已先复现再修正。

- 将 `away-closed` 换成 `up-reflow`，回底键仍可见，重开后恢复原位置，旧回放接受。现检查中间状态的工作区、视口、第二条 y 及其与贴底基线的距离。新增截图回放直接读取 8 张滚动对照 PNG，核对按钮和正文位移，复算两行像素，并确认去掉四边各 32 个物理像素后内部 alpha 全为 255。该值描述合成后的窗口，不代表按钮图层本身不透明。
- 在发布浅色 1× 第一条正常折返样本中，把触发后第一帧改为收起端，保留原分类。旧回放接受，修正后拒绝。现在从原始帧重算触发位置、最低值、终点、结束时间和类别。CI 覆盖 198 轮，含先导 6 轮。按 Linux 报告用两份新解包目录分别回放，旧版四份结果一致，新版仅改变上述 88 个视口。曾复用同一目录导致 FFmpeg 拒绝覆盖旧视频，已修正复现命令。
- 新增图片回放后桌面 QA 74/74，审查修正后 76/76（57.076 秒）。文档测试 3/3，70 个本地链接及两色 16 张原帧哈希通过。CI 工作流只扩充路径触发范围，未运行远端 CI。

## 跨端边界

- [Debian 逐轮记录、诊断及重放](assets/2026-12-24-desktop-mac/linux/linux.md)。网关首轮内存耗尽，临时交换文件辅助重试成功。2× 发布版 48 轮中 7 次中途折返、16 次晚返、2 次未返回、23 次未触发。独立诊断 96 轮中唯一未返回确认未命中，不能代替发布版归因。减弱动效 48/48，四组各 20 轮保持贴底。修复重复标签后重放 200 状态，恰好 88 个原始视口由空变为独立回放坐标，其他字段与三份结果不变。
- [Windows 截图、原始退出码与定向复验](assets/2026-12-24-desktop-mac/windows/windows.md)。同版 CLI 两轮各 5/5，未跑 Windows 全量。工作区 1280 × 752，标准客户区仅 1200 × 743，两色未评分。短窗两色均 34/36，偏色均在按钮内。需在足够高的交互桌面复验，保留两条失败。
- 两台 VM 的专用目录、进程、临时交换文件和计划任务已按各端报告清理。未测 Wayland、分数缩放、系统 DPI 切换、物理输入法完整预编辑、麦克风实录、真实模型或安装包升级。
