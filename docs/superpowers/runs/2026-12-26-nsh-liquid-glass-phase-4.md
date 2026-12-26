# NSH Liquid Glass 四期实测 · Android 示例、原生底色与桌面响应

本轮从 `ad00fcba942f4d159c7a2316086412bfcedd5696` 开始。该起点已包含 `93efa9bd67527224d4f58c0565cd2edd851a495b`。本轮保留 Rust 1.101.0、最低 1.99 和 NSH 0.11.0。使用锁定的 wasm-bindgen 0.2.129 和独立构建目录。Windows 的 gpu-allocator、wgpu-hal 均使用 windows 0.62.2。没有改动 NSH、系统权限、Rust Core 授权或偏好格式。

本地[验证目录](../../../.superpowers/verification/phase4/)位于本轮工作树，原始录屏和调试 APK 仅供本地验收。下文数据路径相对此目录。独立源码包为 `nsh-liquid-glass.zip`。

## 默认外观

默认云线与仙女座主题在宿主确认外观后显示 NSH 窗口底色。等待或不一致时使用当前主题的不透明背景。自定义海拔保留渐变。macOS 默认液态玻璃的磨砂档由系统绘制左栏，输入条、悬浮操作和工具组保留系统玻璃。正文不叠加磨砂。通透档和自定义主题可用原有玻璃侧栏，标准档关闭玻璃。Web 与移动端仍走原有外观路径。

| 同一新会话的区域 | 起点浅色 | 候选浅色 | 起点深色 | 候选深色 |
| --- | --- | --- | --- | --- |
| 左栏 | `#F9FBFF` | `#E2E2E3` | `#373944` | `#474749` |
| 左栏列表下缘 | `#F4F2F8` | `#E2E2E3` | `#232229` | `#474749` |
| 正文 | `#FAFAFB` | `#FFFFFF` | `#1C1E23` | `#0A0A0A` |

见 `macos/comparison-light.png`、`macos/comparison-dark.png`，均为左起点、右候选。原图是 2400×1630 像素的同尺寸单窗口截图。`macos/sidebars.json` 保留取样，包括换成系统侧栏后仍有旧渐变的中间版本。单窗口截图可检查分区，无法判断窗口后具体壁纸的透色程度。当前 NSH 独立窗口深色与空白 NSH 窗口一致。单独查询 AppKit `windowBackgroundColor` 得到深色 `#1E1E1E`，两者有别。

语音球变淡可在没有可运行 `main` 的空会话中复现。可运行时历史、新建、草稿、清空、首次发送、恢复的正文底色不变。新建会话语音中心在深色下由启用时约 `(173,167,197)` 变为禁用时 `(94,92,104)`，浅色由 `(201,190,218)` 变为 `(233,228,239)`。`Chat.tsx` 根据 `agents.list` 可运行结果禁用输入，并应用 40% 不透明度。实验不能证明其他环境的相似现象都由同一原因引起。输入后发送按钮沿用语音球的 36 点位置，清空后恢复。见 `macos/colors-start.json` 与 `macos/colors-sidebar2.json`。

macOS `heap --noContent` 仅检查夹具启动的宿主。NSH 0.11.0 的 `visual.rs` 将 `NSVisualEffectView` 子类注册为 `NshMaterialBackdrop`，浅色聊天实测 1 个。`NSGlassEffectView` 单独计数，默认聊天 10 → 11 → 10，设置日历及日志级别各 0 → 1 → 0。深色通透分别为 11 → 12 → 11 和 1 → 2 → 1。浅色占位符测得 7.79∶1。通过 `--v2` 复测保留玻璃侧栏的起点。实窗还发现标准模式下悬浮行与正文同色，保留选择色并改用 `muted` 表示悬浮。

## Android 独立示例

本轮验证对象是 `dev.nsh.glass.example`，入口为 `com.longbridge.nsh.AppActivity`。只安装到 API 36、ARM64、1080×2280、420 dpi 的隔离模拟器。Hypervisor.Framework 提供虚拟化，图形路径报告 OpenGL ES Translator、Apple M3 Max 和 Skia OpenGL。模拟器结果不能代替真机，也没有接入 Aleph Android 产品宿主。

起点的 `material.ts` 固定选择 regular，切换通透时镜片像素差为零。候选仅在 Android 将通透传为 clear，磨砂保留 regular，按交互与降低动态条件决定是否追加 interactive。两档保留深浅保护色。未知或低于 API 33 的版本走实色分支。API 32 以下、物理设备、禁用硬件加速及无背景瞬间的实际绘制仍需单独验证。

