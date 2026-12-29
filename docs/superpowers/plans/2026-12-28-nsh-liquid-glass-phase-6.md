# NSH 液态玻璃第六轮实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标**　确定 Linux 模型列表首次可见与可选的边界，复核 Android 下缘与 Windows 桌面，保留实测有效的最小改动。

**架构**　应用诊断副本用本地序号关联现有日志。独立进程做单次点选。正式版只用外部观测，Rust Core 保持唯一授权，Panel 负责业务界面，宿主只做 I/O 和协议适配，动态能力沿用 Capability。

**技术栈**　Rust 1.101.0、NSH 0.11.0、wasm-bindgen 0.2.129、Python 3、Pillow、NumPy、X11、UI Automation、Android API 36。

**设计**　[批准稿 9c9cf1e046](../specs/2026-12-28-nsh-liquid-glass-phase-6-design.md)。执行前同时阅读设计与本计划。

## Global Constraints

- 起点 `22bd639e305418894ccc38024e69317509367163`。只在 `.worktrees/nsh-glass-trace` 分支 `feat/nsh-glass-trace`，按路径本地提交，禁用签名，不合并、推送或发布。中文文档、英文注释。
- 从新树执行 `. target/qa/env.sh`，`Q=target/qa`、`E=.superpowers/verification/phase6` 均由该脚本设置绝对路径。虚拟机按 owner 和清单隔离。禁止加载共享 Android 环境或连接共享 ADB。树外仅用获准的 macOS 私有 `0700` 短路径 IPC。
- 图谱、构建、实窗、模拟器串行。先读 `qa/harness/README.md`。macOS 重任务用 `bash target/qa/guard.sh <唯一标签> <命令及参数>`，审查命令、采样、result.json 及退出码，75 查原因。`CARGO_BUILD_JOBS=1`，`nsh test` 一律 `-j 1`。
- NSH、vendor、渲染器、Core、Gateway、包材质与原生实现只读。临时标记仅在隔离副本。保留动画、Vulkan 保护、共享 WGSL、失败回退和权限检查。禁止预热、常驻重绘、全屏 CPU 读回和移动取样。保留设计中全部体验不变量。

## Review Focus

1. 旧请求在重开后完成，日志须保留原操作序号，不能归到新弹窗。
2. 采集期间弹窗移动一像素，拒收位置过期的单击。
3. 首个过阈帧仅有淡影，必须与列表可辨帧分开。
4. Android 同尺寸画面仅一帧镜片漂移，整组拒收。
5. 打开了错误页但服务提供可选项，禁止计入任一分组。

---

### Task 1 首次画面与单击记录

**文件与接口**　新增 `qa/nsh_s3_chat/glass_picker.py`、`qa/nsh_s3_chat/test_glass_picker.py`。复用 `glass_desktop.py` 的 `model_trigger`、`picker_button`、`popup_outcome`、`changed_pixels`。`target/qa/select_once.py` 为既有采集入口，产出 `shot.json` 及截图。

- [ ] 写 `Picker.test_position_drift`、`test_faint_frame`、`test_out_of_order`，正常、缺帧、倒序、重复序号和目标偏移各自断言。帧为同钟源的抓取起止毫秒、变化像素数与可辨布尔值。可辨由首行及关闭区和稳定图对齐后人工复核。

```python
with self.assertRaises(ValueError):
    stable_target([1, 2, 30, 20], [2, 2, 30, 20])
frames = [(0, 4, 0, False), (8, 12, 2, False), (16, 20, 250, False), (24, 28, 500, True)]
self.assertEqual(frame_bounds(frames), {'pixel': [0, 12], 'threshold': [8, 20], 'readable': [16, 28]})
with self.assertRaises(ValueError):
    frame_bounds(frames[::-1])
```

