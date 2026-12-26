# NSH Liquid Glass 三期 · 桌面实拍与移动端边界

2026 年 12 月 25 至 26 日，基线 `72a33c1647`，工作台实现 `5fb8ab14f8`，移动示例与采集复查 `39e80ff521`。本轮沿用[首轮独立工具](2026-12-25-nsh-liquid-glass.md)和[二期整栏玻璃、内凹发送箭头](2026-12-25-nsh-liquid-glass-phase-2.md)。[设计](../specs/2026-12-25-nsh-liquid-glass-phase-3-design.md)与[计划](../plans/2026-12-25-nsh-liquid-glass-phase-3.md)记录了选择过程。

**三个桌面都观察到了随背景移动的折射。Android 还没有设备证据。** 在白底聊天里，最容易认出的是工具轮廓与输入条右端。空框显示语音，输入后原位变成发送。滚动文字穿过下方控件或在彩带示例里切换 Lens 和 Bare，才容易看清材质差异。Windows、Linux 的边缘比 macOS 更规整，软件渲染的合成开销也更高。

![西湖场景与独立示例的实际截图裁切](assets/2026-12-25-nsh-liquid-glass-phase-3/compare.jpg)

前两行依次为 Linux、Windows，左为主线，右为本轮，取同一位置裁切。末行从左到右为 macOS、Linux、Windows 的同一块透镜。Windows 右下角的系统激活文字来自虚拟机，覆盖了部分操作区，原图原样保留。

| 状态 | 适用范围与限制 |
| --- | --- |
| 已支持 | 同一套 [TSX 控件](../../../packages/nsh-liquid-glass/index.tsx)与原生编辑器、按钮。macOS 沿用系统玻璃。Windows、Linux 的 NSH 着色器从当前窗口下层取样。桌面独立示例与工作台分别验过。主题内选明暗模式与主题卡，界面材质另选标准或液态玻璃，只有后者显示磨砂、通透。 |
| 回退 | 标准关闭玻璃。设备无法提供 Shader、宿主禁止采样或 NSH 报错时使用实色。首帧有底色。Windows、GTK 另开合成层的弹窗保留普通面板，无法证实跨层折射。macOS 为文字控件保留系统常规玻璃，两档不会有两套自绘折射。旧 macOS 由 NSH 提供模糊回退。 |
| 未验证 | Android 移动脚本构建成功。三期测试和打包时，隔离环境未加载 Android 工具链，两条命令均报 `Android SDK not found`。2026-12-26 合并时复核，本机已有 Android SDK 36、Build Tools 36.0.0、NDK 28.2.13676358、OpenJDK 25 和 API 36 ARM64 模拟器镜像。尚未验证可用的加速设备，仓库没有 Aleph Android 宿主。API 33 及以上选用 NSH 原生候选，未知或更低版本实色。两条路径的 APK、加速、前后台、旋转、触摸、软键盘、边距和返回手势仍须实机验证。另缺 Wayland、独显、非 100% Windows/Linux 缩放、真正丢设备、旧 macOS 及 iOS 实机覆盖。 |
| 未达标 | 未实现百倍加速或手写代码减半。Windows 输入和弹窗尾延迟增加，Linux 滚动尾延迟与首次弹窗成本明显。三个桌面都缺独立 GPU 时间和功耗计读数。Windows、Linux 仅测到从操作到画面变化的时间，不能由此推算帧率。 |

## 实拍和操作

| 平台 | 主线与本轮 | 窄窗、深色与回退 | 视频 |
| --- | --- | --- | --- |
| macOS | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/main.webp) · [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/glass.webp) · [输入后](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/action-send.webp) | [窄窗](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/stress-narrow.webp) · [深色](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/dark-rest.webp) · [标准](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/solid-rest.webp) | [悬浮和选择器](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/selector.mp4) · [滚动与键入](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/typing.mp4) |
| Windows | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/main-rest.webp) · [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-rest.webp) · [输入后](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-typed.webp) | [窄窗](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-narrow.webp) · [深色](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/dark.webp) · [标准](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/solid.webp) | [滚动、菜单、折叠与输入](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/motion.mp4) |
| Linux | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/main-rest.webp) · [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-rest.webp) · [输入后](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-typed.webp) | [窄窗](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-narrow.webp) · [深色](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/dark.webp) · [标准](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/solid.webp) | [滚动、菜单、折叠与输入](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/motion.mp4) |

