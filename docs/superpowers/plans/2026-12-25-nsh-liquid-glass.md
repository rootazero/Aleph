# NSH Liquid Glass 组件与 Aleph 聊天工作台实施计划

> 执行时使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans` 逐项完成，按复选框记录进度。

**目标**　在独立 NSH 演示和真实 macOS 聊天工作台中验证同一套苹果原生玻璃控件。

**架构**　`packages/nsh-liquid-glass/` 只依赖 NSH。Panel 在共享控件层决定何时使用原生材质，业务页面只传入现有内容和动作。Rust Core 保持状态和授权的唯一权威。

**技术栈**　Rust 1.101.0、NSH 0.11.0、TSX、macOS、Python 3.11 以上、现有桌面验收脚本。

**设计**　[已确认的设计与 B 方案](../specs/2026-12-25-nsh-liquid-glass-design.md)

## 全局约束

- 仅使用 `feat/nsh-glass-components` 工作树。用目录内相对路径执行下面的命令。每次只提交当前任务的明确路径，提交前运行 `git diff --check`。不推送、不发布。
- 仅 macOS 聊天工作台应用玻璃。系统 26 起提供常规材质，27 起提供互动。`solid` 一律实色，`frosted`、`clear` 下带字的玻璃均使用 `regular`。禁止嵌套玻璃和常驻动画。
- B 方案每个浮动工具独立，输入条整体一块。两端折叠按钮统一，左侧单个，右侧与通知共用一组。共享聊天工具栏移除像素伙伴。其余布局、键盘、菜单、授权与回退行为不变。
- 所有缺陷先写复现，测试通过后才收尾。记录真实限制及实测结果，保留升级后接入玻璃前的 `qa/nsh_s3_chat/desktop_light.py` 浅深色基线。

## 审查重点

1. 减少动态效果或按钮失效时，互动材质和事件均应符合当前状态。
2. 独立运行没有 Aleph 主题或图片时，前景仍然可见，控件能够响应。
3. 旧像素伙伴偏好与其他外观设置并存时，不得重置其他设置。
4. 输入法正在组合时切换外观，不能丢失草稿或创建第二个输入节点。
5. 只显示一个顶部操作或折叠侧栏时，不能留下空组、双重焦点或覆盖窗口控制区。

---

### Task 1　提供可单独运行的组件包

**文件**　新建 `packages/nsh-liquid-glass/index.tsx`、`packages/nsh-liquid-glass/example/{nsh.json,App.tsx,App.test.tsx}`、`packages/nsh-liquid-glass/README.md` 和 `scripts/check_nsh_glass.py`。依照 NSH CLI 的实际解析规则选择本地模块或 TSX 入口。避免为纯视图新增 Rust 桥。

**接口**　`glassStyle(enabled: boolean, interactive: boolean, reduced: boolean): ViewStyle` 选择 NSH 原生常规、互动或无玻璃。`GlassSurface(props: SurfaceProps): JSX.Element` 接收内容、圆角、回退颜色和样式，`GlassButton(props: GlassButtonProps): JSX.Element` 保留 NSH 按钮的事件、状态、引用、样式与可访问性，`GlassGroup(props: SurfaceProps): JSX.Element` 为行内普通操作提供背景。共享开关 `enabled?: boolean` 允许调用方关闭材质。无原生玻璃时保留可读背景。

- [ ] 在 `App.test.tsx` 写材质矩阵测试，先执行 `nsh test packages/nsh-liquid-glass/example`，确认缺少入口导致失败。

```tsx
test("motion and material policy", () => {
  expect(glassStyle(true, true, false).glassEffect).toBe("regular interactive");
  expect(glassStyle(true, true, true).glassEffect).toBe("regular");
  expect(glassStyle(true, false, false).glassEffect).toBe("regular");
  expect(glassStyle(false, true, false).glassEffect).toBe("none");
});
```

- [ ] 实现三个组件。按钮在禁用时取消互动，只有一个命中节点。用独立演示的滚动内容覆盖按钮、组、内容和实色回退，使用 NSH 自带资源。
- [ ] 在同一测试文件添加 `independent controls retain semantics`，点击后断言 `expect(app.shows("Count 1")).toBe(true)`、`expect(app.enabled("id:disabled")).toBe(false)` 和 `expect(app.count("id:count")).toBe(1)`。
- [ ] `python3 scripts/check_nsh_glass.py` 在 `target/` 内临时复制整个包，检查所有导入只指向本包或 NSH，运行 `nsh check`、`nsh test` 和 `nsh build`。任何失败返回非零状态。用 `nsh run packages/nsh-liquid-glass/example` 实测窗口缩放、滚动、禁用和点击。通过后按上述路径提交。

### Task 2　清理像素伙伴并保留已有偏好

**文件**　`interfaces/panel/` 下的 `modules/Chat.tsx`、`modules/chat/PixelCompanion.tsx`、`shell/{Shell.tsx,SettingsAppearance.tsx,prefs.ts,appearance.ts}`、`src/lib.rs`、`web/host.js`、`App.test.tsx`、`shared/ui_logic/src/prefs/{appearance,config,mod}.rs`、`locales/{en,zh-Hans}/settings.json`、`qa/nsh_s2_shell/plain_loopback.cjs` 及对应生成物。

**接口**　删除 `showPixelCompanion`、`companionComplete`、`pixelCompanion` 显示与写入路径。沿用现有偏好解码、外观合并与 `chat-composer-tools` 标识。

- [ ] 修改 `App.test.tsx` 的浮动工具栏测试和滚轮目标。以 `expect(app.count("id:chat-pixel-companion")).toBe(0)` 验证默认状态，以 `expect(directory.x - attach.x - attach.width).toBe(5)` 验证同一行工具的现有间距。用原测试名称的 `nsh test interfaces/panel/App.test.tsx --filter` 确认失败。
- [ ] 在已有 Rust 偏好测试中将原始数据带上 `{"pixelCompanion":"on","density":"spacious"}`，验证 `assert_eq!(prefs.appearance.density, Density::Spacious)`，断言保存结果不含 `pixelCompanion`。检查旧字段打开、关闭及缺失三种情况。
- [ ] 移除专属视图、偏好、旧导入和翻译，保留其他本地设置。用 `node tools/i18n/generate.mjs` 及仓库 Web 生成流程同步生成文件。将浏览器用例改为验证旧配置读入、其他外观项目变更后重载，以及像素伙伴始终缺席。
- [ ] 运行 `cargo test --locked -p shared-ui-logic prefs`、相关 NSH 过滤测试、`node --test interfaces/panel/web/host.test.mjs`。均通过后按本节路径提交。

### Task 3　接入聊天浮动工具和成对的顶部控件

**文件**　新增 `interfaces/panel/ui/Glass.tsx`，修改同目录 `index.ts`、`Button.tsx`、`GrowingComposer.tsx`、`TitleBand.tsx` 及 `interfaces/panel/modules/{Chat.tsx,chat/ComposerPopover.tsx}`、`interfaces/panel/shell/{Shell.tsx,prefs.ts,ChatSidebar.tsx,WorkspacePane.tsx}`。测试放在 `interfaces/panel/App.test.tsx` 与 `interfaces/panel/ui/TitleBand.test.tsx`、`TitleBand.fixture.tsx`。

**接口**　复用任务 1 的三个组件。`chatGlass(active: boolean): boolean` 在 Panel 适配层结合当前工作台、平台和实色偏好做出统一选择。当前浮动聊天布局决定激活范围。`PanelAction` 保留现有 `ActionProps` 行为，浮动工具复用现有布局和无障碍标签。标题栏通过左右插槽和原始操作引用接入。

- [ ] 添加 `floating chat uses independent glass tools` 和 `title glass follows its actual controls`，验证 `expect(app.count("id:chat-glass-input")).toBe(1)`、`expect(app.count("id:chat-glass-left")).toBe(1)`、`expect(app.count("id:chat-glass-right")).toBe(1)`，右侧无操作时断言为 0。`nsh test interfaces/panel --filter 'glass'` 应先失败。
- [ ] 添加 `chat material follows appearance without replacing input`，在 `await app.compose("label:Message", "zhongwen")` 后通过测试宿主变更外观，验证 `expect(app.count("label:Message")).toBe(1)` 并在提交组合后检查完整内容、焦点和发送次数。测试实色、非聊天、非 macOS 路径均没有激活态。
- [ ] 将原生浮动工具、输入框和顶部两端接到同一策略。保持现有输入节点，移除原生路径的重底色和大面积下渐隐，保护末端留白、测量与可拖动区域。工作区和通知保持独立焦点，禁用与隐藏不留空层。仅清理没有其他调用方的旧代码。
- [ ] 重跑过滤测试、`cargo test --locked -p aleph-panel-ui --test style_guard`、`just panel-tsx-bundle`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`。按本节路径提交。

