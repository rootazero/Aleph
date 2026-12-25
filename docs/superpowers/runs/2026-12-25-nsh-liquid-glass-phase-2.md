# macOS 左栏、悬浮提问和选择器玻璃实测

2026-12-25，Apple Silicon，macOS 27.2.1，Rust 1.101.0，NSH 0.11.0，调试构建。对照为本地 `main` 的 `32218fb5b8`，沿用[首版场景](2026-12-25-nsh-liquid-glass.md)并重新构建两份同名宿主，使用同一份本地服务和每轮独立的新数据目录。未使用真实会话。[设计](../specs/2026-12-25-nsh-liquid-glass-phase-2-design.md) · [计划](../plans/2026-12-25-nsh-liquid-glass-phase-2.md)

## 能看到什么

同尺寸对照左为首版、右为二期。截图按逻辑尺寸缩小后并排保存。工作目录一图遮住了本机临时路径，原始截图仅在工作树保留。视频来自二期同一次连续录制，窗口为 1200 × 815，编码画布的高度补至 816。

![左栏同时显示当前会话和悬浮行](assets/2026-12-25-nsh-liquid-glass-phase-2/light-history.webp)

[悬浮与离开](assets/2026-12-25-nsh-liquid-glass-phase-2/hover.mp4) · [正文经过顶部提问](assets/2026-12-25-nsh-liquid-glass-phase-2/prompt.mp4) · [打开、滚动与关闭选择器](assets/2026-12-25-nsh-liquid-glass-phase-2/selector.mp4) · [各场景实测数据](assets/2026-12-25-nsh-liquid-glass-phase-2/scenes.json)

| 场景 | 可复核证据 |
| --- | --- |
| 浅色磨砂 | [初态](assets/2026-12-25-nsh-liquid-glass-phase-2/light-rest.webp) · [离开](assets/2026-12-25-nsh-liquid-glass-phase-2/light-leave.webp) · [滚动](assets/2026-12-25-nsh-liquid-glass-phase-2/light-moved.webp) · [展开工作区](assets/2026-12-25-nsh-liquid-glass-phase-2/light-workspace.webp) · [跳回原文](assets/2026-12-25-nsh-liquid-glass-phase-2/light-jump.webp) |
| 选择器 | [打开前](assets/2026-12-25-nsh-liquid-glass-phase-2/light-closed.webp) · [模式](assets/2026-12-25-nsh-liquid-glass-phase-2/light-mode.webp) · [滚动](assets/2026-12-25-nsh-liquid-glass-phase-2/light-options.webp) · [关闭](assets/2026-12-25-nsh-liquid-glass-phase-2/light-restored.webp) |
| 设置与模块 | [起始日期](assets/2026-12-25-nsh-liquid-glass-phase-2/light-calendar.webp) · [关闭日历](assets/2026-12-25-nsh-liquid-glass-phase-2/light-archive-closed.webp) · [日志级别](assets/2026-12-25-nsh-liquid-glass-phase-2/light-level.webp) · [关闭列表](assets/2026-12-25-nsh-liquid-glass-phase-2/light-logs-closed.webp) |
| 深色通透 | [悬浮](assets/2026-12-25-nsh-liquid-glass-phase-2/dark-history.webp) · [提问](assets/2026-12-25-nsh-liquid-glass-phase-2/dark-moved.webp) · [模式](assets/2026-12-25-nsh-liquid-glass-phase-2/dark-mode.webp) · [日历](assets/2026-12-25-nsh-liquid-glass-phase-2/dark-calendar.webp) · [日志](assets/2026-12-25-nsh-liquid-glass-phase-2/dark-level.webp) |
| 浅色实色 | [输入提示和悬浮](assets/2026-12-25-nsh-liquid-glass-phase-2/solid-history.webp) · [提问](assets/2026-12-25-nsh-liquid-glass-phase-2/solid-moved.webp) · [模式](assets/2026-12-25-nsh-liquid-glass-phase-2/solid-mode.webp) · [日历](assets/2026-12-25-nsh-liquid-glass-phase-2/solid-calendar.webp) · [日志](assets/2026-12-25-nsh-liquid-glass-phase-2/solid-level.webp) |
| 125% 字号、另加 1,000 份会话记录 | [滚动列表](assets/2026-12-25-nsh-liquid-glass-phase-2/large-scrolled.webp) · [折叠](assets/2026-12-25-nsh-liquid-glass-phase-2/large-collapsed.webp) · [重开](assets/2026-12-25-nsh-liquid-glass-phase-2/large-expanded.webp) · [880 × 620](assets/2026-12-25-nsh-liquid-glass-phase-2/large-narrow.webp) |