- [ ] 运行 `PYTHONPATH=qa/nsh_s3_chat python3 -B -m unittest test_glass_picker`，确认缺接口失败。
- [ ] 实现 `stable_target(first: list, second: list) -> list` 和 `frame_bounds(frames: list) -> dict`。校验矩形、抓取先后与有限数，首次即见以下界 0 计，未见返回 `None`。下界取上次未见的抓取开始，上界取本次抓取结束，分别报告首变化、≥250 像素与可辨。保留原始序列与采样成本。
- [ ] 在 `target/qa/select_once.py` 延长抓取至可辨稳定态，独立保存选中反馈采样。先检 PID、可执行路径、窗口、焦点、具名控件，再校准两次和复验重开。校验初始静止序列。单击与抓图分轮，热开只允许规定的预备开合。
- [ ] 重跑定向测试及旧样本。通过后 `git add -- qa/nsh_s3_chat/{glass_picker,test_glass_picker}.py && git commit --no-gpg-sign -m 'test: 区分弹窗变化、可辨时间和点选位置' -- qa/nsh_s3_chat/{glass_picker,test_glass_picker}.py`。

### Task 2 Linux 应用阶段与因果对照

**文件与接口**　`target/qa/deb.sh` 调用 Debian 独立目录的 `measure.sh`。新增 `target/qa/trace.py` 操作独立导出的 `interfaces/panel/modules/chat/ModelPicker.tsx`、`interfaces/panel/ui/Layout.tsx`、`interfaces/panel/ui/Surface.tsx` 副本。每行 `P6_PICKER` 后接 JSON，字段 `open`、`request`、`stage`、`ms`，缺单调时钟用 null。输出 `$E/linux/`。

- [ ] 在 `test_glass_picker.py` 写 `test_late_reply`，验证 `validate_trace(events: list, opens: int) -> None` 对序号不匹配、重复打开和跨代提交抛错，对明确丢弃旧回执放行。

```python
seq = [dict(open=o, request=r, stage=s, ms=None) for o,r,s in
       [(1,0,'open'), (1,1,'request'), (1,0,'close'), (2,0,'open'), (1,1,'discard')]]
validate_trace(seq, 2)
with self.assertRaises(ValueError):
    validate_trace(seq[:-1] + [dict(seq[-1], stage='success')], 2)
```

- [ ] 用任务 1 的单测命令确认失败，在 `glass_picker.py` 按打开序号和请求号实现校验，复跑通过。先试一条 `console.log`，核对 NSH `js` 接收和日志顺序。只有缺接收器时才在诊断宿主转发 `js` 至 stderr。无可靠记录时报告不可见阶段。
- [ ] 用 `bash target/qa/deb.sh run 'sha256sum -c logs/frozen.sha256'` 确认起点三项一致。副本每次先 `nsh build interfaces/panel -o interfaces/panel/out-bundle` 后重编宿主，运行 `python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle "$bundle" --shell "$shell"`。采集器关联本轮 PID、窗口、操作次序，记录请求、回执、挂载、布局、动画、点击、关闭与拒收。记录打标前后扰动，不跨钟源相减。
- [ ] 以 `measure.sh`、`series.sh` 分开跑标准、磨砂零块、单块、多块、恢复多块。保存实际生效块数与回退，分别测直开、六滚二十键后首开和热开，25、100、250、450、600 ms 各至少三进程，混合区加点。报告未观测到的设备、管线、GTK、合成、呈现阶段。对重试核验新请求，复跑 `nsh test interfaces/panel -j 1 --filter 'model'` 验证空、加载、旧回执、切换和恢复。
- [ ] 只有单变量重复改善且启动、输入、热开及资源无转移时才在 `interfaces/panel/App.test.tsx` 固化复现并最小修复对应 Panel 源文件。否则保留最小复现、上下界和下一实验。用 `git grep -n P6_PICKER -- interfaces` 和正式 bundle 检查无探针。按任务 1 路径提交时序校验，实证有效的产品修复另按文件提交。

### Task 3 Android 每帧几何与独立包