- macOS [宽窗](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/wide.json)聊天 11 → 12 → 11，归档和日志设置 1 → 2 → 1。[上滚再到底部](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/bottom.json)为 11 → 12 → 11，计时脚本结束时仍在上方为 12。[实色](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/solid.json)为 0。[语音、发送、清空](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/action.json)保持同一 36 点位置。[大字和增加 1000 个会话](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/stress.json)下折叠 10、展开 11、窄窗 11。这些场景和三轮计时已比对服务与宿主二进制摘要，使用同一构建。
- [外观](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-appearance.webp)切到通透，再选[标准](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-standard.webp)，回到[液态玻璃](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-restored.webp)。[读回](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings.json)仍是 `clear`，云线、仙女座和字号不变。[窄窗](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-narrow.webp)可滚动查看。切到标准时仅在当前设置页记住上一档，关闭后再进按保存值，标准重新开启玻璃默认磨砂。英文实窗中，Tab 聚焦 Standard 后按右方向键，[焦点和选中项移动到 Liquid Glass](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-en-keyboard.webp)，玻璃效果重新出现。选择 Clear 后缩到 [880 × 620](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/settings-en-narrow.webp)，读回 `clear`，明暗主题保持不变。Web 和移动界面保留原有偏好入口。
- Windows、Linux 按无障碍树查找唯一编辑器、六个独立工具及语音和发送的位置。检查输入 20 个字符、弹窗开合三次、缩至 880 × 620 后草稿保留。可查看 [Windows 控件](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-controls.json)及[弹层](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-open.webp)、[Linux 控件](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-controls.json)及[弹层](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-open.webp)。[清单](../../../scripts/check_nsh_selectors.py)核对 66 处，含 38 处选择器、12 处对话框、10 处内嵌、4 处共享、2 处动作。组合输入、去重、翻转和焦点恢复有组件测试，未在每个系统逐项手工操作全部清单。
- [Windows](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/contrast.json)浅色、深色、标准的占位符对比度分别为 7.79、9.42、7.83，模型小字最低 15.88。[Linux](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/contrast.json)分别为 7.78、9.50、7.83，模型小字最低 13.26。macOS 浅色、[深色](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/dark.json)、标准占位符分别为 7.73、6.32、7.81，目录、模型、模式、权限和提问最低 9.90。按截图文字区域相对亮度估算，这些取样超过 4.5∶1，尚未遍历十个主题和任意背景组合。

## 如何判断折射

在[独立示例](../../../packages/nsh-liquid-glass/README.md)中，同一组带文字彩带依次经过固定透镜和裸背景。每组 16 个位置，先连续滚动透镜下的背景，再无透镜重放。用[图像脚本](../../../qa/nsh_s3_chat/glass_platform.py)按屏幕缩放比较颜色剖面，分别在上缘、下缘、中心寻找相关性最高的位移。要求两侧各向内至少 3 点，较零位移的相关性提高超过 0.05，中心误差最多 2 点，透镜外背景与滚动位置匹配。静态染色、平移和对称模糊的反例均须被拒绝。

| 平台与无损成对画面 | 上缘、下缘、中心位移（点） | 滚动变化 / 空闲变化 | 悬浮变化 | 测量明细 |
| --- | --- | --- | --- | --- |
| macOS [玻璃](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/gallery/lens.webp) · [裸背景](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/gallery/bare.webp) | 13 / 6 / −1 | 22.40 / 0.041 | 17.85 | [测量](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/gallery/measurement.json) |
| Windows [玻璃](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/lens.webp) · [裸背景](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/bare.webp) | 5 / 6 / 0 | 16.34 / 0 | 12.80 | [测量](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/measurement.json) |
| Linux [玻璃](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/lens.webp) · [裸背景](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/bare.webp) | 5 / 6 / 0 | 16.34 / 0.025 | 12.41 | [测量](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/measurement.json) |

