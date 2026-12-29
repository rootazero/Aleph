# 第七轮 Linux 模型选择器联合诊断 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 解释 Linux 模型选择器首次打开时何时能看清、为何有些早点击关窗却没选中，并提供能脱离虚拟机复算的证据。

**Architecture:** 独立进程从外部确认结果，隔离副本联合记录 Panel 和 GTK 的输入与绘制，再按动作身份重放。基准和诊断分别采样。只提交可复用的 QA 检查和文档，应用、宿主及 vendor 的观测代码仅存在于临时副本。

**Tech Stack:** Rust 1.101.0、NSH 0.11.0、TypeScript、GTK 4、Debian-test x86_64、Xvfb、Python 3.13、Pillow 13.0.0、NumPy 2.5.5、psutil 7.2.2。

**Spec:** [已确认的 Linux 联合诊断设计](../specs/2026-12-28-nsh-liquid-glass-phase-7-linux-picker-design.md)，提交 `ba25de513d`。

## Global Constraints

- 只用现有 `.worktrees/nsh-glass-phase7` 和 Debian-test 已登记的 0700 根。主目录只读。令 `E=$PWD/.superpowers/verification/phase7`，`C=$E/commands`。先读取 `$C/debenv.sh`，每次连接必须验证主机、owner、实际路径和 UID。远端用未占用的 `picker7/`，先登记再创建，重名时整组换名。
- 复核 `09b4523f99` 和 `ba25de513d` 的 Panel、宿主、Linux vendor 与 Cargo.lock 差异。主矩阵两版固定 `d1bd55ae…` 服务，无标记对照使用 `28650a16…` 宿主和 `def1525c…` 嵌入包。联合版单独冻结宿主与包。用已校验的冻结副本和完整 SHA-256，禁止依赖可变的 Cargo 默认产物。拟保留的结论另以 `d956516b…` 服务作单变量复核。
- 私有 Xvfb 1440×960×24、D-Bus、Openbox、真实 Desktop IPC、合成西湖会话，逐进程隔离 HOME、临时区、缓存和业务数据。常规窗口 1200×815，窄窗 880×620，记录实值。禁止预热目录、删除动画、改变权限、全局切换后端、常驻重绘或整屏 CPU 传输优化。
- `CARGO_BUILD_JOBS=1`、`PYTHONDONTWRITEBYTECODE=1`，所有 `nsh test` 加 `-j 1`。构建、图谱、实窗、模拟器串行。仅用已有离线依赖，不新增运行时、签名或系统配置。保留 Vulkan 保护。禁止调整产品或扩展到渲染器内部探针。
- 证据只留合成内容、局部标识、矩形、时间、计数、构建身份和脱敏日志。每次尝试单独保留参数、退出码、失败和晚发。脚本重跑不得覆盖已有采集。持久文件按任务精确路径在当前分支本地提交，`GRAPHIFY_SKIP_HOOK=1 git commit --no-gpg-sign … -- <本任务路径>`，最终交付前单独刷新图谱。禁止合并、推送、发布。

## Review Focus

1. 注入时仍加载、GTK 收件时目标已出现，须区分排队后选中与可见时点。若旧按下被新行接收，要识别改派。
2. 加载、失败、重试、切会话后迟到的回执不得替换当前目录，即使模型同名也要验证提供方和代次。
3. 位移 1 像素、节点替换、裁剪、缺按下或仅有收尾关闭记录时不得证明目标稳定。
4. 晚发、重复进程、错误构建、时钟倒序或丢样不得补足有效组数，缺少呈现时刻不能推算丢帧。
5. 保留同图零差、低对比首帧、不同材质回退与仅提前出现像素的反例，避免把它们误报为交互改善。

---

### Task 1: 分开验证选择结果、命中与事件代次

**Files:** 复用 `qa/nsh_s3_chat/glass_picker.py`、`qa/nsh_s3_chat/glass_desktop.py`。新增 `qa/nsh_s3_chat/glass_picker_trace.py` 和 `qa/nsh_s3_chat/test_glass_picker_trace.py`。