两次采集各从独立目录启动，共用原有 `glass_platform.py` 判据。16 对 Lens/Bare 的运动量为跨帧标准差。`android/independent` 中磨砂和通透的首张镜片区域 RGB 平均绝对差为 10.17，裸背景差为零。两个模式都没有通过下缘至少 3 点且增益大于 0.05 的要求。保留失败退出码，未降低判据。

| 模式 | 上缘 / 下缘 / 中心位移（点） | 上缘 / 下缘增益 | 运动 | 外部平均绝对差 |
| --- | --- | --- | --- | --- |
| 磨砂 | 4 / 0 / 0 | 0.0618 / 0 | 13.553 | 0 |
| 通透 | 4 / 2 / 0 | 0.1292 / 0.0039 | 21.306 | 0 |

运行 [README](../../../packages/nsh-liquid-glass/README.md) 中的移动命令。默认多架构打包未完成，隔离环境没有 armv7 目标。本轮用 `--abi arm64-v8a` 构建可安装的调试 APK。`nsh run` 使用开发宿主，安装测试使用打包的 AppActivity。两者分别核对前台。仅在测试副本重命名移动采集夹具，采集通透后会切回磨砂再做交互，因此两份 `dark.png` 都是磨砂档。

## 桌面交替测量

起点与候选 `b45fe17a4a` 的内嵌 Panel SHA-256 分别为 `5362120d159d24e167dba67156c5c6ae5db7040e10e53314f4ed9f4fee8ecbe6`、`b4b378ef0f12123518097c8b146ca268993393f0adc7eea4ed0c7e4c566482f7`。每台机器内共用服务、窗口和西湖会话夹具。先核对内嵌字节，再按起点、候选交替三次。P50、P95 用 NumPy 线性插值。三期的两个历史版本与本次起点不同，性能判断以同轮配对为准。

### macOS 27.3.1 ARM64

每版 60 键，窗口 1200×815，窄窗 880×620，2 倍缩放。输入按注入到画面变化计，滚动用屏幕采集的显示时间戳。数据见 `macos/rounds/{start,sidebar2}-{1,2,3}/motion/`，含 metrics.json、原始帧记录及 window.mov。

| 指标 | 起点 | 候选 |
| --- | ---: | ---: |
| 键入 P50 / P95 毫秒 | 24.68 / 38.20 | 23.29 / 41.67 |
| 三次首键毫秒 | 54.81 / 60.60 / 50.82 | 56.15 / 58.84 / 59.33 |
| 三次第二键毫秒 | 34.32 / 19.59 / 31.17 | 30.14 / 20.13 / 22.35 |
| 各轮去前两键 P50 / P95 毫秒 | 24.36 / 36.13 | 22.88 / 37.00 |
| 滚动帧间隔 P50 / P95 毫秒 | 17.19 / 20.84 | 17.21 / 19.23 |
| 超 33 毫秒帧 / 采集丢帧 | 3 / 0 | 5 / 0 |
| 三轮 CPU % | 39.78 / 38.63 / 38.92 | 39.84 / 42.27 / 39.28 |
| 峰值 MiB | 246.22 | 246.08 |

候选键入 P95 高 3.47 毫秒。三轮单独的 P95 起点 37.79、36.89、38.20，候选 36.85、34.06、41.83，方向不一致。历史 42.94 → 49.78 毫秒的绝对值未在同机新起点稳定复现。首键均为每轮最慢，不能用去除首键的数据代替整轮。帧间隔 P95 降了 1.61 毫秒，但长帧增加 2 次。没有观察到稳定的整体加速。

起点计时进程也可出现同名材质对象。计时脚本同时验证候选窗口前后材质数与正文、侧栏区域。第一轮原始记录用新增的区域检查离线复核。深色通透和标准模式的实窗图片、计数、切换记录在 `macos/scenes/`。

### 延迟来源和反例

Linux 额外单轮起点磨砂弹窗 468.93、129.32、130.7 毫秒，实色约 204、124、143 毫秒。两者首开都慢。磨砂首次开销更大，重复开启未呈现同样差距。磨砂弹窗注入 P95 11.57 毫秒，单次抓图 P95 23.00 毫秒。Windows 起点单轮键入注入 P95 0.81 毫秒，单次抓图 P95 54.60 毫秒。一次响应可有多次抓图，不能从总分位直接扣减这些数值。