滚动变化按透镜内 22 点宽的竖条计算。每帧先按行取 RGB 均值，再按位置和颜色通道计算 16 帧的总体标准差，最后取均值，须大于 2。空闲变化取末帧和停稳后全图的平均绝对差，悬浮变化取按钮内缩 7 点区域的平均绝对差。三项都按 8 位通道计。检查还包括计数、禁用、选中 Hill 同时悬浮 Lake、菜单五次开合、输入 Jade 后切换材质、保留编辑器和草稿。Windows 和 Linux 复用[同一份 WGSL](../../../packages/nsh-liquid-glass/shader.ts)，每个片元取 13 个样本，不读取时间。实际按压、文本和无障碍仍由 NSH 控件承担。未引入第三方 UI、Apple 素材、React 或 WebView。实现参考 [Apple Liquid Glass](https://developer.apple.com/documentation/technologyoverviews/liquid-glass)、[HIG](https://developer.apple.com/design/human-interface-guidelines/materials)、[WGSL](https://www.w3.org/TR/WGSL/) 和本版 NSH 源码。

采集脚本检查日志平台和所请求的后端，拒绝将 Windows 样本标为 macOS。裸背景和单透镜模式下，隐藏的编辑器与工具退出无障碍树。Windows 和 Linux 两行采用审查修复后的独立示例实拍。切到实色再切回玻璃时，[Windows](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/remount.webp) 与 [Linux](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/remount.webp) 透镜内区均和初始图逐像素相同。GTK 的首次就绪状态跨重建保留，仍需留意其他驱动在重建时能否重绘。

[Windows 禁用对照](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/toolbar.webp)与 [Linux 禁用对照](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/toolbar.webp)从上到下为启用、父工具栏禁用、重新启用。前两列是 `3f1b365b9a`，后两列是修复版，每对依次是移出和移入。原本鼠标事件在禁用时仍会更新着色器，改用 NSH 控件组继承的禁用样式。各格 208 × 72，取横向 25 至 183、纵向 17 至 55 的区域，右下端点不含。禁用状态的平均绝对差从 8.76 和 8.73 降为 0，重新启用后两端均为 17.27。

Android [触屏采集入口](../../../packages/nsh-liquid-glass/example/MobileCapture.fixture.tsx)使用真实移动入口，不依赖悬停或预设屏幕尺寸。模拟视口测试发现 320 点宽时菜单超出 5 点、横屏透镜与操作区重叠。修复后同一菜单右边界为 300 点。测试覆盖 320 × 640、390 × 820、820 × 390、690 × 320、安全区、字号、模拟键盘和旋转保留草稿。API 33 及以上缺少硬件加速或首帧没有背景时，原生绘制可能提前退出。现保留半透明底色。静态测试用示例前景色在黑白极端背景上合成，文字对比度均达到 4.5∶1。这些测试无法确认设备上的真实取样、折射强度和首帧。

## 同机三轮交替

同一平台的两版使用同一个服务二进制、同一西湖清晨散步路线夹具、同一调试构建，每次新建隔离会话。工作台图片、视频与三轮计时取自审查修复前的 `5fb8ab14f8`。修复后重新检查了两端独立示例，重新编译并测试了本机工作台。本机锁屏期间采集到的空白画面已弃用。三端工作台均未用修复后的构建重录或重新计时。主线与本轮交替三轮。下表为原始事件合并后的 P50 / P95，单位毫秒。每个版本各 60 个按键样本，Windows、Linux 各 18 次滚动与 9 次模型弹窗。表中 CPU 以一个逻辑核为 100%，内存为宿主采样峰值，单位 MiB。每个系统只和自己比较。

| 平台 | 版本 | 键入 | 滚动 | 弹窗 | 峰值内存 |
| --- | --- | --- | --- | --- | --- |
| macOS | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/main-1.json) | 24.25 / 42.94 | 17.26 / 21.83 | 未做成对计时 | 239.44 |
| macOS | [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/glass-1.json) | 22.98 / 49.78 | 17.25 / 21.94 | 场景 78、61、68 | 236.16 |
| Windows | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/main-summary.json) | 107.73 / 128.54 | 105.67 / 169.58 | 143.49 / 166.15 | 152.78 |
| Windows | [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/glass-summary.json) | 121.38 / 142.74 | 125.08 / 145.13 | 162.05 / 209.83 | 178.97 |
| Linux | [主线](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/main-summary.json) | 33.98 / 55.21 | 50.06 / 74.03 | 119.62 / 220.73 | 345.00 |
| Linux | [本轮](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/glass-summary.json) | 49.82 / 53.47 | 57.37 / 116.59 | 126.60 / 478.20 | 376.08 |