**文件与接口**　`qa/nsh_s3_chat/glass_platform.py` 复用 `profile_bounds` 和 `compare`，`test_glass_platform.py` 补 `Refraction` 用例。`target/qa/geometry.py` 与 `target/qa/calibrate.py` 负责独立轮廓与离线对照，输出 `$E/geometry.json` 和 `$E/calibration.json`。

- [ ] `test_single_frame_shift` 在 16 对等尺寸合成图中只移动第 15 对一像素。`test_empty_silhouette` 覆盖无边缘。以 `PYTHONPATH=qa/nsh_s3_chat python3 -B -m unittest test_glass_platform.Refraction` 验证失败。

```python
boxes = [(63,462,1017,714)] * 16
boxes[14] = (63,463,1017,715)
with self.assertRaises(ValueError):
    check_silhouettes(boxes, (63,462,1017,714))
```

- [ ] 实现 `check_silhouettes(boxes: list, expected: tuple) -> None`，只用于原场景轮廓采集，拒收缺失、漂移或裁剪。由日志和实际尺寸重算预期框，禁止改动旧 `measure` 的阈值或归档重放行为。复跑单测及 64 对，核对 `+4/0/−4`、裁剪、纹理翻转、模糊和位置单变量。
- [ ] 冻结后 `git archive "$candidate:packages/nsh-liquid-glass" --format=zip -o "$E/nsh-liquid-glass.zip"`，解压独立副本，运行 `nsh check example`、`nsh test example -j 1`、`nsh build example/Mobile.tsx -o mobile`。核验设计中的夹具哈希、源码 `.text` 和签名。按 `target/qa/android-build.sh`、`device-run.sh` 串行采集 `host`、`swiftshader` 各两档，核实驱动不同。核对 41 图、日志、短视频、首击、输入、返回、旋转、恢复、系统栏、1.35 字号、深浅及四视口。其余环境按设计分别报告。
- [ ] 每档执行 `python3 -B qa/nsh_s3_chat/glass_platform.py --platform android --folder "$folder"`。保留退出码、逐项指标与未达标结果。上下缘各 ≥3 点、增益 >0.05、相关 >0.58，中心绝对位移 ≤2 点、相关 >0.65，运动标准差 >2，外部 MAE ≤2，文字对比度 ≥4.5∶1。按路径提交测量检查。若底层未定，交本地复现，不发送上游。

### Task 4 桌面夹具与实窗

**文件与接口**　`qa/nsh_s3_chat/glass_desktop.py`、`desktop_light_windows.py`、`test_glass_platform.py`，复用 `fixture_provider.py` 与 `desktop_light_linux.py`。`windows(..., *, model_fixture=False)` 和 `capture_raw(..., model_fixture=False)` 保持默认行为。`glass_macos.py`、`glass_scenes.py`、`glass_load.py` 沿用现有接口。

- [ ] `DesktopInput.test_catalog_mismatch` 先以缺失函数失败，再把 Linux 现有检查提为共享 `verify_catalog(state: str, observed: str, fixture: bool) -> None`。Windows 的 `capture_raw` 在 `established_peer` 生命周期内执行验证，使用 `exercise` 写出的 `response.json`，不在计时之前请求目录。用任务 3 命令改跑 `test_glass_platform.DesktopInput`。

```python
verify_catalog('error', 'error', False)
for args in [('choices','error',True), ('error','error',True), ('error','choices',False)]:
    with self.assertRaises(ValueError):
        verify_catalog(*args)
```

