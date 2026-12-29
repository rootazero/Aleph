# NSH Liquid Glass

适用于 NSH 0.11.0 的 TSX 控件。复制本目录到另一个 NSH 工程，从 `index.tsx` 导入。组件源码只引用 `nsh`、`nsh/base` 和包内文件。桌面示例用 `nsh/desktop` 打开窗口，测试用 `nsh/test`。没有 Aleph 服务、React、WebView 或 npm 运行时依赖。

## 运行演示

安装 NSH 0.11.0 及对应平台的开发工具后，在本目录运行。桌面命令默认选择当前系统，图形测试需要可交互的桌面。

**Linux 先确认 GTK 后端。** 在 GTK 4.18.6、X11 和 Mesa 软件 Vulkan 上，GTK 读取背景时可能一直等待。对以下演示或测试命令单次加前缀 `GDK_DISABLE=vulkan`，例如 `GDK_DISABLE=vulkan nsh run example`。自建 GTK 宿主需在初始化 GTK 前选择已验证的后端，不能确定时传入 `enabled={false}`。不要修改用户的全局图形配置。

```sh
nsh check example
nsh test example
nsh build example -o out
nsh run example
```

在 Windows、Linux、macOS 上先滚动有字的彩带，观察计数面板中心的透色和边缘的折射。依次点 Gallery、Lens、Bare，在同一滚动位置比较多控件、单面板和无面板。Frosted、Clear、Solid 循环切换磨砂、通透和实色。切换明暗、减少动态效果、选择 Hill 后悬停 Lake、打开菜单、输入文字，再用箭头回到开头或末尾。诊断行的 requested 只表示选中了对应路径。要确认折射，需要比较移动的彩带和裸背景。

Android 使用无桌面窗口的移动入口。在有 Android SDK、相应构建工具和授权设备的环境中设置 `ANDROID_HOME`。先构建脚本，再运行或打包。

```sh
nsh build example/Mobile.tsx -o mobile
nsh run --target android example/Mobile.tsx
nsh package --target android example/Mobile.tsx
# For an ARM64-only emulator with just the corresponding Rust target
nsh package --target android --abi arm64-v8a example/Mobile.tsx
```

移动入口已在 API 36 ARM64 模拟器用开发宿主和独立源码 APK 跑通。触摸、旋转、软键盘、返回和后台恢复草稿均已观察。无界面测试覆盖 320 至 820 点宽的模拟视口、1.0 至 1.6 倍字号、安全区、旋转和键盘高度变化。横屏键盘占用空间较大时，先收起透镜和工具，保留编辑器与草稿。模拟器使用返回键，真机返回手势和旧 API 回退仍需实测。请分别检查硬件加速的 API 33 及以上设备和 API 32 及以下设备。

## 接入

```tsx
import { Text } from "nsh";
import { GlassButton } from "./nsh-liquid-glass/index";

export function ReadButton(props: { open: () => void }) {
  return <GlassButton enabled accessibilityLabel="Read" onPress={props.open}
    class="min-h-11 px-4 items-center justify-center rounded-full">
    <Text>Read</Text>
  </GlassButton>;
}
```

- `GlassButton` 接受 NSH Button 的事件、引用和无障碍属性。禁用按钮或上级工具栏时禁止操作。系统或组件减少动态效果时关闭互动材质。
- `GlassSurface` 保持内容和输入焦点。用 `style` 或 `class` 确定尺寸。长列表在外层放一块底板，行内只画选中和悬浮状态。
- `GlassGroup` 横排多个共用底板的普通 `nsh/base` Button。需要独立底板时直接使用多个 `GlassButton`。
- `enabled` 缺省时仅 macOS 请求玻璃。其他宿主对已验证的表面传入 `true`。关闭时用 `fallbackColor` 指定实色，传 `null` 则由外层提供底色。请求玻璃失败时保留安全底色。请使用对比度足够的前景色，避免在组件样式上叠加不透明背景或另一次模糊。
- `glassVariant` 可选 `frosted` 或 `clear`，用于 WGSL 的模糊和透色。原生路径对文字控件使用常规玻璃。`glassTone` 可选 `light` 或 `dark`，默认跟随应用。`reducedMotion` 只能进一步减少动效。
- 着色器默认胶囊形。自定义圆角时同步指定 `glassRadius` 和布局的 `borderRadius`，直角为 0。GTK 固定控件覆盖滚动内容时，将下层 Scroll 的 `onScroll` 纵向偏移传给 `backdropVersion`。参见 [Gallery.tsx](example/Gallery.tsx)。
- `glassBackend(os, enabled, available, version)` 返回候选路径 `native`、`shader` 或 `solid`。传入包导出的 `glassShadersAvailable()` 和 `platform.version`。当 NSH 触发 `onError` 时，同一应用实例停止请求并回退到实色。下层未报告的错误只能依靠填充层的底色，能力查询不能证明光学效果。`glassStyle(enabled, interactive, reduced)` 仅用于已选择原生材质的样式插槽。Windows 和 Linux 需要真实的 Shader 子视图。