Linux 的 `vendor/nsh-platform-linux/src/surface.rs` 按 Surface 延迟创建渲染器。NSH 0.11.0 的 `nsh-engine/src/shader.rs` 先申请设备，再按键缓存管线，缺失时在工作线程编译。Linux 的 `shader.rs::take_backdrop` 消费标记后采集，Windows 的 `shader.rs` 可复用读回目标。当前计时只能分离注入、抓图和首开差异，无法把剩余时间分摊到设备、编译、布局和读回。没有证据说明每次打开都编译。GTK 滚动偏移取整后通知覆盖层，重新挂载三次均恢复相同图像，分别与实色存在显著差异。保留现有失效与 ready 处理，未改底层。

### Linux 和 Windows 三轮

Linux 为 Debian x86_64、Mesa 25.0.7、GTK 4.18.6、Xvfb 1440×960×24，常规客户区 1200×815。Windows 11 10.0.28000 交互桌面为 1280×800，Microsoft Basic Display Adapter 10.0.28000.1。请求 1200×815，实测两版均为 1200×743，96 DPI。两端窄窗均为 880×620。Windows 不能据此宣称完成 815 高度或独显验收。macOS 为 M3 Max、Metal 4、3024×1964 Retina。硬件记录见各目录的 display.txt。

下表为首个可观测像素变化的 P50 / P95，单位毫秒。每版每端 60 键、18 次滚动、9 次弹窗，缺样均为零，悬浮语音与发送位置和缩放前后输入均已检查。独立录像用 clip.json 的抓取时间排列，包含抓图开销，不能拿录像帧率估算显示长帧或丢帧。两端无显示时间戳、可归属的 GPU 利用率和功耗读数。用进程 CPU 与内存作为负载参考。

| 场景 | Linux 起点 | Linux 候选 | Windows 起点 | Windows 候选 |
| --- | ---: | ---: | ---: | ---: |
| 输入 | 50.90 / 54.60 | 50.48 / 54.66 | 124.71 / 145.43 | 61.85 / 98.83 |
| 滚动 | 41.56 / 160.37 | 35.49 / 119.13 | 131.56 / 202.53 | 96.28 / 105.44 |
| 弹窗 | 129.20 / 479.43 | 132.11 / 520.73 | 183.55 / 261.50 | 129.90 / 227.40 |
| 再开 P95 | 130.11 | 133.09 | 250.87 | 138.20 |
| 空闲 CPU 范围 % | 0 | 0–0.20 | 9.69–10.00 | 0.62–1.56 |
| 输入 CPU 范围 % | 4.53–4.93 | 4.50–4.72 | 35.67–36.80 | 6.60–9.65 |
| 滚动 CPU 范围 % | 126.73–152.48 | 124.57–127.23 | 52.53–59.30 | 24.64–32.52 |
| 峰值 MiB | 393.32 | 397.30 | 177.50 | 174.41 |

Linux 首开依次为 467.78、487.20、463.08 和 553.48、471.62、461.81。首轮候选偏慢使合并 P95 上升 41.30 毫秒，后两轮首开反而略快。滚动 P95 减少 41.24 毫秒，仍高于三期原始 74.03 毫秒。Windows 键入、滚动和弹窗 P95 分别减少 46.60、97.09、34.10 毫秒。键入低于三期原始 128.54 毫秒，弹窗仍高于原始 166.15 毫秒。背景与边缘绘制一起变化，无法将收益独立归给其中一项。

每端的 `rounds4/start.json` 与 `rounds4/candidate.json` 含分轮首两键、注入和抓图统计。原始数据在 `rounds4/p4-{start,candidate}-{1,2,3}/response.json`。同尺寸对照 `rounds4/comparison.png` 左为起点，右为候选。录像 `rounds4/start.mp4` 和 `rounds4/candidate.mp4` 取自独立采集的 `p4-*-clip` 帧序列。

## 复算与验证范围

请在工作树根目录执行。需要 Python、NumPy、Pillow 和 ffprobe。原始数据与脚本一起保留在本地验证目录，单独克隆 Git 仓库不会获得这些文件。归档回放核对三轮统计、macOS 计数与像素、两端视频时长、四端独立示例和 Android 字色。回放成功只表示重现报告，Android 的两个光学测量仍应分别返回 1。

```bash
v=.superpowers/verification/phase4
PYTHONPATH=qa/nsh_s3_chat python3 -B "$v/replay.py"
python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --folder "$v/android/final/Frosted"
python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --folder "$v/android/final/Clear"
```

