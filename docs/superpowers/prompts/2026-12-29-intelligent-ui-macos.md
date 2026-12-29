# 下一轮实施提示词 · macOS 上的 Aleph 智能界面

在已同步的 Aleph 仓库根目录启动新会话，直接把以下内容作为任务。所有仓库路径均相对仓库根目录。外部资料由路线图提供固定版本链接，不需要上一台机器的目录、缓存、截图或聊天记录。

## 目标

请在 macOS 上实际推进 [Aleph 智能对话与动态工作空间路线图](../plans/2026-12-29-intelligent-ui-roadmap.md)，从 M0 开始实施、验证、独立审查并逐项交付。先把已有统一宿主验证完整，再把一条回答做成可局部交互的界面，让它能带着用户的选择接续到真实成果，最后补齐跨模式专业组合、评审和隔离应用。持续执行有依赖依据的下一步，不要停在方案介绍。

用户在对话中理解、试算、选择，在工作空间中持续编辑、评审、执行和验证。Chat、Work、Code、Design、Research、Trade 及 Auto 都要自然衔接。普通问题直接回答，专业对象随任务出现，控件和视图随证据与能力变化。不要为每种模式固定一张页面。切换模式不重置输入、选择、工作成果和返回位置，不要求重新粘贴上下文。

## 先读并核对实际检出

1. `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`、`docs/reference/FEATURE_LOCATOR.md`。按路由补读 `docs/reference/DESKTOP_SHELL.md`、`docs/reference/CAPABILITY_SETTINGS.md`、`docs/reference/MODE_SYSTEM.md`、`docs/reference/CANVAS.md`、`docs/reference/DESIGN_WORKFLOW.md`。
2. `docs/superpowers/plans/2026-12-29-intelligent-ui-roadmap.md` 全文。第 7 节提供 OpenAI 智能界面原文、OpenUI 语言与样例、open-intelligent-ui 和 html-canvas 的固定版本。抽取适合 Aleph 的方法，先复用既有实现。第三方框架、运行时或语言的引入须以对照实验和兼容性评审为依据。
3. `docs/superpowers/specs/2026-12-26-adaptive-workspace-design.md`，特别是第 3–7 节。按顺序核对 `docs/superpowers/plans/2026-12-26-adaptive-workspace-01-host.md`、`docs/superpowers/plans/2026-12-26-adaptive-workspace-02-composition.md`、`docs/superpowers/plans/2026-12-26-adaptive-workspace-03-apps.md`。沿用已批准设计与前置条件，旧计划的机器路径、旧分支名和勾选状态不能替代当前源码、历史和复验结果。

## 开始工作

- 先运行 `git status --short --branch`、`git rev-parse --show-toplevel`、`git rev-parse main`、`git worktree list`，确认起点和已有工作。保留他人修改。从同步后的本地 `main` 创建新隔离分支，例如 `git worktree add -b feat/intelligent-ui-macos .worktrees/intelligent-ui-macos main`，再进入 `.worktrees/intelligent-ui-macos/`。若重名则核实归属、选用未占用的路径。后续开发、安装、测试、提交均在该工作树。未经本轮明确授权，不改 main、不合并推送、不清理其他工作树。
- 核对仓库固定的工具链、NSH、Node、Rust、Python、Pillow、Playwright 和系统辅助功能。先用非 AI 方式对本仓与可取得的参考源码刷新相关 Graphify 图谱，在对应根目录运行 `graphify update . --no-cluster`，图谱只放 `graphify-out/`。结合 `git grep`、类型检查、编译和实测验证调用关系。记录版本、实际覆盖和遗漏，避免把局部分析当成全仓覆盖。
- 使用 Superpowers 的任务执行流程。按依赖拆小任务，每项使用新实施者，安排独立审查，主控亲自检查差异、红绿测试和实操结果。有可用子代理时使用 `gpt-6.3-astra`、中等推理强度。先复现缺陷并增加能失败的检查，再做最小修复，按原路径复验。重复步骤沉淀为可跟踪的脚本。只暂存该项文件，执行 `git diff --cached --check` 后逐项提交。

## 当前进度和第一项可执行工作