**Interfaces:** 输入为单进程记录 `dict`，包含 `run, pid, build, hashes, scene, trial, delay_ms, start_ns, inject_ns, end_ns, expected, observed, reopened, still_open, catalog, events, dropped`。`run` 唯一标识一次进程启动，PID 可复用。`start_ns` 是打开操作开始，`inject_ns/end_ns` 是目标点击注入起止，另存移动、按钮按下与释放边界。`build` 取 `baseline` 或 `joint`，`hashes` 与冻结清单比对。模型标识为局部的 `[provider, model]`，空值与默认动作分开。输出 `assess_click(sample: dict) -> dict`，字段为 `on_time, outcome, attribution, reasons`。结果区分选中、仍开、关窗未选中、错模型。归因区分一致、排队后选中、改派、未知。无内部记录时仅允许外部结果。

- [ ] 在测试文件写 `test_click_result_and_attribution` 确定性样本及下列断言。使用 `unittest`，每个派生样本仅改变一个条件。

```python
self.assertEqual(assess_click(queued)["attribution"], "queued")
self.assertEqual(assess_click(retargeted)["attribution"], "retargeted")
self.assertEqual(assess_click(closed_default)["outcome"], "closed_without_target")
self.assertEqual(assess_click(wrong_provider)["outcome"], "wrong_model")
self.assertEqual(assess_click(cleanup_only)["attribution"], "unknown")
self.assertFalse(assess_click(at_26_for_25)["on_time"])
self.assertTrue(assess_click(at_25_999999_for_25)["on_time"])
```

- [ ] 增加 `test_geometry_and_generation`。触发器、同次首项和关闭按钮各偏移 1 像素，或节点代次、前台窗口、裁剪不符时断言 `attribution == "unknown"` 并检查具体原因。错误回执被应用、目录不符、时钟倒序应 `assertRaises(ValueError)`。缺主机阶段或缓冲溢出保留外部结果，归因未知。
- [ ] 运行 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p test_glass_picker_trace.py -v`，先见缺模块或断言失败。
- [ ] 实现上述函数。按 `run/open/request/action/node` 关联，输入跨度为 `inject_ns - start_ns`，用整数纳秒判断半开区间。复用 `stable_target`、`validate_trace` 和 `verify_catalog` 检查适用的记录。保留现有 `validate_selection` 对已确认路径的约束，关窗未选中单列。缺证据和已证实错误分别输出，不能按最近时间猜测。
- [ ] 复跑定向检查和 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass*.py'`，要求新旧断言全部通过。只提交本任务两个新文件。

### Task 2: 在隔离副本取得可关联的输入和绘制记录

**Files:** 本地证据新建 `$C/picker7-build.sh`、`$C/picker7-instrument.py`、`$C/picker7-run.py`。只在导出副本标记 `interfaces/panel/modules/chat/{ModelPicker,ComposerPopover}.tsx`、`interfaces/panel/ui/{Layout,Surface}.tsx`、`desktop/nsh-shell/src/main.rs` 和 `vendor/nsh-platform-linux/src/{input,surface,view}.rs`，确需根绘制关联时限定到同目录 `window.rs` 的 `root_drawing`。

**Interfaces:** `bash "$C/picker7-build.sh"` 在已核验的 Debian 根生成隔离构建和清单。`python3 -B "$C/picker7-run.py" --stage smoke` 串行启动两套构建，回传至 `$E/linux/picker7/smoke/`。每次独立目录含 `sample.json`、`events.jsonl`、构建哈希、场景、截图及退出码，交任务 1 的 `assess_click`。

