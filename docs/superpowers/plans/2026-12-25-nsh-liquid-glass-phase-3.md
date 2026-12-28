# NSH Liquid Glass 第三阶段 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 从同一套 NSH 组件提供可实测的动态玻璃，让用户清楚区分明暗与材质。

**Architecture:** 组件包按已验证的目标、表面与状态选择材质。Panel 只决定业务布局、用户偏好和现有交互。苹果使用系统材质，Android 优先使用 NSH 的平台能力，Windows 与 Linux 共用 WGSL。

**Tech Stack:** Rust 1.101.0，最低 1.99，NSH 0.11.0，TSX，WGSL，Python，wasm-bindgen 0.2.129。

**Spec:** [已确认的第三阶段设计](../specs/2026-12-25-nsh-liquid-glass-phase-3-design.md)

## Global Constraints

- 仅在新工作树开发。基线 `72a33c1647`。源码注释英文，文档中文，禁止修改用户系统偏好。仅本次可信套接字可使用 `/private/tmp` 独立 0700 目录，用后立即核对清除。
- 公共入口只用 `nsh`、`nsh/base` 和包内源码。保留现有调用签名、Rust 偏好和业务授权。无新运行时，无渲染器改动，无独立 Android 产品。改动底层须先给证据并获确认。
- 各端的动态折射均要在独立示例实测，有产品宿主的再测实际工作台。看不到实际背景变化的组合公开报告差距。先测失败，再改实现并复测。按任务分路径提交。

## Review Focus

1. 设备不能创建着色器或首帧暂缺时，前景可读、按键仍工作。
2. 组合输入时改材质或缩放，唯一输入节点和草稿保留。
3. 从通透进入标准、关闭设置再回来，配色独立，玻璃子项不会误导。
4. 上层禁用、减少动态效果及触屏没有悬浮时，反馈依然正确。
5. 弹窗跨合成层、边缘翻转或快速切换时不采到自己，焦点只还给正确来源。

---

### Task 1 · 独立组件与背景采样

**Files:** `packages/nsh-liquid-glass/{index.tsx,material.ts,shader.ts,example/App.test.tsx}`，`scripts/check_nsh_glass.py`。

**Interfaces:** `type GlassBackend = "solid" | "native" | "shader"`，`glassBackend(os: string, enabled: boolean): GlassBackend` 负责选择候选路径，`glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle` 保持兼容。`GLASS_SHADER: string` 由 `Shader` 消费。

- [ ] 增加 `material routes respect opt-out` 断言 `glassBackend("macos", false) === "solid"`、`glassBackend("linux", true) === "shader"`、`glassBackend("android", true) === "native"`，未知平台回退。增加 `disabled toolbar never animates` 与 `no device keeps a readable fill`，验证禁用和底色。
- [ ] `nsh test packages/nsh-liquid-glass/example` 观察缺少分派或材质的失败。
- [ ] 实现以几何和状态为输入的背景填充。在 Windows/Linux 绘制带圆角距离、边缘折射、模糊、色调和高光的 WGSL，限制采样位置，不引用时间。背景不接收点击。苹果和 Android 保持 NSH 的玻璃样式。仅在实测后启用对应平台默认值。
- [ ] `python3 -B scripts/check_nsh_glass.py` 隔离复制、测试与打包均成功。用 `nsh test --target macos packages/nsh-liquid-glass/example/App.tsx` 实按和截图，验证玻璃、标准、滚动后背景不同。
- [ ] `git add -- packages/nsh-liquid-glass scripts/check_nsh_glass.py && git commit -m 'feat: 按平台绘制独立 NSH 玻璃背景'`

### Task 2 · 独立示例和平台证据

**Files:** `packages/nsh-liquid-glass/example/{App.tsx,Gallery.tsx,Mobile.tsx,App.test.tsx}`，`qa/nsh_s3_chat/{glass_platform.py,test_glass_platform.py}`。

**Interfaces:** `Gallery(): JSX.Element` 共享桌面与移动主体。`glass_platform.py` 接收证据目录与平台，输出含实际宿主、采样变化、交互结果和回退状态的 JSON。

- [ ] 加 `gallery keeps input and selection`，对同一已选项悬浮另一项、触屏按压、弹窗关闭、减少动态效果和材质切换断言 `app.count("id:editor") === 1`、草稿不变。加 `test_static_or_tint_only_is_not_glass`，重复帧和仅线性叠色样本均不能通过折射判定。
- [ ] `nsh test packages/nsh-liquid-glass/example` 与 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass_platform.py'` 先看到目标缺失。
- [ ] 复用任务 1 的组件完成带字彩带、长文、独立与成组操作、状态诊断、导航、输入、回底部和弹窗。示例展示实色、磨砂、通透与浅深色，不依赖 Aleph。按设计的三种背景取证，分别增加控件数、关闭重开与空闲等待。
- [ ] 重跑两项检查。独立路径记录 Windows-test、Debian-test 的驱动、分辨率与缩放，以 `nsh test --target windows` 和 `nsh test --target linux` 驱动复制后的 `example/App.tsx`。Android 用 `nsh test --target android` 和 `nsh package --target android` 验证 `Mobile.tsx`，记录 API 33 以上和 API 32 以下、触摸键盘与恢复。核实实际可用工具链，失败不得标支持，回收本次远端资源。
- [ ] `git add -- packages/nsh-liquid-glass/example qa/nsh_s3_chat/{glass_platform,test_glass_platform}.py && git commit -m 'test: 用可操作的独立示例核对各端玻璃和回退'`