首版聊天页是输入框、六个工具、左侧标题按钮、右侧按钮组合计 9 块。二期再加一块导航底板和一块可跳转的提问。额外记录由双智能体夹具生成，不能把磁盘记录数当作可见行数。默认和长列表均为 11，滚动左栏或改变悬浮行不增加视图，折叠左栏后为 10。新增底部按钮后，正文向上滚动时为 12，点击悬浮提问后顶部提问消隐且底部按钮出现，预期为 11。展开模式菜单为 12，关闭恢复 11。设置和日志页只有导航底板，展开后 1→2→1。实色各阶段均为 0。

同一条提问的位置和无障碍文本不变，滚动正文时，浅色、深色提问内部变化的截图像素分别从 0 增至 12,215、23,048。实色为 0。选择器依次检查触发器、可见选项、变化区域、原生视图数量和关闭恢复。自绘弹窗有时不出现在主窗口辅助功能树中，图像变化与堆计数需要结合实拍核对。

## 跳到底部

![浅色、深色、实色下的单箭头](assets/2026-12-25-nsh-liquid-glass-phase-2/bottom.png)

原先按钮把快捷键标签也绘制出来，macOS 上会出现两个额外符号。现在只绘制一枚向下箭头。提示保留操作名称、消息数和快捷键。脚本增加 `--bottom`，使用真实窗口向上滚动，再点击并校验画面复位。[三组数据](assets/2026-12-25-nsh-liquid-glass-phase-2/bottom.json) 记录到相同的 36 × 36 点位置 (1069, 650)。浅色与深色磨砂均为 11 → 12 → 11，实色均为 0。截图后补回消息计数的辅助功能动态通知，未实测 VoiceOver。其余章节更早的实拍保留当时的按钮外观。

## 同位语音与发送

![从左至右为空框、输入 12、清空后的实拍](assets/2026-12-25-nsh-liquid-glass-phase-2/action.png)

[实窗读数](assets/2026-12-25-nsh-liquid-glass-phase-2/action.json) 来自浅色和深色磨砂西湖场景。每种外观下三次都只有一个操作目标，左上角 (1058.5, 745)，36 × 36 点，输入框不动，原生玻璃均为 11 个。按钮共用输入栏玻璃。旧语音画布只有 20 点，改为 36 点。用户选定 B 版实心内凹箭头，取消原来的直杆、投影和蓝紫底色。浅色外观为石墨圆面白箭头，深色外观反转明暗。彩球有色像素占按钮方形区域约 70% 至 72%，箭头占中心 22 点方形约 34%。检查同时采样箭尖、双翼和底部留白。只在固定场景用上述区域检查，避免把命中框大小当作视觉大小。

复测用下方场景命令加 `--action`，单独运行，不与 `--stress` 同用。同位按钮实拍宿主摘要前缀为 `0b3fa52f`。桌面争用前台、窗口身份不一致和测试中切离聊天页的轮次均已废弃，桌面空闲后使用新夹具采集成功。实测提交数字和删除，发送完成、长按与停止由测试宿主验证。

独立审查复现了语音菜单打开时，生成任务的停止按钮被隐藏的问题。语音组件现在保持挂载，触发器随运行状态显示停止，只有主动按下停止才向该任务提交一次中断。模式菜单重开后用 Tab 遍历默认、聊天和工作三个按钮，回车选中工作。该自绘菜单未实现方向键遍历，标准单选的方向键与回车另有测试。来源提问移除后不打断自动跟随，也不改变滚动位置。

### 空白页与会话页的颜色、窗口尺寸

![从左到右为空白页、仅打开会话、再设置标准尺寸](assets/2026-12-25-nsh-liquid-glass-phase-2/start-probe.png)

将 `desktop_light_macos.py` 的操作顺序反转，在同一进程里先打开会话，再调整窗口。空白页提示“@main 不可用”，语音按钮的辅助功能可用状态为假，使用 40% 不透明度。单独选择西湖会话后可用状态为真，颜色恢复。两次窗口均为 1180 × 800 点，按钮均在 (1039.5, 730)，大小为 36 点。只有脚本执行 `session_restart_ax size` 后窗口才变为 1200 × 815 点。日常使用中会话不可用、发送中或恢复中也可能显示较淡的禁用状态。

## 选择器清单与操作边界