Android [录像](../../../.superpowers/verification/phase4/android/final/demo.mp4)和[原图](../../../.superpowers/verification/phase4/android/final/)记录了打包宿主首次白帧、内容出现、滚动、输入 Aleph42、深浅切换、后台返回和横竖屏恢复。另一次用软键盘输入，出现候选 Wry，按钮加一、选择和返回键收键盘后保留草稿。模拟器横屏键盘遮挡较多，滑动未成功收起键盘。完整输入法组合提交、系统返回手势、不同系统字号与系统栏安全区未逐一确认。开发宿主 DevActivity 也已连接，不能以此替代打包宿主验证。采集图中正文、占位符和小字取样最低 7.92∶1。单独的 Canvas 加速状态未经插桩，已记录的图形驱动只代表该模拟器。调试 APK 的 SHA-256 为 `6261785ba845e4618632c3a680754237dec443137ff09022c7755be76f639a57`。

[浅色对比](../../../.superpowers/verification/phase4/macos/comparison-light.png) · [深色对比](../../../.superpowers/verification/phase4/macos/comparison-dark.png) · [macOS 原始计时](../../../.superpowers/verification/phase4/macos/rounds/) · [Linux 原图和录像](../../../.superpowers/verification/phase4/linux/rounds4/) · [Windows 原图和录像](../../../.superpowers/verification/phase4/windows/rounds4/)

命令以[三期复现与排错](2026-12-25-nsh-liquid-glass-phase-3.md)为基础。每个构建先执行 `just panel-tsx-bundle`，再用 `cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel` 构建，使用 `python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle BUNDLE --shell SHELL` 对保留的宿主和包进行匹配。隔离目录下使用 `CARGO_BUILD_JOBS=1`，NSH 测试追加 `-j 1`。Windows 和 Linux 以 `--expect-floating` 验证玻璃模式，实色模式不使用此参数。每次用独立 IPC 目录以免残留套接字干扰。macOS 计时与情景检查分别使用 `glass_macos.py`、`glass_scenes.py`。旧版计数用 `--v2`。

分组结果有重叠。玻璃 27、guided 14、approval 21、Web 61、滚动契约 18、跟随滚动 26、脚本 14、样式守卫 4 项均通过。聊天 QA 267 项中通过 243、跳过 24。宿主通过 163 项，跳过需要独立 Gateway 的 `remote_workbench_host`。服务重编、Web 打包、选择器和翻译检查通过。独立包 13 项通过，导出后解压与源目录一致。首轮 Panel 1703 项有一项仍要求旧半透明正文，改为验证宿主收到系统深浅切换、正文无覆盖色且不改写偏好后单项通过。

完整 Panel 复跑 1703 项全部通过。改动只涉及测试，`e33ddb84f4` 提交的测试文件与复跑启动时工作区一致。日志见 `logs/fixed4-panel.log`。未复跑与该路径无关的安装器信任测试，不能据此消除三期记录的 12 个问题。

### 控制组和反例

- macOS 第一组磨砂 10 → 10，实色因失焦舍弃。第二组实色 0 → 0，磨砂首帧堆计数 11 → 10，未通过恒定计数检查。起始时比其余轮次多出一个 AppKit 对象，未证明其来源。两次过程见 `macos/controls/controls{4,5}`，保留失败日志。情景、交替计时与这两次控件检查分开统计。
- Windows 实色起点 20 键、6 滚动、3 弹窗的 P95 为 83.90、107.05、147.24 毫秒。首次脚本保存结果后误要求实色有悬浮玻璃，整体退出 1。原始 `windows/solid4/response.json` 经 `--summary` 检查完整性后单独统计。重试时登录会话已断开，控制台校验拒绝采集，未计入样本。独立示例多块、单块、无玻璃、再多块的滚动 CPU 为 18.27%、10.51%、1.95%、20.14%。
- 桌面独立示例均达到原折射判据。上缘、下缘、中心位移分别为 macOS 13、6、−1，Linux 5、6、0，Windows 5、6、0。Windows 采集来自 `gallery5`，归档与其他平台统一放入 `gallery4`。Android 两种材质仍未达标。此结论只覆盖采集区域，不能由示例推断整个产品每个控件的光学表现。
- 本轮未改 NSH 渲染器。三端性能有升有降，未达到百倍性能或总代码量减半的设想。若后续需要改善 Android 下缘，下一步需独立评估 NSH 原生路径及设备差异。当前不作底层改动。

两台测试机在回传后逐一核对任务目录、标记、进程和 Windows 临时任务，均已删除当轮目录。清单和结果见 `logs/`。模拟器应用已卸载，专属模拟器、ADB 服务及数据目录已回收，临时调试钥匙和隔离安装的 Android 运行时已清理。

## 复核索引

