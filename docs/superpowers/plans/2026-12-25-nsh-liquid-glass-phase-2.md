# macOS 导航、悬浮提问与选择器玻璃 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 macOS Panel 实现用户确认的方案 A，并用可重复的实窗操作证明四项体验和回退。

**Architecture:** 由 Panel 根据平台、外观、导航范围和弹窗用途选择现有 NSH 玻璃样式。单个原生表面承载普通控件，行只表达状态。先验证证据模型，再把改动逐个接入真实宿主。

**Tech Stack:** Rust 1.101.0、NSH 0.11.0、TSX、Python、Swift、AppKit、ScreenCaptureKit。

**Spec:** [已批准的设计 5d8ec69b07](../specs/2026-12-25-nsh-liquid-glass-phase-2-design.md)

## Global Constraints

- 只在 `.worktrees/nsh-glass-navigation`、`feat/nsh-glass-navigation` 工作。基线 `32218fb5b8`。本地按路径提交，不签名、合并、推送或发布。
- 最低 Rust 1.99。保留 NSH 平台补丁、Rust Core 状态与授权、首版聊天控件。通用包只依赖 `nsh`、`nsh/base`，优先复用已有 API。
- macOS 26 起用 `regular`，27 起才允许独立按钮用 `regular interactive`。实色无玻璃无模糊，减少动态时禁互动材质。其余平台、触屏和内嵌内容保留原外观。代码注释英文，文档中文。
- 临时文件、缓存、隔离测试数据和未归档证据留在树内 `target/phase2`。仅通信端点可使用每轮独立的 `/private/tmp/nsh-qa-glass-*`，权限 0700，退出清理。不得更改系统偏好或使用真实会话。
- 每步先看到预期失败或实窗复现，再做最小改动和复测。新发现的缺陷要加回归，移除替代后的重复逻辑。提交用 `git add -- <本任务路径>` 和 `git commit -m "<本任务说明>" -- <相同路径>`。

## Review Focus

1. 未出现目标弹窗却恰有同数原生视图，应判失败（任务 1、5）。
2. 选中行与次级按钮间移动或过滤复用后，旧行不可残留悬浮（任务 2）。
3. 相同文本来自不同消息，跳回必须依赖键，来源消失时不误跳（任务 3）。
4. 选择后立刻重开，前一次焦点恢复不能抢走新的焦点（任务 4）。
5. 新增自绘候选或同名组件新增第二处调用不能绕过覆盖清单（任务 4）。

---

### Task 1 · 首版与二期的证据模型

**文件与接口**　修改 `qa/nsh_s3_chat/glass_macos.py`、`test_glass_macos.py`。沿用 `complete(report: dict) -> bool`，新增 `expected_views(version: str, *, solid: bool, tools: int, composer: bool, left: bool, right: bool, sidebar: bool, pinned: bool, popup: bool) -> int`。新版场景与早期零玻璃、首版明确分开。

- [ ] 在 `GlassEvidence` 添加 `test_scene_counts`、`test_missing_popup_and_leaked_view`。常规 6 工具、输入条与两侧标题组均存在，含左栏与提问。断言 `self.assertEqual([expected_views(v, **scene) for v in ('legacy', 'v1', 'v2')], [0, 9, 11])`。开选择器 12，设置仅底板加菜单 2，实色 0。模拟缺控件、重复帧、关闭仍残留或没有背景变化，均断言失败。
- [ ] 执行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p test_glass_macos.py`，先确认因缺场景计算或错误接受证据失败。
- [ ] 实现精确计数和各阶段校验。保留 `--baseline`，增加 `--v1`，默认二期。按可见性与阶段预先定义期望。保留工具、20 键、输入框、草稿、缩放、顶部三按钮、掉帧和 4.5∶1 检查。
- [ ] 重跑专项，所有单测通过。重放首版有效样本，按首版通过、按二期拒绝。提交「按场景核验首版与二期原生玻璃」。

### Task 2 · 单一导航底板与行反馈

**文件与接口**　修改 `interfaces/panel/ui/Glass.tsx`、`ui/Surface.tsx`、`modules/Sessions.tsx`、`App.test.tsx`。以 `desktopGlass(): boolean` 共用外观开关，保留 `chatGlass(active = true): boolean`。导航列提供局部 NSH 上下文，限定 `NavigationRow` 与自绘历史行。核对 `shell/{Shell,Sidebar,ChatSidebar,SettingsSidebar}.tsx` 的挂载位置。

- [ ] 添加 `navigation glass keeps selection while hovering another row`。用已有桌面会话夹具记录 `app.viewStyle("id:history-s-1")?.backgroundColor` 和另一行的边线。断言 `expect(selectedAfter).toBe(selectedBefore)`、`expect(hoverBorder).not.toEqual(idleBorder)`。移到重命名再移开，过滤后确认离开恢复，禁用不激活，设置分类和内容列表分别验证适用范围。
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter "navigation glass"`，先确认旧行缺少玻璃高亮的边界反馈。
- [ ] 只在桌面导航列的原 `View` 合并 `glassStyle`。保留宽度与标题边距，清除遮盖底板的行背景。选中有前导标记，悬浮有轻边，焦点和按下分开，保持次级按钮命中。无逐帧循环，无逐行玻璃。
- [ ] 复跑上述测试和 `--filter "desktop sidebar" --filter "chat glass"`，对照首版实拍检查选中、悬浮和开合。提交「在一块导航玻璃上区分选中、悬浮与焦点」。