旧版为 `ad00fcba942f4d159c7a2316086412bfcedd5696`，合并前产品候选为 `23a1f0b4189a09f9d62f202820ceef24b36bb402`，后续测量和文档修订至 `cdeed0f1bf008430e2fd57963e96842d6ecd8307`。用 `git cat-file -e` 核实，另记本轮 `main` 的实际提交。浅克隆缺历史时先补齐所需历史。旧版对照和这次生产改动前的基线都要保留。

第一阶段已做按需工作空间、读取合并、Rust 状态裁决、成果引用和选区反馈，勿重复开发。产品候选曾通过 1,818 项 Panel 测试及部分 Windows 本机与 Web 实操。

Windows 的验证分为三次，保留每组结果对应的提交。

- `e162244665f24f1497d84058a517595c05af3a11` 合入工作空间分支，通过 1,848 项 Panel 测试、63 项 Web 宿主测试和 27 项 Rust 工作区与桥接测试。
- `73d998b133a3e45961e8d6779a194795b2e9a5b8` 通过 1,882 项 Panel 测试、64 项 Web 宿主测试和 65 项相关 Rust 测试。
- `db940fd34a9a0c7d2648dd813c627fc034b55b7e` 又合入了聊天滚动和测试隔离修订。复测通过 95 项工作区、28 项滚动跟随、1 项输入框贴底、64 项 Web 宿主及 111 项 Python 工作区测试。Chrome 使用该提交构建的 Web 前端和 `23a1f0b418` 候选服务端，实测宽窄屏文件入口、中文组合输入、草稿保留及上下文用量，未发送聊天消息。下轮要用同一提交构建两端。
- 先在同步后的起点复核 `just i18n-check`。合并版与当时远端 `a7975b76b3c3037580e378f56b08035cae5ff2f1` 的翻译审计均未通过，逐条比对是相同的 119 处界面文案和 4 个无引用键。翻译生成检查及 33 项测试通过。保存起点输出，逐条比较并单列新增问题。若涉及 MCP Provider，按 `qa/mcp_provider/README.md` 在 Linux 复测。合并版与同期远端在 Windows 都只通过 88/94 项，6 项失败相同。

M0 有一项可独立复现的界面缺陷。在英文 Web 对话中分别设置 390 × 844 和 1320 × 844 视口，在输入框用中文输入法输入 `nihao`，选字前点击工作空间入口。候选版和最新合并版均出现提示遮住窄屏模型按钮、宽屏提示与输入框重叠且难以辨认的问题。先复现并补回归，再修复。用中英文、宽窄屏和 macOS 原生输入法复核提示可读、与控件和草稿互不遮挡、组合和焦点不丢失。确认“你好”或取消组合后提示应消失，文件入口恢复，返回时保留相应草稿，整个过程不发消息。

第一阶段尚未取得性能合格交接。旧 Windows 虚拟机为软件渲染，多轮试验被其他编译干扰。上轮已选择换用真实硬件加速环境复测，保留产品、画质和阈值。macOS 首先完成本机和 Web 实测，Windows 硬件复测仍须单独完成。不得从两台机器取样计算一个前后倍率。

