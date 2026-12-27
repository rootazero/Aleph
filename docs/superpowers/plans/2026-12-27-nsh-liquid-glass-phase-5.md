# NSH 液态玻璃第五轮 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 复现 Android 下缘和 Linux 首开问题，修复可证实的应用层错误，交付同版本跨端实测。

**Architecture:** Rust Core 维护状态和权限，Panel 处理界面，宿主仅适配协议与 I/O。用现有 QA 和隔离副本诊断，独立包只依赖 `nsh` 与 `nsh/base`，不改 NSH、底层渲染器或共享 WGSL。

**Tech Stack:** Rust 1.101.0（最低 1.99）、NSH 0.11.0、TSX、Python、Pillow、NumPy、Node、Swift、Android API 36 ARM64。按锁文件使用 wasm-bindgen 0.2.129 和 windows 0.62.2。

**Spec:** [已批准的第五轮设计](../specs/2026-12-27-nsh-liquid-glass-phase-5-design.md)（`d683f2f7ba`）。执行者同时阅读设计与本计划。

## Global Constraints

- 只写 `feat/nsh-glass-edge-startup` 隔离树，基准 `4b3b9c7fce2215e8aa924cbef3aa1339c649a9ec`。分项按路径提交。不得合并、推送、部署、签名发布或修改系统与共享缓存。
- `CARGO_BUILD_JOBS=1`，所有 `nsh test` 加 `-j 1`。编译、模拟器、实窗、图谱串行，内存压力或路径异常暂停相应负载。临时输出 `target/qa/`，归档 `E=$PWD/.superpowers/verification/phase5`。仅必要的 macOS IPC 套接字可在已授权的 0700 短路径。
- 复用本轮隔离环境、唯一标记和所有权清单。逐步记录命令、退出码、原始输出与哈希，中文文档、英文注释。故障先复现再修复，诊断分支不得进入产品或计时包。

## Review Focus

1. 非整数密度或边缘越界导致切片静默截短，必须拒收。
2. 通透采完切回磨砂后，不能把反馈误记为通透。
3. 模型触发器缺失但会话操作存在时，不能把另一弹窗计入首开。
4. 空列表、加载、失败、成功不可合并，旧请求不能覆盖新会话。
5. 外观回执迟到或失败时，根背景须保持正确，输入草稿和组合态不丢。

---

### Task 1 Android 采集与对照

**Files:** `qa/nsh_s3_chat/{glass_platform.py,test_glass_platform.py}`、`packages/nsh-liquid-glass/example/{captureGallery.ts,MobileCapture.fixture.tsx}`，包内 `material.ts`、`index.tsx` 仅在传参错误已证实时改。

**Interfaces:** 沿用 `compare(raw, lens, scale)` 与 `measure(folder, platform)` 的字典结果和退出语义。新增 `profile_bounds(rect: dict, width: float, shape: tuple) -> tuple[slice, slice]`，返回行列取样范围。

- [ ] 在 `Refraction` 添加 `test_profile_bounds_at_fractional_scale` 和 `test_reject_clipped_profile`，并复用现有静止、纯模糊、双侧内折对照，补反向、单侧和非有限输入。

```python
rect = dict(x=24, y=176, width=1080 / 2.625 - 48, height=96)
rows, cols = profile_bounds(rect, 1080 / 2.625, (2280, 1080, 3))
self.assertEqual((rows.start, rows.stop, cols.stop - cols.start), (462, 714, 58))
with self.assertRaises(ValueError):
    profile_bounds(rect, 1080 / 2.625, (713, 1080, 3))
```