### Task 3 · 主题内的明暗模式和独立的界面材质

**Files:** `interfaces/panel/{shell/SettingsAppearance.tsx,shell/prefs.ts,App.test.tsx}`，`locales/{zh-Hans,en}/settings.json`，`tools/i18n/catalog.generated.json`，`interfaces/panel/i18n/generated.ts`。

**Interfaces:** 使用现有 `Translucency = "solid" | "frosted" | "clear"`，`Scheme` 保持独立，不增加存储字段。

- [ ] `appearance material is independent of scheme` 检查 `solid` 时无玻璃子项，开启默认 `frosted`，选择 `clear` 后同页关开恢复 `clear`，保存 `solid` 重开后再选为 `frosted`。确认旧 `clear` 重开显示玻璃、通透，明暗模式、两套已选主题与字号未变，Web 原三档保留。验证浅色三张、深色七张卡片仍可操作，切换到另一套主题或系统切换明暗不改材质。
- [ ] `nsh test interfaces/panel --filter 'appearance material'` 确认旧设置缺少两级选项。
- [ ] 修改现有设置页，「主题」内保留明暗模式及两组配色卡，紧随的「界面材质」独立成组，不新增颜色选项。选标准隐藏子项，选玻璃紧跟显示磨砂或通透。复用现有保存与回读，只在本页记忆最近一次玻璃选择，避免重复透明度选项。无有效路径时说明回退。`node tools/i18n/generate.mjs` 同步翻译。
- [ ] 重跑定向测试及 `node tools/i18n/generate.mjs --check`。实际检查宽窄窗、键盘切换、字号放大、恢复与英文文案。
- [ ] `git add -- interfaces/panel/{shell/SettingsAppearance.tsx,shell/prefs.ts,App.test.tsx,i18n/generated.ts} locales/{en,zh-Hans}/settings.json tools/i18n/catalog.generated.json && git commit -m 'feat: 分开颜色模式与标准或液态玻璃材质设置'`

### Task 4 · 工作台和弹层

**Files:** `interfaces/panel/ui/{Glass,Surface,Button,Field,Layout,GrowingComposer,TitleBand}.tsx`，`interfaces/panel/modules/{Chat,chat/TranscriptList,chat/ComposerPopover}.tsx`，`interfaces/panel/shell/Shell.tsx`，`interfaces/panel/App.test.tsx`。

**Interfaces:** `desktopGlass(): boolean`、`chatGlass(active = true): boolean` 保留业务边界，使用任务 1 已验证的能力。`popupSurface(selector = true)` 的普通路径保留。

- [ ] 扩展 `chat glass material follows appearance without replacing input`、`navigation glass keeps selection while hovering another row`、`selector glass restores focus only for the current close`。断言 6 个工具、1 个编辑器、组合输入草稿、空白禁发、附件与停止，选中和悬浮共存，快速开关只还原当前焦点。
- [ ] `nsh test interfaces/panel --filter glass` 确认支持平台仍走旧分支。
- [ ] 通过共享组件接入有效表面，区分普通模糊、材质能力和浮动布局。保留整栏一层、左右折叠、输入框共用 36 点语音发送、来源键跳转和单下箭头。弹层使用可用的背景容器，无法跨层取样时保留可读回退并记录证据。
- [ ] 重跑定向检查与 `python3 -B scripts/check_nsh_selectors.py --json`，实测翻转、外点、关闭、切换输入、列表滚动和两端折叠。确认无每行材质和重复提交。
- [ ] `git add -- interfaces/panel/ui interfaces/panel/modules interfaces/panel/shell/Shell.tsx interfaces/panel/App.test.tsx && git commit -m 'feat: 在共享工作台按能力接入玻璃表面'`

### Task 5 · 复测和交付

**Files:** `.github/workflows/aleph-core-ci.yml`，`scripts/tests/test_check_nsh_glass.py`，`packages/nsh-liquid-glass/README.md`，`docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,DEVELOPMENT}.md`，`docs/superpowers/runs/2026-12-25-nsh-liquid-glass-phase-3.md` 及同名证据目录。

**Interfaces:** 任务 2 的 JSON 和 `qa/nsh_s3_chat/glass_macos.py`、`glass_scenes.py` 原始证据，按设计中四种状态报告。

- [ ] `test_platform_evidence_triggers_ci` 检查源码、着色器、示例、移动入口和证据检查均能触发 CI。`python3 -B -m unittest scripts.tests.test_check_nsh_glass` 先确认未覆盖项。
- [ ] 扩展 CI 路径和检查。运行组件隔离、选择器、四组脚本单测、聊天 QA、`just panel-tsx-test`、`just panel-tsx-bundle`、`cargo test --locked -p aleph-panel-ui --test style_guard`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`、`bash scripts/nsh_web_package.sh --stage-core`、`cargo build --locked --bin aleph-server`、`cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel`，逐项核对退出码与跳过项。
- [ ] 同服务交替三轮，记录 1200 × 815 和 880 × 620，核对 11 → 12 → 11、1 → 2 → 1、实色 0、20 次输入与 4.5∶1。按设计记录各端延迟、资源和对照图视频。无法覆盖的项目标明原因。检查实测目录和远端清理结果。
- [ ] `git diff --numstat 72a33c1647` 分类统计，更新文档与复现命令。`graphify update . --no-cluster` 刷新后核对新入口。`git diff --check` 和文档本地链接检查通过。
- [ ] 按以上路径提交 `test: 持续验证跨平台玻璃并同步实测与参考手册`，整分支独立审查，修复有效问题并重跑相关验证。