## 宿主条件

| 平台 | 实现与边界 |
| --- | --- |
| macOS | NSH 采用系统材质。26 起支持常规玻璃，27 起支持互动，旧系统由 NSH 回退为背景模糊。 |
| Windows、Linux | 使用 NSH 的 `sample_backdrop` 和包内 WGSL。自建 Rust 宿主如关闭默认功能，须为对应 `nsh-platform-windows` 或 `nsh-platform-linux` 开启 `shader`。设备不可用时回退实色。独立窗口和另一个合成层里的弹窗可能无法读取底下的内容，应用应提供可读底色。 |
| Android | API 33 及以上尝试 NSH 的 RuntimeShader，同时保留深浅两种半透明底色，覆盖尚无背景或未加速的首帧。未知或更早的版本使用实色。API 36 ARM64 模拟器上磨砂和通透分别传入 regular 和 clear，按钮保留 interactive。两档实测下缘内折分别为 0 点、2 点，均低于 3 点要求。真机与旧系统仍待验证。 |
| 其他 | 使用实色。 |

本示例使用合成数据。复制本目录即可独立构建。仓库中的 `scripts/check_nsh_glass.py` 在干净副本中检查依赖、交互和两个入口。

## 复验真实折射

在一次性副本中把 `example/Capture.fixture.tsx` 改名为 `example/Capture.test.tsx`，执行 `nsh test --target macos example/Capture.test.tsx > capture.log 2>&1`。Windows、Linux 分别改用 `windows`、`linux`，Linux 按上面的说明指定进程环境。测试在当前目录写入截图，保留 UTF-8 日志。脚本在原仓库中以 Python、NumPy 和 Pillow 分析这些文件。

```sh
python3 -B qa/nsh_s3_chat/glass_platform.py --platform macos --folder /path/to/copy
```

Android 竖屏为两档材质各建一份干净副本。仅在副本中将 `example/MobileCapture.fixture.tsx` 改名为 `example/Capture.test.tsx`。磨砂执行 `nsh test --target android example/Capture.test.tsx --filter Frosted -j 1 > capture.log 2>&1`，通透在另一副本把过滤参数改为 `--filter Clear`。各自保留日志和原始 PNG。这条路径使用真实移动入口，检查按压和选中，不发出鼠标悬停事件。API 33 及以上的采集可用 `--platform android` 分析。旧设备请确认显示 Solid、按钮可操作且保留草稿，分析器会拒绝把实色回退当作折射证据。

同一滚动轨迹依次采集镜片和裸背景各 16 张。每档应有 41 张 PNG。通透组完成配对后会恢复磨砂，后续操作图只反映磨砂。要单独验证通透反馈，请在独立应用中切换至 Clear，保持该档并检查按住加号、选择 Lake 和输入框焦点。

在 Aleph 仓库根目录对每份原场景采集运行 `python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --verify-geometry --folder "$folder"`。`$folder` 指向包含 `capture.log` 和 41 张 PNG 的目录。额外的几何检查会在任一帧轮廓漂移或裁剪时拒收整组。折射未达标时，即使几何正确，命令也会输出测量结果并返回 1。

第五轮和第六轮在 API 36、1080×2280、420 dpi 上复现下缘不达标。第六轮分别使用 Apple M3 Max 和 SwiftShader，两个驱动下的结论一致。磨砂和通透的上缘均内移 4 点，下缘为 0 和 2 点，增益为 0 和 0.0039。两侧均须向内至少 3 点、增益大于 0.05 且相关大于 0.58。中心绝对位移至多 2 点且相关大于 0.65，运动标准差大于 2，镜片外平均绝对误差至多 2。两档分析命令均应保留 JSON 和失败退出码。采样器按日志中的 96 点镜片换算像素，拒收隐藏、越界或截断的镜片。检查上下边缘相对裸背景向内偏移、中心接近原位、镜片外像素匹配，以及控件反馈和菜单操作。请保留原图。折射结果只适用于该宿主、该设备和该表面。