选择器清单检查覆盖命名导入的组件别名、`Choices` 后缀和 JSX 字符串表达式中的列表角色。静态扫描无法证明任意动态生成的界面均已分类。压力场景给目录、模型、权限和主题各设三处文字采样区域，复核开合前后原生视图数和截图恢复。使用两版各四张原图交叉验证，8 组正确样本通过，24 组替换成其他弹窗的样本均未通过。

运行 `python3 -B scripts/check_nsh_selectors.py --json` 可定位每个文件、行号、用途和分类。以下按触发方式汇总。21 处单选、3 处日期、5 处 PanelPopover 和 6 处 ComposerPopover 有嵌套关系。共享控件的结果只证明共用路径，未逐页实测的入口不能据此推定通过。

| 入口 | 打开和关闭路径 | 本轮证据 |
| --- | --- | --- |
| 服务器日志级别、行数 | PanelSelect，Tab 定位，回车展开，方向键选择，Escape 取消 | 级别实窗开合。测试宿主验证指针打开后取消、回车重开、方向键和一次提交。行数未单独实拍 |
| AgentManage 模板、AgentSettings 主模型、Agents 分类及默认智能体、计划任务智能体、TeamDirectory 模板 | 同一 PanelSelect 触发器及选项层 | 源码清单和共享测试，未逐项实窗操作 |
| Teams、RunActivity 的证据选择，UsageMetrics 团队、范围、时间段 | 同上 | 共享测试，未逐项实窗操作 |
| ChannelAgentBinding、DiscordChannelSettings、GatewayChannels、GatewayCredentials | 绑定、服务器、动态字段、配对链接均由 PanelSelect 处理 | 共享测试，未逐项实窗操作 |
| GatewayGeneration 音色及格式、GatewaySecurityEditors 严重性及动作 | 同上 | 共享测试，未逐项实窗操作 |
| 会话历史起止日期、计划任务日期时间 | PanelDatePicker 日历，保留原来的日期、时间与禁用规则 | 起始日期实窗开合，结束日期和时分秒未单独实拍 |
| 工作目录、模型、模式、执行权限 | ComposerPopover 到 PanelPopover，关闭返回触发器，外点让新目标接管 | [工作目录](assets/2026-12-25-nsh-liquid-glass-phase-2/large-directory.webp) · [模型加载失败](assets/2026-12-25-nsh-liquid-glass-phase-2/large-model.webp) · [权限](assets/2026-12-25-nsh-liquid-glass-phase-2/large-permission.webp)。模式实窗连开三次，测试覆盖取消和快速重开。未验证成功请求远端模型 |
| 推理、语音 | 同一工具浮层，保留原有键盘、短按、长按行为 | Panel 自动测试，未实窗录音或调用模型 |
| 成员、主题、服务商协议 | PanelPopover。成员勾选保留组合输入，主题和协议保留各自确认路径 | [聊天主题开合](assets/2026-12-25-nsh-liquid-glass-phase-2/large-theme.webp)。成员、普通侧栏主题和协议未单独实拍 |
| 提及、团队候选、斜杠命令、供应商预设、其他内嵌 PanelFloat | 随内容展开，沿用页面键盘路径 | 代码核对，未新增独立浮层 |
| 更多、会话操作、系统文件框、确认框和卡片 | 导航、动作、系统或模态界面 | 不使用选择器材质。未新增通知或消息操作玻璃 |

## 性能与取舍

加入底部按钮后的[最终三轮交替数据](assets/2026-12-25-nsh-liquid-glass-phase-2/bottom-timing.json) 每轮每版各两次，以下取各版六次测量的中位数。滚动 P50 / P95 从 17.21 / 18.61 变为 17.29 / 20.91 ms，按键从 27.36 / 38.35 变为 27.45 / 41.58 ms。长帧和丢帧均为 0。宿主 CPU 从 24.61% 变为 22.82%，峰值内存从 233.09 变为 235.50 MiB。

最初检查误以为恢复宽窗后仍在消息末尾，12 份原始数据均标记失败。逐份比对滚动前和恢复宽窗后的辅助功能快照，确认后者均出现跳转按钮。补回归后按场景重新验证全部原始数据，保留原标记。首版此时应为 9 → 9，二期应为 11 → 12。修正脚本后从头重跑一组首版和二期，均直接通过。点击返回末尾的专项测试另行验证。

以下为开发过程中各阶段数据。