1. 检查 `qa/workbench/adaptive.py` 的 `capture`、`validated`、`compare` 与测试。它虽接受 `macos`，现阶段实际采集只接通 Windows 上的本机与 Web。先验证当前拒绝路径，补能证明新适配器缺失的回归测试。复用 `qa/workbench/macos.swift`、`qa/workbench/metrics.py`、`qa/workbench/production_clients.py`、`qa/workbench/host_scope.json` 和现有宿主驱动。真实产品测量不可使用注入测试入口的构建。新增驱动与验证放入可同步的 `qa/`，避免依赖以前的 `target/qa/`。
2. 先验证硬件加速、系统授权、独立测试配置、进程身份、前台窗口及实际画面。只操作自己的测试窗口，失焦即停，不接触个人数据、真实订单、生产凭据和其他任务。缺授权或硬件时保留阻塞证据，继续独立测试与适配。不要改变系统安全设置、渲染主题或关闭其他进程来换取结果。
3. 让 macOS Desktop IPC 和 Gateway Web 各自通过采集与独立复核。按当前 CLI 运行 `python3 qa/workbench/adaptive.py capture --revision ad00fcba942f4d159c7a2316086412bfcedd5696 --host macos --stage 1 --out target/qa/before/macos`。对起点和候选使用不同提交及空输出目录。用 `python3 qa/workbench/adaptive.py compare --before target/qa/before/macos --after target/qa/after/macos --out target/qa/delta/macos` 比较。Web 同步替换宿主名与目录。适配未完成时，命令拒绝是预期现象。复核完整记录、哈希和截图，不拼接失败批次。
4. 核对原阶段一任务 6 的所有 14 项入口、授权、断线、迟到响应、草稿、输入法、焦点、历史回看、窄屏返回、隐藏与回收。并测合并后新增的对话提及、模型路由显示和上下文加载。逐一记录客户端是否确实收到通知。入口路径不同、驱动单边可见或历史基准未达标时保留排除和失败原因，分别展示候选绝对指标与历史对比，不能重写判定来交接。
5. 按实测拆解延迟，验证最小可逆优化，再以原负载测量。先清理相同职责重复逻辑，保留编辑、保存、授权、恢复、兼容与无障碍。完成 M0 并记录合格提交后按路线图 M1–M5 顺序推进。若受制于必测硬件，明确报告未通过的项目与仍能独立完成的工作，不伪造阶段通过。

## 每一项实现都要守住的边界

- Rust Core 唯一负责业务状态、授权、来源、持久化和回执。外部可发现、可替换、可管理的能力走 Capability 契约。复用共享 Panel 与 Rust 状态机。本机桌面走 Desktop IPC，Gateway 负责 Web 和远程，两条路径保持可用且并行验证。
- 模型提供受限的组件与布局建议。增量显示保留稳定身份、局部编辑和焦点。普通文字不可执行，旧消息可读，未知版本有安全降级。完整前不启动声明式动作。复用现有业务确认、审批、`workbench.review`、只读与模拟约束。隔离应用按原阶段三做可信边框、资源限制、撤销和终止，必须在 macOS 与 Windows 本机真实运行。
- 保持单一可写主对象。用户接管、固定、阅读、手动关闭和未保存内容优先。关联视图只读，明确操作才写入或发送。历史证据和最新资源分开。撤权、实例变化、旧轮结果与断线重连都要验证。用路线图第 3 节的跨模式流程测试，含 Auto、一个模式多个任务和同一对象换模式。
- 代码注释英文，文档与回复简体中文，界面中英文同源。每阶段清理替代实现和死代码，更新功能定位与相关参考文档。对重大架构改变和不可逆操作先确认。

## 验收与报告

从工作树根目录运行下列入口，按改动补充协议、Core、适配器和实机测试。逐项核实依赖、执行结果和跳过数。

```bash
python3 -m unittest discover -s qa -p 'test_workbench*.py'
python3 -m unittest discover -s qa/workbench -p 'test_*.py' -v
cargo test --locked -p shared-ui-logic --lib --no-default-features --features panel panel::workbench
nsh test interfaces/panel/App.test.tsx --filter workspace
just panel-tsx-test
just i18n-check
git diff --check
```

- 每个可运行组合实测至少 10 次冷启动、100 次暖展开、100 次连续更新、100 次拖拽。报告 p50/p95、首个正确画面、错帧与丢帧、读取次数、修订、传输、内存、句柄和隐藏开销。正确拖拽上屏 p95 小于 100 ms，不能以布局回调代替像素。运行时序列化计时，记录干扰，保留失败样本。
- 逐项报告 100 倍感知延迟改善与相同职责代码减半的挑战目标。先前的同帧 100 次读取合为 1 次只说明请求量。旧范围 1,451 行，产品候选约 2,829 行。按相同口径重算所有新增和迁移职责，单列新功能、测试和总变化，切勿通过删功能、压行或缩小样本达标。
- 临时结果放 `target/qa/`，保留证据放 `.superpowers/verification/`。在可同步的项目文档写清关键结果、复现命令、合格提交、未验证平台、剩余风险和下一步。交付时区分已实现、自动化已过、实机已验、未通过及受阻事项。