- [ ] 用已归档的 `p7-direct-25-1` 做缺证据反例，验证 `outcome == "closed_without_target"`、`attribution == "unknown"`。对标记版要求完整事件，先证明原版没有足以定位按下的记录。
- [ ] 核对 owner 和创建清单。将干净快照导出至临时子目录，保存补丁前后哈希。复用 `$C/single7.py` 的场景和 `$C/glass7.sh` 的单进程隔离，改为创建时登记进程、端口和套接字，计时窗不轮询进程树。
- [ ] 标记应用请求、具名行、布局、动画、选择、关闭原因和焦点。记录局部开窗、请求和动作序号。用 `input.rs` 的 `popup_event/down/find_press/press_event` 捕获收件、命中、按下和释放，包括拦截与提前返回。按下时同步记录已有变换与裁剪后的页面坐标及节点归属。标记 `surface.rs` 批次接收、应用、失效和帧时钟，以及 `view.rs` 根与弹窗快照。
- [ ] 每条事件存 `run, open, request, action, stage, node, clock, time, seq` 和必要的几何或状态。明确不存在的字段用 null。原生侧和注入器核实 `CLOCK_MONOTONIC`，JS 只做同域差值，跨域仅以已核实的发送、接收和目标关联。用有界缓冲，操作后写出，保存丢失数。没有真实呈现时间就留空。
- [ ] 在副本根依次跑 `just panel-tsx-bundle`、`cargo build --offline --locked -j 1 -p aleph-nsh-shell --no-default-features --features tsx-panel`。冻结宿主、嵌入包、服务和诊断补丁。每轮用 `python3 -B qa/nsh_s3_chat/glass_desktop.py --verify-bundle "$bundle" --shell "$shell"` 核实匹配，故意错配应非零退出。
- [ ] 每版先跑直开 25、100、600 ms 各一次，验证区分触发、选择、关闭和重开的按下序号。抽掉选择按下或置 `dropped=1` 应无法归因。记录失败、查询耗时和缺口。不能关联时先排除记录错误，无法补足时单列未知。只归档脚本、清单和证据，检查 `git status --short` 确认临时探针未入库。

### Task 3: 配对采集并拒绝不合格的组别

**Files:** 扩展 `qa/nsh_s3_chat/{glass_picker_trace,test_glass_picker_trace}.py` 与 `$C/picker7-run.py`，新增本地 `$C/picker7-replay.py`。沿用 `qa/nsh_s3_chat/desktop_light_linux.py` 的 `native_session` 和 `fixture_provider.py` 的回环夹具。

**Interfaces:** `summarize_matrix(samples: list[dict]) -> dict` 消费任务 1 和任务 2 的记录，输出 `groups, pairs, rejected, complete`。分组键为构建、情境和目标延迟，配对键用情境、延迟和试次。汇总同时保留外部结果和可归因数。复算命令为 `python3 -B "$C/picker7-replay.py" "$E/linux/picker7"`，标准输出为确定顺序的 JSON。

- [ ] 在 `test_matrix_completeness` 构造两版 × 三情境 × 六延迟 × 三试次的 108 条记录。用同一进程、错哈希、晚发、单侧缺样和重复试次替换其中一条，逐个验证拒收，不能跨组或跨构建补足。

```python
self.assertTrue(summarize_matrix(full)["complete"])
self.assertEqual(len(summarize_matrix(full)["pairs"]), 54)
for rows in (same_process, wrong_hash, late, one_side_missing, duplicate):
    self.assertFalse(summarize_matrix(rows)["complete"])
self.assertEqual(assess_click(missing_down)["attribution"], "unknown")
```

- [ ] 运行任务 1 定向命令，要求缺 `summarize_matrix` 或上述反例失败。实现分组、拒收原因、成对差值及原始样本线性 P50/P95，复跑要求全部通过。错模型和可证实的未命中计为失败，保留在组内，防止只取成功样本。补测时保留整对先前结果，按预定次序取前三对有效记录，额外样本另列。
- [ ] 运行 `python3 -B "$C/picker7-run.py" --stage matrix`。直开、输入滚动后首开、同进程热开分别测 25、50、100、250、450、600 ms。逐对交换基准与标记版的先后顺序，每条单击独立启动，热开只做规定的预先开合。每组各版至少 3 条落在 `[d,d+1)`，不计入预试。核对按下、释放、正确回调、关窗、标签、重开保持与采样后 `chat.models.list`。零丢样和内部归因覆盖数单列。
- [ ] 运行 `python3 -B "$C/picker7-run.py" --stage states`。真实服务覆盖可选、错误和重试。独立可控夹具覆盖加载、空、切会话、晚发和旧代次。分别在收到请求和确认处理按下后放行目录，核对排队后选中与误改派。检查键盘、外点关闭、焦点、辅助功能和窄窗。回执验证要拒绝同名错误提供方及旧目录，拒绝路径保留数据。
- [ ] 对两种构建先校验实际目录与记录来源，再运行复算命令，要求 `complete == true`、无跨进程拼接、组外与未知项有独立计数。只提交两个 QA 文件，含新增反例和矩阵验收。