- [ ] 执行 `PYTHONPATH=qa/nsh_s3_chat python3 -B -m unittest test_glass_platform.Refraction`，先确认缺失保护，再按原算法从第一帧尺寸计算并验证边界，拒绝错位、截断和错误路由。原有小数舍入与全部阈值不变，重跑全部通过。
- [ ] 在两个临时干净副本运行 README 的 Frosted、Clear 采集。原夹具保持 41 张，单独的交互轮在切回前断言 `app.shows(variant)`，检查按压、焦点与选中。强制回退与自然路径分列。每档运行 `python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --folder "$copy"`，逐值比较归档 16 对并保留真实失败退出码。
- [ ] 用已授权隔离模拟器按设计复验四视口、设备交互、无加速与可读性。保留五组单变量、正负已知位移和原生映射证据。只有违反参数契约且原场景能复现才改包并双档重测，否则交最小复现并写明未达标。执行 `nsh check example`、`nsh test example -j 1`、`nsh build example/Mobile.tsx -o mobile`，验证开发运行与源码 APK 分列。
- [ ] `git diff --check` 后按本项改动路径提交采集保护与复现说明。

### Task 2 Linux 首开、可操作状态与归因

**Files:** `qa/nsh_s3_chat/{glass_desktop.py,desktop_light_linux.py,test_glass_platform.py,README.md}`，复用 `desktop_light_fixture.py`、`fixture_provider.py`，诊断副本用 `interfaces/panel/modules/chat/ModelPicker.tsx`、`interfaces/panel/ui/Layout.tsx`。

**Interfaces:** 在 `glass_desktop.py` 提取 `model_trigger(rows: list) -> dict`。`require_complete_run(run)` 保持旧档可复算，新采集增加可核对的触发器、结果和取样边界。成功路径单独输出，使用既有 `native_session` 隔离配置。

- [ ] 新增 `DesktopInput.test_missing_model_trigger_rejects_session_action` 和 `test_popup_outcomes_stay_separate`。运行 `PYTHONPATH=qa/nsh_s3_chat python3 -B -m unittest test_glass_platform.DesktopInput`，验证替代触发器和混合数据未被拦截。

```python
with self.assertRaises(ValueError):
    model_trigger([dict(name='会话操作', extents=[1, 2, 3, 4])])
with self.assertRaises(ValueError):
    summarize([dict(run, popup_outcome='error'), dict(run, popup_outcome='choices')])
```

- [ ] 只接受唯一“选择对话模型”且尺寸有效的触发器。记录注入、每次抓图、首次过阈，诊断轮另测选项出现、可操作和选择回执。错误、空、加载、可用分组。缺样拒收。重跑定向测试和旧档 `--summary`。
- [ ] 用同一西湖种子分别启动常规和本地回环模型配置，验证真实 `chat.models.list` 返回值分支。按设计验证重试、关闭重开、延迟回执与会话切换，若旧回执可覆盖新请求，先在 `interfaces/panel/App.test.tsx` 重现，再修对应失效条件。
- [ ] 隔离副本记录挂载、布局、失效和调用次数。运行实色及 Bare、Lens、Grouped、恢复对照，保留可获取的底层事件，阶段不可见处标未知。用同操作编号检查先后，不将不同钟源相减。首弹保留启动直接开和标准流程两条路径。
- [ ] 有归因证据时只删除重复工作，交替检查首开、启动、再开和功能；代价转移则舍弃。移除全部临时计时与诊断改动，提交 QA 及已证实的应用修复。

### Task 3 默认外观与淡出

**Files:** `interfaces/panel/{App.test.tsx,shell/Shell.tsx,ui/titleBandModel.ts}`、`qa/nsh_s3_chat/{glass_desktop.py,test_glass_platform.py,glass_scenes.py,glass_macos.py}`。仅在失败能定位时修改实际样式或回执逻辑。

**Interfaces:** Shell 根 `testID="panel-shell-root"`，通过 `app.viewStyle` 读取。遮罩对照保留同位置两张原图与逐行 RGB 绝对差，输出到 `$E`。

- [ ] 在 `App.test.tsx` 添加 `window scheme keeps the shell opaque until the matching reply`，挂起 `aleph.windowScheme`，检查未回执、过期、失败与正确回执。用 `nsh test interfaces/panel -j 1 --filter 'window scheme'` 确认断言可捕捉根节点缺失或错误透明。