### Task 3 · 保持可跳回的顶部提问

**文件与接口**　修改 `interfaces/panel/modules/chat/TranscriptList.tsx`、`interfaces/panel/App.test.tsx`。使用任务 2 的 `chatGlass` 和已有 `PanelAction.glass?: () => boolean`，不改列表数据协议。

- [ ] 在现有提问测试增加 `pinned glass follows the source key`。两条同文、长中文、重启优先、面板开合和切会话时核对 `expect(app.count("id:chat-pinned-prompt")).toBe(1)`，跳回后为 0。移除目标键后断言原位置未误跳，记录首版遮挡正文的实窗复现。
- [ ] 执行 `nsh test interfaces/panel/App.test.tsx --filter pinned`。保留已通过的行为断言，用任务 1 的原生计数与背景采样确认旧版缺少提问材质。
- [ ] 原按钮启用材质时移除不透明覆盖，保留回退、截断、完整名称、标题安全区、`pointerEvents: "box-none"` 和 `viewOffset: props.topInset + 44`。
- [ ] 重跑提问测试并核对实窗。提交「让顶部悬浮提问保留原文定位和可读折射」。

### Task 4 · 选择器清单与弹出层

**文件与接口**　新建 `scripts/check_nsh_selectors.py` 和 `scripts/tests/test_check_nsh_selectors.py`，公开 `inventory(root: Path) -> list`，记录路径、组件、入口与用途。修改 `interfaces/panel/ui/{Glass,Layout,Field}.tsx`、`modules/chat/{ComposerPopover,ComposerProjects,ChatSessionOptions,ModelPicker,ReasoningPicker,TeamRosterPopover}.tsx`、`modules/Chat.tsx`、`shell/{GatewayProviders,ThemePicker}.tsx` 和 `App.test.tsx`。混用容器新增 `selector?: boolean`，默认保留操作菜单外观。复用任务 2 的平台条件。

- [ ] 在临时目录构造同文件新增第二个入口、未知自绘候选与内嵌候选，断言 `self.assertNotEqual(result.returncode, 0)` 拒绝未归类改动。用 `python3 -B -m unittest scripts.tests.test_check_nsh_selectors` 确认先失败。
- [ ] 实现清单和校验，按设计逐项核对 21、3、5、6 处不同层次的控件、自绘列表、排除理由。运行 `python3 -B scripts/check_nsh_selectors.py` 和单测，预期未知项为 0。提交「检查 Panel 选择器与例外清单」。
- [ ] 增加 `selector glass restores focus only for the current close`，对模式、协议、日期、成员和普通单选验证按键、禁用、取消和一次提交。关闭立刻重开，用 `await app.keyboard.press("escape")`、`await app.keyboard.press("enter")` 验证触发器能重新打开，断言 `expect(app.shows(option)).toBe(true)`。再以新弹窗内方向键与回车选中的结果断言 `expect(changes).toEqual([next])`，外点与 Tab 不抢焦点。以 `nsh test interfaces/panel/App.test.tsx --filter "selector glass"` 和首版实窗复现缺失的反馈。
- [ ] 先用共有的 `popupStyle`、`popupClass` 组合规则接入一个单选、一个日期和一个自绘选择器。合并尺寸、位置、阴影、圆角，校验边缘翻转、输入法组合、滚动、背景和 4.5∶1 对比度。保留内嵌、确认框与动作菜单。按任务 1 的原生计数确认三类浮层有效。
- [ ] 传播到清单内所有真选择器，补齐触发器焦点引用与关闭竞争检查。重跑专项和清单，分别验证模式与权限、语音不可用、多选等待确认、空值和失败重试。提交「统一选择器弹窗材质和焦点恢复」。