- [ ] Windows 先查 `quser.exe`。使用同一回环夹具，验证 Win32 参数传递、服务目录与观测一致后才接受 `--model-fixture`。无交互桌面仍测参数及数据，缺焦点、注入或截图时不收实窗样本。复跑定向测试，按上述三个路径提交。
- [ ] 用户桌面可用时优先核对输入、开合、移动、缩放、嵌入通知、焦点。Windows 与 Linux 只在 `interfaces/panel/modules/chat/TranscriptList.tsx` 副本切换 mask。固定文本和编辑器坐标，逐行差分，`assert np.all(delta == 0)` 验同图，错开一像素必须拒收。分列标准与磨砂上下端。
- [ ] macOS 七场景按设计逐项实测，模式和日历各开合三次，保存首画面与稳定态。核对磨砂聊天 10→11→10、设置 0→1→0，通透 11→12→11、1→2→1，标准 0，系统侧栏独计。复发保留时间线。复核 `Chat.tsx`、`Recovery.tsx`、`AgentSettings.tsx`、`App.test.tsx` 的恢复、改派、禁用和回执，逐项核对设计中外观及交互清单。

### Task 5 冻结、回归与配对

**输入与输出**　记录 `candidate=$(git rev-parse HEAD)`、产物 SHA-256 与 `$E/logs/` 的命令和退出码。构建脚本与 CI 以当前树为准。

- [ ] `git diff --check`，冻结不含临时探针的应用和 QA。串行运行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass*.py'`、`python3 -B -m unittest scripts.tests.test_check_nsh_selectors`、`python3 -B scripts/check_nsh_selectors.py --json`、`python3 -B scripts/check_nsh_glass.py`、`node tools/i18n/generate.mjs --check`，要求全部退出 0。
- [ ] 依次运行 `just panel-tsx-bundle`、`nsh test interfaces/panel -j 1`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs`、`just panel-tsx-web`。按[第五轮计划任务 4](2026-12-27-nsh-liquid-glass-phase-5.md#task-4-回归与候选冻结)跑 nonce、样式、动效、聊天、宿主和匹配服务，补当前 `.github/workflows/aleph-core-ci.yml` 的桌面宿主和 packaged-tsx-panel 检查。逐项核验退出码，保留跳过原因，真实服务补测去重。执行任务 3 的冻结导出及任务 4 的实窗验收。
- [ ] 按 `qa/harness/README.md` 在同一匹配构建上分别实测 Desktop IPC 和 Gateway。分别按同一工具链打包构建起点与候选，即使产品相同仍做三对。每轮先查嵌包，缺样重做整对。每个可用桌面按设计分组，Linux/Windows 错误页和可选页各三对，直开另测。`python3 -B qa/nsh_s3_chat/glass_desktop.py --summary "$run/response.json"` 通过且键、滚动、开合分别 20、6、3。录像另轮。报告每对差值、首键、前两键、首开、热开、NumPy 线性 P50/P95、帧间隔与资源，缺时间戳留未知。
- [ ] 独立审查起点到冻结版完整变更。修正发现并按路径提交，若影响实测则重新冻结、复测。

### Task 6 资料、复算和回收

**文件**　`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md`、`docs/reference/DEVELOPMENT.md`、`qa/nsh_s3_chat/README.md`、`packages/nsh-liquid-glass/README.md`（含 `example/MobileCapture.fixture.tsx` 使用说明）、`docs/superpowers/runs/2026-12-28-nsh-liquid-glass-phase-6.md` 与 `$E/README.md`。

- [ ] 对照可执行入口逐项校对文档和示例。用 `git diff --numstat 22bd639e305418894ccc38024e69317509367163` 分列产品、QA、文档，写清范围、性能、成本、通过数、未达标和阻塞。按路径提交。
- [ ] 用 `graphify update . --no-cluster` 或已逐字段验证的同版索引入口刷新，核对调用者、测试和未解析项。复核报告链接与 `$E/replay.py` 离线统计。回传脱敏资料并在证据目录执行 `shasum -a 256 -c SHA256SUMS`，要求全部匹配。
- [ ] 核对 owner、清单、PID 与路径后，仅回收本轮远端和本地临时资源，逐项复查任务、应用、模拟器、签名、缓存、端口、目录与套接字。记录未回收项，更新哈希并再次复核。最终 `git diff --check`、`git status -sb`，保留工作树、分支和证据。