下表记录按钮合并前的[原始按键样本和各轮统计](assets/2026-12-25-nsh-liquid-glass-phase-2/timing.json)。每轮首版先跑，二期随后，三轮均使用浅色磨砂、四倍长度的西湖对话。表中每格取三次测量的中位数。P50 和 P95 分别代表中位和第 95 百分位，输入从投递按键到输入区首帧可见变化。CPU 为宿主进程采样期间 CPU 时间占墙钟时间的比例，100% 对应一个核心。窗口失配、20 次按键缺任一可见响应或帧序列无效的采集不进统计，保留失败记录在本机。没有控制机器上其他任务的负载，不能外推到发行构建。

| 指标 | 首版 | 二期 |
| --- | ---: | ---: |
| 滚动帧间隔 P50（ms） | 17.22 | 17.31 |
| 滚动帧间隔 P95（ms） | 19.49 | 21.29 |
| 输入 P50（ms） | 20.04 | 30.86 |
| 输入 P95（ms） | 37.86 | 42.49 |
| 超过 33.4 ms 的滚动帧数 | 0 | 0 |
| 采集掉帧数 | 0 | 0 |
| CPU（%） | 24.66 | 24.44 |
| 峰值内存（MiB） | 211.28 | 211.89 |

[合并按钮后、替换箭头前的三轮复测](assets/2026-12-25-nsh-liquid-glass-phase-2/action-timing.json) 中，滚动 P95 从 18.84 增至 20.71 ms，输入 P50 从 27.57 降至 23.03 ms。两批测量输入延迟的变化方向不同，无法把差异归因于按钮本身。

换成 B 版后、加入底部玻璃按钮前，[三轮交替复测](assets/2026-12-25-nsh-liquid-glass-phase-2/arrow-timing.json) 的滚动 P95 为 18.91 → 20.81 ms，按键 P50 为 28.99 → 26.63 ms，P95 为 39.43 → 40.99 ms，未采到长帧或掉帧。

点击模式按钮到首帧变化的 P50 / P95，浅色从 70.32 / 75.77 ms 到 91.47 / 97.07 ms，深色从 66.42 / 67.56 ms 到 88.36 / 94.55 ms。会话悬浮的浅色值从 45.90 / 55.46 ms 到 55.89 / 61.70 ms，深色从 53.53 / 54.20 ms 到 43.33 / 60.07 ms。每种外观每项只有 3 次事件，尾部分位只用于定位问题。实色弹窗没有同样的持续增幅，创建浮层材质有额外成本。

**输入延迟增加。** 初次三轮输入 P50 从 23.03 增至 27.99 ms。随后用同构建的临时变体逐项关闭材质，完整二期为 28.64 ms，仅去掉左栏为 20.36 ms，仅去掉顶部提问为 24.72 ms，两者都去掉为 21.85 ms，首版为 22.64 ms。单轮对照指向大面积左栏合成开销，尚未定位到 AppKit 内部具体环节。让滚动内容与独立底板成为同级视图仍达 27.99 ms，已移除该实验结构。保留用户选定的整栏原生玻璃。后续优先用 Instruments 分离窗口合成与宿主提交耗时，再决定是否接受材质取舍。没有实现百倍提速或生产代码减半。

最终代码提交 `6f0aed1a7b` 相对 `32218fb5b8` 的生产代码增加 224 行、删除 94 行，测试及检查脚本增加 1038 行、删除 53 行，CI 增加 8 行、删除 1 行。依赖和生成代码没有变化。

截至同位按钮实施前，按 `git diff --numstat 32218fb5b8` 统计，生产 TSX 15 个文件增加 140 行、删除 63 行，净增 77 行。测试与检查脚本增加 789 行、删除 31 行，CI 增加 8 行、删除 1 行。设计、计划、实测和参考文档合计增加 337 行、删除 2 行。另有 35 张对照图、3 段视频和 2 份数据文件。未更改依赖、生成代码或平台补丁。

## 验证和复现

本轮观察到三种容易误判的情况。滚动和尺寸变化后辅助功能、窗口服务与录制画面偶尔不同步。只重读同一进程和窗口的快照，不重复输入动作，失去窗口或响应不全就废弃整次采样。窄窗不能靠纵坐标数工具，实色也没有玻璃专用标识，改用六个独立标识或对应无障碍名称。夹具原有的数字 `font_scale` 只描述几何比例，原生字号单独传入 `text_size` 并读回，否则系统会忽略无效偏好。相关错误均有自动检查。