- macOS 按捕获帧显示时间计算滚动间隔，剔除开头 100 毫秒和末尾 50 毫秒。主线 722 个、本轮 727 个间隔，均无超过 33.4 毫秒的间隔，捕获器报告丢帧 0。宿主 CPU 三轮均值约 23.44% 与 23.53%。键入尾部集中在前两键，去掉每轮首键后两版 P95 为 32.50 与 34.72 毫秒。主表保留全部首键。二期历史值 17.29 / 20.91、27.45 / 41.58、235.50 MiB 只作历史参考。
- Windows、Linux 计时包含输入注入、抓取窗口、轮询及检测首个像素变化的开销。有效轮次无未检出事件。未采集显示器逐帧时间，长帧和掉帧未知。Windows 空闲 8.12–9.37% → 9.37–10.00%，滚动 39.51–42.07% → 52.95–55.40%。Linux 空闲 7.8–8.2% → 0–0.2%，滚动 96.24–135.83% → 130.29–135.48%。Linux 的空闲语音球不再持续触发采样，工作状态仍有反馈。
- Linux 首次弹窗由 200–234 毫秒升到 472–479 毫秒，后两次 111–127 毫秒，同版标准材质首次约 203 毫秒。最后一次回滚响应三轮均为 115–118 毫秒。窗口内容变化后 GTK 要重绘并下载背景，多个控件会增加成本。现有测量无法把首次设备准备、GTK 读回和弹窗布局逐项拆开。Windows 同样出现输入和弹窗退化。性能敏感的机器可在外观里选标准。
- [负载脚本](../../../qa/nsh_s3_chat/glass_load.py)按多块、单块、无玻璃、多块切换，记录同一进程。滚动 CPU 依次为 [Linux](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/loads.json) 29.13%、15.65%、5.55%、29.08%，[Windows](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/loads.json) 46.70%、25.70%、2.18%、44.76%，[macOS](assets/2026-12-25-nsh-liquid-glass-phase-3/macos/gallery/loads.json) 0.90%、0.92%、0.87%、1.59%。这组离散滚动含等待时间，各阶段空闲最高 1.31%。多块视图在软件渲染下确实更贵，不给每行添加材质。第一轮产品打开、三次开合后、窄窗时 Windows 为 179.0、176.0、173.9 MiB，Linux 为 371.0、371.0、374.4 MiB。视图数和交互恢复，驻留内存没有立即回到启动值，短测无法排除长期累积。
- 审查修复后再次测量独立示例，同样顺序下滚动 CPU 为 [Linux](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gallery/review-loads.json) 29.67%、16.44%、5.71%、29.70%，[Windows](assets/2026-12-25-nsh-liquid-glass-phase-3/windows/gallery/review-loads.json) 15.07%、9.75%、1.65%、15.16%。Windows 各阶段耗时 19.0 至 22.4 秒，包含等待，不能把 CPU 占比下降当作提速。