### Task 4: 区分像素、可辨和可操作，整理交付

**Files:** 修改 `qa/nsh_s3_chat/test_glass_picker.py`，复用 `glass_picker.py`、`glass_desktop.py`。扩展 `$C/picker7-run.py`、`$C/picker7-replay.py`，新增 `$C/picker7-cleanup.sh`。更新 `qa/nsh_s3_chat/README.md`、`docs/reference/FEATURE_LOCATOR.md`，核对 `docs/reference/DESKTOP_SHELL.md` 和 `vendor/nsh-platform-linux/ALEPH.md`。报告写入 `docs/superpowers/runs/2026-12-29-nsh-liquid-glass-phase-7-linux-picker.md`。

**Interfaces:** 用 `frame_bounds(frames, changes=...)` 恢复区间，逐个记录原生帧号、抓屏区间、阈值、首次可辨、回调和最终状态。复算 JSON 另含 `frames, materials, backends, service_control`。归档在 `$E/linux/picker7/`。

- [ ] 在 `test_threshold_before_readability` 加入同图零差、249/250 像素与可辨分离的断言。用独立复算反例检查阈值相同但目标不同、距稳定态恰好 4 时不可辨。先跑 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p test_glass_picker.py -v`，已有行为通过时保留测试，新增复算检查先用错误结论验证能拒绝。

```python
frames = [[0, 1, 0, False], [2, 3, 249, False], [4, 5, 250, False], [6, 7, 300, True]]
self.assertEqual(frame_bounds(frames), {"pixel": [0, 3], "threshold": [2, 5], "readable": [4, 7]})
self.assertIsNone(frame_bounds(frames[:1])["pixel"])
```

- [ ] 运行 `python3 -B "$C/picker7-run.py" --stage frames`。录像、抓图、计时分轮。保持旧版静止校准和区域，首项与关闭按钮相对稳定态各通道平均绝对差最大值小于 4 才计可辨。核实采集开始与结束、原始像素变化、250 像素阈值、显示时间戳和辅助查询成本。缺呈现时间时不算丢帧。
- [ ] 运行 `python3 -B "$C/picker7-run.py" --stage controls`。在同一布局串行核对标准、磨砂零块、单块、11 块与恢复 11 块。另在诊断进程交替比较默认 GTK 和 Cairo，均显式设置 `GDK_DISABLE=vulkan`，核验实际后端、材质回执、块数与回退。再只切换冻结服务复跑。观察设备创建、编译缓存、读回、重挂载、合成和分派，缺直接证据则列未知。每项拟比较的干预至少三对，记录开销、失败、逐对差值和功能等价性。仅提前像素的干预不得建议保留。
- [ ] 复跑 `python3 -B -m unittest discover -s qa/nsh_s3_chat -p 'test_glass*.py'`、`python3 -B scripts/check_nsh_selectors.py --json` 和任务 3 复算命令。保留非零退出与异常，验证截图、录像逐帧解码、链接、脱敏和 SHA-256 清单。报告按构建区分有效、失败、拒收、未知及未测项，记录同范围代码量和维护代价。
- [ ] 只提交测试与实际校对有变化的文档。对本计划完整差异和实测资料独立终审，修正后重测受影响样本。需要产品改动时另交方案，停止在诊断边界。
- [ ] 核验回传和离线复算后，执行 `bash "$C/picker7-cleanup.sh"`。只回收本计划 owner 与清单吻合的资源，保留后续平台还需的冻结服务及基础环境。重连验证无本任务残留进程、套接字、监听和临时目录，归属不明逐项列明。再次离线复算要求结果与清理前一致，保留工作树、分支和本地证据。