### Task 4　实测对照、独立复验和文档

**文件**　复用 `qa/nsh_s3_chat/desktop_light.py`、`desktop_light_macos.py`。在 `qa/nsh_s3_chat/` 新增 `glass_macos.py` 与 `test_glass_macos.py`，记录 `docs/superpowers/runs/2026-12-25-nsh-liquid-glass.md`，更新 `docs/reference/{DESKTOP_SHELL,FEATURE_LOCATOR,DEVELOPMENT}.md`。

**接口**　`python3 qa/nsh_s3_chat/glass_macos.py --server PATH --shell PATH --out DIR` 使用隔离场景数据保存运行环境、原生视图证据、截图和可核查指标。复用独立包检查命令。

- [ ] 先测证据完整性。测试 `test_missing_native_evidence` 断言 `self.assertFalse(verified({}))`。再校验静态背景、缺失帧和重复采集不能误判。运行 `python3 -m unittest discover -s qa/nsh_s3_chat -p 'test_glass_macos.py'`，确认失败。
- [ ] 实现 `verified(report: dict) -> bool` 和隔离采集。复跑单测后按设计核验实际滚动、输入、弹出菜单、焦点、开合、缩放、深浅色和回退。基线和新程序分别至少三轮，报告中区分未实测项目、自动测量、人工观察与平台限制。
- [ ] 执行 `python3 scripts/check_nsh_glass.py`、`just panel-tsx-test`、`bash scripts/nsh_web_package.sh --stage-core` 与桌面检查。记录失败原因并补回归，用 `git diff --numstat` 区分依赖与手写代码。更新定位、构建和实测文档，运行 `graphify update .` 非 AI 刷新，确认可查询新入口。按本节路径提交。