## 复现与排错

- 本机 M3 Max、macOS 27.2.1、2 倍缩放，从默认 1180 × 800 调到 1200 × 815。Windows-test 使用 Microsoft Basic Display Adapter 10.0.28000.1，1280 × 800、96 DPI，任务栏使同尺寸对照实际为 1200 × 743。用当前测试账户的有限权限临时交互任务运行，SSH 服务会话无法创建可见窗口。Debian-test 为 Debian 13.8 x86_64、GTK 4.18.6、Mesa 25.0.7、llvmpipe。独立示例用 1280 × 800 X11，产品用隔离的 1440 × 960 Xvfb 和 Openbox，96 DPI，客户区 1200 × 815。三端窄窗均为 880 × 620。
- Rust 1.101.0，最低版本 1.99，NSH 0.11.0，Web 使用 wasm-bindgen 0.2.129。两台虚拟机的 dev 构建关闭调试信息和增量。对两版分别先生成 Panel，再构建宿主。服务只取主线版本作对照。各证据目录内 `main-build.json`、`glass-build.json` 记录服务及宿主 SHA-256。三端计时版嵌入的脚本 SHA-256 均为 `04d47d2301480f65418ca2d6d646957df582b660832fed8faceba768af22dbe6`，审查修复后本机重新核对的内嵌脚本为 `4aaf16101dad33ca92f8798a4302c59dca05d27c635997d9baddedbbec8f5140`。首次 Windows 复制保留了旧时间，增量构建未换内嵌脚本，轮廓检查失败。废弃该批，刷新输入时间重编，之后先检查完整嵌入字节。macOS 并发构建时曾少录一键，前台窗口丢失时也中止过，均保留失败状态，重新启动隔离场景后才计入。
- 自建 NSH 宿主关闭默认功能时必须打开平台的 `shader`。锁文件让 `gpu-allocator` 与 `wgpu-hal` 都使用已有的 `windows 0.62.2`，避免不同版本 `ID3D12Device` 类型不兼容。没有修改 vendor 渲染器。GTK 在首帧或滚动时可能不更新，按 `onReady` 和整点滚动偏移更新 uniform。软件 Vulkan 还出现过[主线程卡在下载纹理](assets/2026-12-25-nsh-liquid-glass-phase-3/linux/gtk-stack.txt)。仅设 `GSK_RENDERER=gl` 不足。可执行入口只在没有用户指定的 `GSK_RENDERER` 和 `GDK_DISABLE` 时，为该进程设置 `GDK_DISABLE=vulkan`。其他入口或覆盖值未经确认时禁止取样。显式 `GSK_RENDERER=ngl` 复测可输入，走普通控件。该选择也影响本进程内其他 GTK 内容，未改变系统设置。

在仓库根目录用匹配的工具版本运行。`--verify-bundle` 在复制脚本或复用 Cargo 缓存时尤其重要。每个输出目录独立，测试使用隔离数据，桌面会话需要无障碍与录屏权限。

```sh
python3 -B scripts/check_nsh_glass.py
python3 -B scripts/check_nsh_selectors.py --json
python3 -B -m unittest scripts.tests.test_nsh_version scripts.tests.test_check_nsh_glass scripts.tests.test_patch_nsh_web_nonce scripts.tests.test_check_nsh_selectors
python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_*.py'
node tools/i18n/generate.mjs --check
just panel-tsx-test
just panel-tsx-bundle
cargo test --locked -p aleph-panel-ui --test style_guard
cargo test --locked -p aleph-nsh-shell --features tsx-panel
bash scripts/nsh_web_package.sh --stage-core
cargo build --locked --bin aleph-server
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel
python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle interfaces/panel/out-bundle/bundle.js --shell target/debug/aleph-nsh-shell

assets=docs/superpowers/runs/assets/2026-12-25-nsh-liquid-glass-phase-3
for os in macos windows linux; do
  python3 -B qa/nsh_s3_chat/glass_platform.py --platform "$os" --folder "$assets/$os/gallery"
done
for os in windows linux; do
  python3 -B qa/nsh_s3_chat/glass_desktop.py --summary "$assets/$os"/glass-[123].json
done
```