实窗与独立包均取自 `b45fe17a4a`。到 `93a34df4a5` 为止后续变更限于 QA、测试与文档。macOS、Linux 和 Windows 的起点与候选都通过内嵌字节匹配，候选摘要另见 `logs/Debian-test-hash`、`logs/Windows-test-hash` 和 `logs/sb2-scenes.log`。Android 独立入口使用 APK 摘要，不包含桌面 Panel。应用测试观察外观通知与主面板，未直接读取宿主回执前的根视图。该等待阶段的不透明回退由 `Surface.test.tsx` 单元测试覆盖。

- 在 `android/final` 两个材质子目录中将 `lens0.png` 解为 RGB 浮点数组。用 NumPy 取行 `480:680`、列 `160:890`，两图逐通道绝对差均值为 10.170952，`bare0.png` 同区域为 0。上、下、中心相关系数磨砂为 0.8637、0.9276、0.9081，通透为 0.9598、0.9615、0.9745，均超过 0.58、0.58、0.65。详见各自 `measure.json`。Windows 独立测量结果在 `windows/gallery4/measure.json`。
- 额外单轮用 `linux/initial.json`、`linux/solid2.json`、`windows/initial2.json`。按 `probes[].event` 分组，分别计算 `injection_ms` 和展平后 `grab_ms` 的第 95 百分位。
- 非 AI 子系统图谱复核包含 22,120 个节点、68,907 条边，46 个文件未提取到符号。已查询 `GlassSurface`、`nativeGlassStyle`、`resolvePanelGround`、`PaneFrame`、`TranscriptList`、Android 前置检查、macOS 侧栏检查和对应测试。首尾日志见 `logs/graph-focus.log` 和 `logs/graph-focus-end.log`。

## 终审补充证据

本节只补充本次整分支终审的证据，不改动生产代码与测试。

### macOS 起点与候选内嵌字节校验

在当前工作树执行 `source target/qa/env.sh` 后运行 `python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle "$Q/start/bundle.js" --shell "$Q/start/aleph-nsh-shell"`，退出码 0，输出摘要 `5362120d159d24e167dba67156c5c6ae5db7040e10e53314f4ed9f4fee8ecbe6`，与本报告引用的起点摘要一致，起点内嵌 Panel 字节匹配的本地归档见 `.superpowers/verification/phase4/macos/verify-bundle-start.log`。将两个路径中的 `start` 换成 `sidebar2` 复查候选，退出码 0，摘要 `b4b378ef0f12123518097c8b146ca268993393f0adc7eea4ed0c7e4c566482f7`。见 `macos/verify-bundle-candidate.log` 和同名 `.exit` 文件。以上命令在清理构建目录前执行。

### Linux 与 Windows 标题栏下缘和空白正文取样

脚本 `.superpowers/verification/phase4/macos/sample_titlebar_body.py` 读取 `rounds4/p4-{start,candidate}-{1,2,3}/frame-0.png` 与同目录 `before.json`，在消息列内按行取中位 RGB，并把最长的低方差正文行段作为空白正文取样矩形。结果写入 `.superpowers/verification/phase4/macos/titlebar-body-sampling.json`，平台副本见 `linux/titlebar-body-sampling.json` 与 `windows/titlebar-body-sampling.json`。坐标为抓图窗口的客户端像素。

| 平台 | 图像 | 消息列 x | 标题栏下缘 y | 起点下缘 RGB | 候选下缘 RGB | 差 | 空白正文矩形 | 中心 | 起点 RGB | 候选 RGB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Linux | frame-0.png 1200×815 | 251–1197 | 33 | [253, 254, 255] | [254, 254, 255] | ΔR+1 | [271, 641, 471, 651] | [371, 646] | [254, 254, 255] | [254, 254, 255] |
| Windows | frame-0.png 1200×743 | 252–1200 | 34 | [250, 252, 255] | [255, 255, 255] | Δ[5, 3, 0] | [272, 569, 472, 579] | [372, 574] | [252, 252, 255] | [255, 255, 255] |

三轮 round1–round3 的取样坐标与 RGB 完全一致。两处空白正文取样矩形均为单一颜色，起点与候选在 Linux 相同、在 Windows 不同。

### 结论与未决项

- 正文底色：Windows 候选空白正文为纯白 [255, 255, 255]、起点为 [252, 252, 255]，Linux 两者同为 [254, 254, 255]。Linux 与 Windows 由此获得与 macOS 同类的正文底色像素对照，但只能证明底色取值，不能证明“窗口”底层确为宿主窗口背景。
- 淡出：Windows 候选在 y=31 出现横跨 x=694–983 的连续差异带，起点同行为分离片段、连续带自 y=32 才开始；Linux 标题栏下缘各行的内容像素计数与起点逐行相同。两端数据都不足以判定 `mask-image` 淡出是否实际生效，该项仍按未验证保留。
- Android 两档下缘折射仍未达标。
