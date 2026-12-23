# Aleph 桌面聊天改版的实窗验证

合入工作台与工作流改动后的三端验证、悬浮提问截图、双窗口配额测试和未测范围见[主线整合验收](2026-12-22-desktop-integration.md)。

[单聊换人的五版实测与选型](2026-12-22-agent-handoff.md)记录了 C 版的选择理由、普通聊天的前后对照、性能目标差距和复算方法。下面按构建版本区分桌面实测范围。

## 原生窗口对照

首轮桌面宿主取 `9abc615f9b3c` 对应的 NSH 发布构建。macOS 和 Linux 使用 `25f79e09ea` 的调试版 Gateway，Linux 经隔离套接字转发。Windows 使用旧版 Gateway。下表保留首轮 macOS 叠图，Linux 几何数据取后续本机复测。各平台完整发布版还需在同一提交上重测。

| 主题 | A 版基准 | macOS 实窗 | 半透明叠图 | 像素差异 | 几何及场景检查 |
| --- | --- | --- | --- | --- | --- |
| 浅色 | [原型](../specs/assets/2026-12-20-desktop-chat-a-light.png) | [窗口](assets/2026-12-20-desktop-chat/macos-light.png) | [叠图](assets/2026-12-20-desktop-chat/macos-light-overlay.png) | [差异](assets/2026-12-20-desktop-chat/macos-light-diff.png) | [52 项通过](assets/2026-12-20-desktop-chat/macos-light.json) |
| 深色 | [原型](../specs/assets/2026-12-20-desktop-chat-a-dark.png) | [窗口](assets/2026-12-20-desktop-chat/macos-dark.png) | [叠图](assets/2026-12-20-desktop-chat/macos-dark-overlay.png) | [差异](assets/2026-12-20-desktop-chat/macos-dark-diff.png) | [52 项通过](assets/2026-12-20-desktop-chat/macos-dark.json) |

测量使用完整的 2400 × 1630 截图，表中图片缩放到逻辑尺寸以便阅读。JSON 保留原始截图的 SHA-256。四条测试消息使对话可以滚动到末尾。路线使用真实的聊天文本显示。侧栏中形如 `agent:main:main:s119` 的条目来自仅写入元数据、缺少标题和首条正文的历史测试数据。

| 条件 | 左栏宽 | 对话区宽 | 输入框宽 × 高 | 末条操作与工具排间距 |
| --- | ---: | ---: | ---: | ---: |
| A 版，1200 × 815 | 252 | 948 | 758.39 × 56 | 48.17 |
| macOS 浅色，1200 × 815 | 252 | 948 | 758 × 55 | 48 |
| macOS 深色，1200 × 815 | 252 | 948 | 758 × 56 | 48 |
| Windows 浅色与深色，1200 × 720 | 252 | 948 | 未测外框 | 48 |
| Linux 浅色，1200 × 815 | 252 | 946 | 757 × 55 | 48 |
| Linux 深色，1200 × 815 | 252 | 946 | 757 × 56 | 48 |

- macOS 两种主题的对话视口均从窗口顶缘延伸到底缘。原生窗口键直接落在左栏背景上。输入框中心在横坐标 726。浅色底边距 25，深色 24。
- Windows 测试机的工作区为 1280 × 752，未能采集标准高度。通知和折叠按钮左缘分别位于 998、1026，系统激活水印影响发送区域的像素检查。此处只计入可读的控件位置。
- Linux 外窗的客户区为 1198 × 813。最初正文宽 757、输入框宽 756，后者比原型窄 2.39，超出 2 个逻辑像素的容差。统一取整后两者均为 757，误差 1.39。整个过程沿用原容差和外窗尺寸。

## 本机复测

macOS 用 `302ff8445f` 的发布宿主和 D 版 `094ce76db96e` 的发布服务重测，两种主题各通过 52 项。双方的 Panel 和宿主源码一致。此处验证界面，不据此选择后端。

[macOS 动态采样](assets/2026-12-20-desktop-chat/macos-motion.json)记录了八段操作，包括动画途中反向。左栏收起时，折叠键中心从横坐标 230 移至 99 点。右栏展开时，通知键从 1136 移至 736 点，折叠键从 1164 移至 764 点。838 次采样中有 3 次读数跨帧，其余 835 次两键中心始终相距 28 点。输入 `1` 后把窗口缩至 980 点宽，继续输入 `2`，恢复至 1200 点宽再输入 `3`，草稿为 `123`。

Debian 使用 `86465b59de8c` 的发布宿主和 `e4820069a6a3` 的本机低优化服务。两套实窗在独立 Xvfb 会话内各通过 54 项。[浅色窗口](assets/2026-12-20-desktop-chat/linux-light.png)及[检查记录](assets/2026-12-20-desktop-chat/linux-light.json)、[深色窗口](assets/2026-12-20-desktop-chat/linux-dark.png)及[检查记录](assets/2026-12-20-desktop-chat/linux-dark.json)包含实际布局和二进制摘要。该服务只用于功能和布局验证。