重新采集按[示例说明](../../../packages/nsh-liquid-glass/README.md)操作。在仓库根目录执行 `git archive --format=zip --prefix=nsh-liquid-glass/ --output=target/nsh-liquid-glass.zip HEAD:packages/nsh-liquid-glass` 可以导出 16 个文件。已在空目录解压，核对文件内容，独立运行类型检查、11 项测试、桌面和移动脚本构建。独立负载测量在另一份副本里把 `example/Load.fixture.tsx` 改名为 `example/Load.test.tsx`，在副本根目录用安装 psutil 的 Python 运行仓库的 `qa/nsh_s3_chat/glass_load.py --platform linux`，其他平台用 `windows`、`macos`。分析图片用 NumPy 和 Pillow。产品端的三个脚本均传 `--server`、`--shell` 和新的 `--out`。

- macOS 使用 [glass_macos.py](../../../qa/nsh_s3_chat/glass_macos.py) 默认二期计数，另运行 [glass_scenes.py](../../../qa/nsh_s3_chat/glass_scenes.py) 默认、`--theme dark`、`--material solid`、`--action`、`--bottom`、`--stress`、`--appearance`。`ALEPH_QA_DATA_DIR` 指向树内目录。可信 IPC 另用用户拥有的 0700 临时目录，仅放套接字。
- Windows 与 Linux 使用 [glass_desktop.py](../../../qa/nsh_s3_chat/glass_desktop.py)，主线默认，本轮加 `--expect-floating`。深色另加 `--theme dark --material clear`，标准单用 `--material solid`。录像单用 `--record`，不计时。对原始目录执行 `--audit`，按 `--summary` 汇总三份 `response.json`。每轮缺触发器、超时、记录截断或缩窗后未确认草稿均保留诊断并拒绝验收。对主线和计时版共 12 轮复算，每组 60 次按键、18 次滚动和 9 次弹窗，汇总与原记录相同。Linux 使用独立的 X11、D-Bus、AT-SPI 和窗口管理器，Windows 使用可交互桌面和 pywinauto。详情见[桌面开发](../../reference/DEVELOPMENT.md)。

## 变更量和清理

末版全量 Panel 通过 1687 项，配套脚本通过 61 项。独立包 11 项、样式 4 项、构建和选择器脚本 14 项通过。宿主通过 162 项，另 1 项需隔离 Gateway。聊天 QA 通过 234 项，跳过 24 项另需指定服务或专用构建的交接测试。Web 打包、Panel 类型、翻译、服务和桌面构建成功。无 AI 图谱复查 23 个入口均有关联，46 份 SQL 因缺少语法包未解析。

以 `git diff --numstat 72a33c1647` 统计。生产代码和本地化 19 个文件，新增 275 行、删除 54 行。测试、示例、QA 和 CI 共 24 个文件，新增 1303 行、删除 98 行。生成物新增 47 行、删除 2 行。依赖清单和锁文件新增 406 行、删除 16 行。文档 7 个文件，新增 351 行、删除 16 行。实测资产 143 个文件，其中 82 个二进制文件，文本新增 79 行。

两台虚拟机分别用 `aleph-glass-9872d5de86f3` 和 `aleph-glass-d8588655fdc2` 隔离工作台测试与审查后的复验，各有清单。首次 Debian 构建触发 rustup 自动同步，曾在隔离目录外产生一个未完成下载，停止后按创建时间和精确文件名删除，改用已装工具链。回传后删除两台机器的任务目录，复查目录、任务进程、临时文件和 Windows 临时计划任务均不存在，macOS 本轮套接字目录也已清理。没有安装外部运行时、改系统偏好、签名、发布或推送。