### Task 5 · 可重复实机对照与交付

**文件与接口**　扩展 `qa/nsh_s3_chat/{glass_macos.py,test_glass_macos.py,desktop_light_macos.py}`，复用 `capture(server, shell, out, scene, theme, *, exercise=None, translucency=None)` 与 `p16_mac.swift`。独立场景脚本 `qa/nsh_s3_chat/glass_scenes.py` 负责实窗动作、计时、输出检查。修改 `.github/workflows/aleph-core-ci.yml`、`docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,DEVELOPMENT}.md` 和 `packages/nsh-liquid-glass/README.md`，新建 `docs/superpowers/runs/2026-12-25-nsh-liquid-glass-phase-2.md` 与同名素材目录。

- [ ] 添加 `test_popup_requires_visible_options`、`test_stale_frame_is_not_a_response`。缺目标选项、动作前旧帧、窗口不匹配与重复序号均拒绝。运行任务 1 的专项确认失败。
- [ ] 实现场景与计时。对应进程、可执行文件与窗口范围都要匹配。保存控件快照、背景差异、原生数、CPU、峰值内存与动作至首帧时间。分别检查悬浮、回跳、打开、滚动、关闭、焦点和多次恢复。重跑专项，并检查脚本帮助。
- [ ] 执行 `python3 -B scripts/check_nsh_glass.py`、`python3 -B -m unittest scripts.tests.test_nsh_version scripts.tests.test_check_nsh_glass scripts.tests.test_check_nsh_selectors scripts.tests.test_patch_nsh_web_nonce`、`python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_*.py'`。CI 同步脚本路径和命令。
- [ ] 运行 `just panel-tsx-test`、`just panel-tsx-bundle`、`cargo test --locked -p aleph-panel-ui --test style_guard`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`、`bash scripts/nsh_web_package.sh --stage-core`。先在树内准备与锁一致的 wasm-bindgen 0.2.129。全部应退出 0。
- [ ] 运行 `cargo build --locked --bin aleph-server` 与 `cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel`。分别运行 `python3 -B qa/nsh_s3_chat/desktop_light.py --help`、`python3 -B qa/nsh_s3_chat/glass_macos.py --help`。在同一服务构建与隔离数据下完成三轮交替。复查 1200 × 815、880 × 620，覆盖设计中的主题、交互与边界，存同尺寸前后图和三段视频。退化时定位、加回归后重测。
- [ ] 更新实测记录、清单、README、功能定位和开发文档。列出各入口证据和未验证项，报告 P50、P95、长帧与分项 `git diff --numstat 32218fb5b8`。提交「记录二期玻璃的操作覆盖与实测对照」。独立审查整分支，修复有效问题并复测。在本树执行无 AI 的 `graphify update . --no-cluster`，验证新入口、Git 状态和临时通信目录清理。

### Task 6 · 合并语音与发送按钮

**补充设计**　[同位切换](../specs/2026-12-25-nsh-composer-action-design.md)。在同一分支完成后统一执行任务 5 的整分支审查。

- [ ] 在 `interfaces/panel/App.test.tsx` 添加 `macOS composer action` 场景，空草稿只能找到语音按钮，输入空格或中文后只能找到发送，清空恢复，比较命中框。运行 `nsh test interfaces/panel/App.test.tsx --filter "macOS composer action"`，先确认旧实现同时显示两个目标。
- [ ] 在 `interfaces/panel/modules/Chat.tsx` 根据现有草稿、截图、运行与排队状态推导右端操作，复用原生输入底板和已有语音触发器。保留停止、禁发、长按、焦点和其他平台操作。更新 `qa/nsh_s3_chat/desktop_light_macos.py` 空态测量并补测试。
- [ ] 重跑浮动输入、语音、停止、实色与跨平台回归。打包桌面宿主，用西湖场景核验语音、输入后发送和清空恢复，保留前后截图与玻璃数。更新功能定位、桌面参考和实测记录，按路径提交。