用键盘完成四轮发送，并比对本机模型替身收到的内容和历史作者。第一条发给 `main`。通过 [输入框的 @ 列表](assets/2026-12-20-desktop-chat/linux-picker.png)选中 `explore` 后，第二条带入完整首轮。发[第三条](assets/2026-12-20-desktop-chat/linux-turn3.png)时没有再次点名，仍由 `explore` 回复，模型收到了前两轮。[新建聊天](assets/2026-12-20-desktop-chat/linux-turn4.png)后，`main` 只收到第四条。

## 同版发布构建复测

Windows 测试机运行 `e4820069a6a3` 的发布宿主和服务。[四组实测数据](assets/2026-12-20-desktop-chat/windows-release.json)保留两个程序的 SHA-256、按钮坐标及未验证项。客户区为 980 × 720 和 1200 × 720，两种宽度都覆盖浅色和深色。四组均完成展开、缩放、最大化、还原、左右栏收放和草稿检查。1200 宽时通知和右栏开关的窗口内左缘从 998 和 1026 移至 736 和 764，折叠后回到原位。右上角系统按钮没有随工作区移动。

| 主题 | 右侧栏收起 | 右侧栏展开 |
| --- | --- | --- |
| 浅色 | [对话](assets/2026-12-20-desktop-chat/windows-1200-light-base.png) | [会话文件](assets/2026-12-20-desktop-chat/windows-1200-light-open.png) |
| 深色 | [对话](assets/2026-12-20-desktop-chat/windows-1200-dark-base.png) | [会话文件](assets/2026-12-20-desktop-chat/windows-1200-dark-open.png) |

四次调用 `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)` 都读到关闭，NSH 按系统偏好减少动效。自动化只观察到起点与终点，Windows 的中途反向和动画中间帧仍未验证。该版本早于未命名会话和文件区文案调整，截图保留当时的测试数据与系统水印。

Debian 测试机运行 `11e73d46fffe` 的发布宿主和服务，浅色和深色各通过 54 项。用同一版本的 Web 包和默认请求限额，三轮聊天、重开、Markdown 导出、跨窗口切换冲突和 `/new` 均通过。冲突时未发送旧草稿。用后续的键盘驱动复用这对二进制，四轮单聊也通过了模型输入和作者检查。最初在开启工作区后最大化再还原，列表没有跟回末行，静态布局检查未覆盖这个问题。

## 还原窗口后的滚动跟随

Debian 上的原生列表在窗口还原时会短暂收缩，再分步恢复高度。较早的滚动位置可能在布局恢复后才到达。原控制器把这次回报当作用户上滚，导致窗口缩小后仍显示第一条消息。修复后只匹配这次布局产生的位置变化，滚轮、拖动和接下来的主动上滚仍可中断跟随。

[三次实窗记录](assets/2026-12-20-desktop-chat/linux-reflow.json)使用 `c568df71d512` 的发布宿主和 `11e73d46fffe` 的发布服务。首次浅色、深色、再次浅色的首行纵坐标完全一致。窗口还原到 1600 宽时为 −74，回到 1200 宽时为 −23，与操作前一致。主动上滚后两次读取均为 105，滚回底部后为 −23。各次均验证了 980、1200、1600 宽和输入草稿。

首次浅色 89/90，右栏开关确实返回原位，但返回途中的采样跨帧，未通过反向动画检查。保留该次失败，原条件复测时捕获到右栏开关从 952 继续左移到 909，再经 985 和 1011 回到 1028。复测浅色和深色均通过 90 项，含常规 72 项、减少动效 11 项和双倍缩放 7 项。未测输入法组字、分数缩放、关闭、逐帧时序、精确渐变透明度和切换系统级动效偏好。

## 复跑

使用 NSH 0.10.0 和仓库锁定的依赖。在每个平台指定本机的 `OS`、`SERVER`、`SHELL_BIN` 以及新的 `RUN` 目录。`OS` 可取 `macos`、`linux`、`windows`。macOS 需要可交互的未锁定桌面，Windows 使用交互桌面。Linux 在独立的 Xvfb 与 D-Bus 会话中设置 `LIGHT_XVFB=1`。Windows 的可执行文件包含 `.exe` 后缀。

```sh
just panel-tsx-bundle panel-tsx-web
cargo build --locked --release --bin aleph-server
cargo build --locked --release -p aleph-nsh-shell --features tsx-panel
python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_desktop_light*.py'
for theme in light dark; do
  python3 -B qa/nsh_s3_chat/desktop_light.py --platform "$OS" --theme "$theme" \
    --server "$SERVER" --shell "$SHELL_BIN" --out "$RUN/$theme"
done
```

新的采集应保留原始帧、进程与二进制标识、布局和时间序列。离线复核使用 `--compare-only --actual "$FRAME" --geometry "$GEOMETRY" --out "$REPLAY"`。离线结果只验证已有记录。静态布局通过后仍须验证动画、焦点、拖动、滚动以及模型回复期间的操作。