```tsx
const root = () => app.viewStyle("id:panel-shell-root");
expect(/^#[0-9a-f]{6}(ff)?$/i.test(root()?.backgroundColor ?? "")).toBe(true);
expect(root()?.effectiveOpacity).toBe(1);
// The NSH test API exposes backgroundColor and opacity only for this check.
await app.waitUntil(() => root() != null && root()?.backgroundColor == null);
expect(root()?.effectiveOpacity).toBe(1);
```

- [ ] 补根标识，重跑定向测试。复查 `chat glass material follows appearance` 的草稿、输入法和发送断言。用隔离副本开关对应 mask，保持其余布局一致。同图对照 `assert np.all(delta == 0)`，错位截图拒收。记录淡出起止行、固定内容和未遮罩区域差异。
- [ ] 复用 `count_views` 独立检查七场景首帧、稳定及反复开合，保留 11→10 异常复核结果。按设计检查禁用、焦点、选择器、手势、字号、语言与有无可运行代理。按路径提交根样式回归和 QA。

### Task 4 回归与候选冻结

**Files:** `.github/workflows/aleph-core-ci.yml`、`docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,DEVELOPMENT}.md`、`packages/nsh-liquid-glass/README.md`、`qa/nsh_s3_chat/README.md`、两端 `vendor/nsh-platform-*/ALEPH.md`。仅修改实际过期处。

**Interfaces:** 输入起点与候选 Git 对象，输出逐条日志、退出码、跳过数及宿主内嵌验证记录。

- [ ] 串行运行 `just panel-tsx-bundle`、`nsh test interfaces/panel -j 1`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs`、`just panel-tsx-web`。覆盖 `just panel-tsx-test` 三项，核对 Web 安全检查。
- [ ] 执行 `python3 -B scripts/check_nsh_glass.py`、`python3 -B scripts/check_nsh_selectors.py --json`、`node tools/i18n/generate.mjs --check`、`python3 -B -m unittest scripts.tests.test_nsh_version scripts.tests.test_check_nsh_glass scripts.tests.test_patch_nsh_web_nonce scripts.tests.test_check_nsh_selectors`、`python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_*.py'`。按 CI 在 QA 目录跑 `node --test motion_contract.test.mjs`、`node motion_bench.mjs`。
- [ ] 执行 `cargo test --locked -p aleph-panel-ui --test style_guard`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`、`cargo build --locked --bin aleph-server`。按四期命令核对相关平台测试、翻译和选择器覆盖。失败查起点并记录，逐条解释跳过或忽略。
- [ ] 核对文档与 CI 路径，独立审查从 `4b3b9c7fce` 至候选的整分支，修正、复验、按路径提交并冻结候选。

### Task 5 配对验证与归档

**Files:** `docs/superpowers/runs/2026-12-27-nsh-liquid-glass-phase-5.md`、`$E/README.md`、`$E/SHA256SUMS` 和同目录复算脚本、独立包与实测数据。

**Interfaces:** 各端起点和候选的宿主、同一服务、同一场景。以 `glass_desktop.py --verify-bundle "$bundle" --shell "$shell"` 输出匹配哈希为入场条件。

- [ ] 每端交替至少三对。按设计各端窗口尺寸运行 `glass_desktop.py`、`glass_macos.py`、`glass_scenes.py` 和 `glass_load.py`，录像独立。Windows/Linux 核对 `assert [len(r[k]) for k in ('key_ms','scroll_ms','popup_ms')] == [20,6,3]`，macOS 保留全段及首两键。触发器、响应、窗口归属和草稿异常都留档重做。变更候选代码后重采三端。
- [ ] 从冻结提交 `git archive` 导出独立包并解压复验。以非 AI `graphify update . --no-cluster` 刷新并复核缺失项及调用边。复算各轮、端内配对、首开与再开、资源及分类行数，按设计区别未知项、失败和回退。
- [ ] 去敏回传并核验哈希后按所有权清单回收本轮两台虚拟机和本地临时资源，复查设备、任务、端口和目录。写入报告、清理记录及证据索引，执行 `shasum -a 256 -c SHA256SUMS`。核对链接、最终差异与工作树状态，本地提交报告并保留隔离树。