macOS 浮动输入提示原来仅在玻璃开启时加强前景，首版浅色实色实测 3.41∶1。二期统一使用 75% 前景，浅色实色 7.81∶1、浅色磨砂 7.66∶1、深色通透 6.22∶1。对应四个带文字工具的最低值为 17.76、16.58、9.76。数值按固定中文字形区域的像素亮度估计，不代表任意背景上的最差值。旧宿主实色复验会在保存图像后因对比度不足退出 1，不能当作通过。浅色和深色实拍取自修正实色提示之前的二期构建，实色实拍与按钮合并前最后一轮性能对照使用修正后的构建。构建摘要见各数据文件。

| 检查 | 本机结果 |
| --- | --- |
| 独立组件检查、脚本测试、聊天 QA | 组件 4 项通过，脚本 10 项通过，聊天 QA 242 项中跳过 24 项，失败 0 |
| Panel | B 版全量 1,671 项通过，Web 宿主 61 项通过。更早一轮有两项语音测试仍要求双按钮，已按平台更新，另有一项仪表盘超时，单独复测与完整重跑都通过。底部按钮为后续增补，相关交互复测 18 项通过。打包和类型检查通过 |
| Rust 与 Web | 样式守卫 4 项通过，宿主 152 + 8 + 2 项通过、忽略 1 项。服务与桌面宿主锁定构建通过，Web 使用 wasm-bindgen 0.2.129 完成打包 |

```sh
python3 -B scripts/check_nsh_glass.py
python3 -B scripts/check_nsh_selectors.py --json
python3 -B -m unittest scripts.tests.test_nsh_version scripts.tests.test_check_nsh_glass scripts.tests.test_check_nsh_selectors scripts.tests.test_patch_nsh_web_nonce
python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_*.py'
just panel-tsx-test
just panel-tsx-bundle
cargo test --locked -p aleph-panel-ui --test style_guard
cargo test --locked -p aleph-nsh-shell --features tsx-panel
bash scripts/nsh_web_package.sh --stage-core
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel
python3 -B qa/nsh_s3_chat/desktop_light.py --help
python3 -B qa/nsh_s3_chat/glass_macos.py --help
python3 -B qa/nsh_s3_chat/glass_scenes.py --help
```

如果把临时目录放在工作树内，脚本单测中的模拟 Rust 项目可能向上找到仓库工作区。本次仅在该组单测设置 `CARGO_HOME="$TMPDIR"`。实机需要解锁桌面、辅助功能与屏幕录制权限，保留同名的首版和二期二进制。先在首版执行打包与构建，复制宿主后再构建二期。以下为 Bash 复测示例。使用全新输出路径，避免覆盖已存在的样本。

```bash
set -e
root="$PWD/target/phase2"
server="$PWD/target/debug/aleph-server"
run=$(mktemp -d "$root/replay.XXXXXX")
for round in 1 2 3; do
  for build in v1 final; do
    shell="$root/$build/aleph-nsh-shell"
    flags=()
    if [[ $build == v1 ]]; then flags+=(--v1); fi
    (
      export ALEPH_QA_DATA_DIR="$run"
      ALEPH_QA_IPC_DIR=$(mktemp -d /private/tmp/nsh-qa-glass-XXXXXXXX)
      export ALEPH_QA_IPC_DIR
      trap 'if [[ -S "$ALEPH_QA_IPC_DIR/gw.sock" ]]; then unlink "$ALEPH_QA_IPC_DIR/gw.sock"; fi; rmdir "$ALEPH_QA_IPC_DIR"' EXIT
      python3 -B qa/nsh_s3_chat/glass_macos.py --server "$server" --shell "$shell" \
        --out "$run/$build-$round" "${flags[@]}"
    )
  done
done
for build in final v1; do
  flags=()
  if [[ $build == v1 ]]; then flags+=(--v1); fi
  for mode in light dark stress solid; do
    opts=()
    case $mode in
      dark) opts+=(--theme dark --material clear) ;;
      stress) opts+=(--stress) ;;
      solid) opts+=(--material solid) ;;
    esac
    python3 -B qa/nsh_s3_chat/glass_scenes.py --server "$server" \
      --shell "$root/$build/aleph-nsh-shell" --out "$run/$build-$mode" "${flags[@]}" "${opts[@]}"
  done
done
```

### 尚未实测

真实鼠标拖动标题栏、VoiceOver 逐项朗读、系统减少透明度、真实输入法候选窗、贴屏幕边缘的每种翻转方向、失焦和快速跨窗口切换仍需人工复核。使用的是系统合成指针事件和辅助功能操作。测试宿主验证了部分键盘、组合输入、焦点和来源键行为。没有更改系统偏好，没有在旧 macOS、Windows、Linux 或触屏实机验证，也没有运行远程 CI。
