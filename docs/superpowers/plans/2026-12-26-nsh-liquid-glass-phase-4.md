# NSH 液态玻璃第四阶段 Implementation Plan

> 执行时按所选方式使用 superpowers:subagent-driven-development 或 superpowers:executing-plans，逐项核对。

**Goal:** 在独立 Android 示例验证原生双材质，在三端桌面验证默认窗口底色并减少有证据的交互回退。

**Architecture:** Rust Core 保持现有偏好、状态与授权。Panel 按深浅与默认主题选择绘制层，独立包按平台和动效映射 NSH 现有接口。采集和判定分离。

**Tech Stack:** Rust 1.101.0，最低 1.99，NSH 0.11.0，TSX，Python，Android API 36。

**Spec:** [第四阶段设计](../specs/2026-12-26-nsh-liquid-glass-phase-4-design.md)

## 全局约束

仅在 `.worktrees/nsh-glass-android-perf` 操作。`CARGO_BUILD_JOBS=1`，NSH 测试 `-j 1`。图谱、实窗和构建错峰运行。保留 `ad00fcba94` 产物供回测，禁止改共享 SDK、用户环境或底层渲染器。每项只提交对应文件。

### 1. Android 原生材质

- [ ] 在 `packages/nsh-liquid-glass/example/App.test.tsx` 覆盖 clear、交互、降低动态和非法 API，隔离副本运行 `nsh test example -j 1` 确认原实现失败。
- [ ] 修改 `packages/nsh-liquid-glass/material.ts` 和 `packages/nsh-liquid-glass/index.tsx`，仅在 Android 将 `glassVariant` 传给材质映射。保留 `glassStyle(true,true,false)` 默认返回 `regular interactive` 与保护色。
- [ ] 运行 `nsh check example`、独立测试和 `nsh build example/Mobile.tsx -o mobile`，检查桌面与四个移动视口；提交包修正。

### 2. 设备验证

- [ ] 在 `qa/nsh_s3_chat/test_glass_platform.py` 添加 SDK 不存在、PATH 错误、镜像缺失、序列号错配的失败测试。执行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass_platform.py'`。
- [ ] 在 `qa/nsh_s3_chat/glass_platform.py` 或独立 `glass_android.py` 增加仅检查、不安装的前置模式，检查设备与 AVD 归属。调整 `packages/nsh-liquid-glass/example/captureGallery.ts` 与移动夹具，使两个模式分别留存 16 对截图并核对恢复。保留错平台和假折射阴性测试。
- [ ] 用专用模拟器运行开发宿主、`nsh package --target android --abi arm64-v8a example/Mobile.tsx`、安装与触屏测试。用 `glass_platform.py --platform android --folder` 分别复算，不更改原阈值；提交检查和夹具。

### 3. 默认主题背景

- [ ] 以 `qa/nsh_s3_chat/desktop_light_macos.py` 的同窗口历史、新建、历史流程复现；在 `interfaces/panel/App.test.tsx` 或 `interfaces/panel/ui/Surface.test.tsx` 增加默认与自定义深浅、非桌面、回退测试，先确认失败。
- [ ] 核查 `shared/ui_logic/src/prefs/appearance.rs` 默认枚举及 `interfaces/panel/shell/prefs.ts`。在 `interfaces/panel/shell/Shell.tsx`、`interfaces/panel/ui/Surface.tsx` 统一根与主内容绘制条件，验证 `interfaces/panel/modules/Chat.tsx` 淡出与底板，保留禁用语义。
- [ ] 运行针对性 NSH 测试与 `just panel-tsx-bundle`，复测历史、空会话和草稿，与相同外观的原生窗口取样比较；提交默认底色改动。

### 4. 桌面性能

- [ ] 用 `qa/nsh_s3_chat/glass_desktop.py`、`glass_macos.py` 与 `glass_load.py` 保留起点首开和再开、首两键及滚动数据，排除失焦和缺样，执行单块、多块及无玻璃对照。
- [ ] 在 `qa/nsh_s3_chat/test_glass_desktop.py` 或对应 Panel 测试固化可复现的问题，先运行失败用例。检查 `interfaces/panel/ui/Glass.tsx`、`packages/nsh-liquid-glass/index.tsx` 的失效来源，仅消除已证实的冗余。底层变更另行确认。
- [ ] 重测失败用例及主题、滚动、弹层、禁用、重挂载与降级，提交可验证改进。没有证据时保留诊断。

### 5. 同提交复验和文档

- [ ] 同一提交导出独立包，复验 Android 和桌面，逐端检查 `--verify-bundle`，与起点交替至少三轮，记录原始样本、窗口尺寸、首帧变化、帧间隔和资源。
- [ ] 运行设计列出的分组和全量检查，按结果更新 `docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md`、`docs/reference/DEVELOPMENT.md`、`packages/nsh-liquid-glass/README.md`、`.github/workflows/aleph-core-ci.yml`，提交 `docs/superpowers/runs/2026-12-26-nsh-liquid-glass-phase-4.md` 与复算资料。
- [ ] 独立审查分支，修正并重测，回收本轮临时资源，执行 `graphify update . --no-cluster`，列明未验证及未达标项。保留工作树，不合并、不推送。
