# 下一轮任务提示词 · Aleph 真实增量编译基准与拆分决策

请从当前检出的 `main` 开始，作为 Rust 编译性能工程师，先实现可重复运行的真实源码编辑基准，实测并提交工具、报告和证据摘要。用数据回答两个问题。改 Prompt、工具调度或 Gateway 时，开发者主要在等哪个构建目标？上轮 RPC 抽取对真实开发循环有没有净收益？最后只推荐一个最值得试拆的边界，说明何时应维持现状。完成基准和建议后等我确认，再改产品架构或回退 RPC。

## 起点与已知限制

先读仓库 `AGENTS.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`、`docs/reference/DEVELOPMENT.md`、`docs/reference/SERVER_DEVELOPMENT.md`。再读 `report.md`，第 1 至 5 节是历史审计，第 6 至 8 节是三步实测。核对 `git status`、`git worktree list`、`git log`、`cargo metadata --locked --no-deps --format-version 1`，记录实际基线 SHA、工作区和工具链。上轮产品终点 `09ad673019`，不要假设它仍是 HEAD。

- `07ea7f04a1`、`fa6d17ab64` 增加 `just nsh-dev-fast`。调用 `nsh run` 前的准备中位数 69.232215 → 0.070955 秒。完整 `just nsh-dev` 包含资源暂存、服务和 Provider 构建。壳可复用兼容服务或找同目录服务。仅设置 PATH 不能保证发现服务。原样 NSH 有 vendor 路径补丁兼容问题，macOS 探测曾用临时副本和回环夹具，仅验到宿主准入。不要将前置准备时间当作 Core 编译或应用启动耗时。
- `59b61ff558` 抽出 `aleph-framing`，保留 `aleph_protocol::framing`。三包实验中协议失效重编 4 → 3 库，3.197306 → 3.289896 秒，未证实提速。保持 Sandbox IPC 无 `aleph-protocol` 普通依赖。
- `09ad673019` 在 `shared/client/src/connection.rs` 添加 `request_value`。CLI、TUI、NSH 相关 LLVM 中间表示（IR）73,329 → 27,910 行，实例与重编范围不变，dev Future 返回槽增加 112 字节。交替六组中位数增加 0.518% 至 4.532%，NSH 反序差异缩小。此前主要回拨 Cargo 指纹，不能回答真实编辑的成本。暂缓推广泛型模式、拆语音、裁剪 PDF、改默认特性和大规模拆 Core。

## 实施与实验

1. 从当前 `main` 新建本任务独立分支和 Git worktree。仅操作本轮创建的路径、缓存与分支，避免在用户主目录新建文件。不要动其他任务、已运行服务、全局 Cargo 配置、仓库原 target 和用户改动。记录子模块、Panel 资源、磁盘余量。工作树和 target 必须隔离，避免把不同 checkout 的路径变化计入耗时。若发现未提交改动或既有依赖问题，保留现场，在隔离副本中处理可逆的测量前置条件并注明差异。
2. 用仓库惯用脚本实现可重跑的基准和结果汇总，先为编辑、恢复、样本校验及统计写最小测试。每个场景校验唯一锚点和原始哈希，在临时工作树内交替应用 A/B 两种真实私有函数体变化。优先选择仅影响文本或诊断的等规模改动，保持签名、授权、协议和业务分支不变。不得用注释、空白、touch 或回拨指纹代替语义变化。每轮验证预期源码哈希、Cargo 非 fresh 目标和退出码。支持中断恢复与断点续跑，遇到第三方修改立即保留现场。测量副本只编译，不运行变体。实验结束核对源码恢复，提交前逐文件审查，禁止提交实验性产品改动。
3. 先测热缓存无改动，再分别测 `src/harness/agent/prompt.rs`、`src/tools/scoped/dispatch.rs`、`src/gateway/execution_engine/shell_authority.rs`。逐一确认具体函数在当前目标启用。若授权文件缺少不改变安全行为的编辑点，改用同模块安全的展示或诊断函数并给出理由。核心命令用 `cargo build --locked -p alephcore --bin aleph-server`，另以 `cargo build --locked -p alephcore --lib` 分离库开销。两组使用各自热缓存，结合 Cargo timings 判断关键路径，不用两组总时长相减推算链接耗时。增加纯壳 `desktop/nsh-shell/src/shell_operator.rs` 对照，确认是否波及 Core，明确是否启用 `tsx-panel`。核对最近 200 次相关非合并提交的变更频率，防止只按源码规模排序。
4. RPC 采用只差 RPC 实现的配对对照。先审阅 `git diff 59b61ff558 09ad673019 -- shared/client/src/connection.rs`。若当前文件仍等于上轮终点，可在隔离基线副本仅还原该文件，对照当前实现。若已演进，只在独立副本逆向应用可确认的生产代码差异，保留后续修复。不能干净隔离时改用历史相邻提交并明确外推限制。对两版分别测客户端共同逻辑和 CLI、TUI、NSH 调用端真实编辑，选用同一组实际目标与特性，统一 Panel 资源。保持握手、并发、超时、取消、错误映射和断线不重发。不要仅凭 IR 减少判定提速。
5. 固定并记录 OS、架构、rustc、Cargo、链接器、jobs、profile、incremental、wrapper、特性、缓存与依赖版本。先预构建各组。用 hyperfine 自动预热至少 1 次，每组至少 7 个成功正式样本，交替基线与候选并逆序复核，保存 JSON。将改源码和恢复放到计时外，计时中保留同口径 Cargo JSON，按 `compiler-artifact`、`fresh=false` 分包、target、kind 去重。另跑 `cargo build --timings`，用 `cargo tree -e normal` 和 `cargo tree -i` 查传播路径。记录锁等待、异常和失败样本，区分无效样本与离群值，异常值保留，披露重测原因。批次过长就持久化逐组进度，从首个缺失样本继续，不重跑可信的已完成组。
6. 更新 `report.md`，保留第 1 至 8 节。按下表逐场景输出中位耗时、秒差、百分比、倍数、实际重编目标，附样本、四分位距、异常复核、配对差与反序结果。只有单边基线的场景如实留空。将复现命令、编辑补丁说明、机器可读摘要纳入版本控制，原始大日志留在本轮隔离目录。无需依赖上轮 `/tmp` 文件。区分冷构建、热增量、check、完整链接及启动准备。说明哪些差异在噪声内，哪些结果可复现。若 RPC 真实场景稳定变慢，列出回退建议和验证门槛，待确认后再回退。

| 目标文件与构建命令 | 重构前中位耗时 | 重构后中位耗时 | 耗时变化 | 重构前重编 crate | 重构后重编 crate |
|---|---:|---:|---:|---:|---:|

## 决策、边界与验收

按修改频率、关键路径可减少的秒数、迁移风险和可回滚性排序。给出一个小型试点的当前与目标无环依赖图、涉及文件、调用方、接口、测试和回退方法。明确 Core 若直接依赖实现库仍可能重编。只有实际证据支持时才建议装配上移。Rust Core 保持状态与授权唯一权威，动态能力沿用 Capability，宿主负责 I/O 与适配，复杂 UI 复用共享 Panel，保留原有开发、测试和打包命令。不要为测量改现有协议或发布配置。

在恢复后的候选源码运行工具自测、`bash qa/nsh_s2_shell/test_nsh_dev_fast.sh`、`cargo test --locked -p aleph-framing -p aleph-protocol -p aleph-sandbox-provider-ipc -p aleph-client`、`cargo check --locked -p aleph-cli -p aleph-tui -p aleph-nsh-shell --features aleph-nsh-shell/tsx-panel` 及 `git diff --check`。按路由补齐受影响模块测试。平台结果逐项标注，不把交叉检查当成本机运行。如果使用 Debian-test 或 Windows-test，事前记录独立目录、缓存和散落文件，完成后仅清理本轮新增并复查。文档与回复中文，代码注释英文。最终报告分支、提交、测试、证据路径、限制和建议。未经另行授权不合并、不推送、不改其他工作树。

## 参考材料

- `docs/superpowers/specs/2026-12-17-incremental-build-design.md`
- `docs/superpowers/plans/2026-12-17-01-nsh-dev-fast.md`
- `docs/superpowers/plans/2026-12-17-02-framing.md`
- `docs/superpowers/plans/2026-12-17-03-client-rpc.md`
- `docs/reference/HARNESS_PHILOSOPHY.md`、`src/harness/CLAUDE.md`、`docs/reference/AGENT_LOOP_TOOL_EXECUTION.md`、`docs/reference/TOOL_SYSTEM.md`、`docs/reference/GATEWAY.md`
- `docs/reference/DESKTOP_SHELL.md`、`docs/reference/LINUX_DESKTOP.md`、`docs/reference/WINDOWS_RUNTIME.md`
- `Cargo.toml`、`build.rs`、`justfile`、`desktop/nsh-shell/Cargo.toml`、`desktop/host/src/local_server.rs`、`qa/nsh_s2_shell/test_nsh_dev_fast.sh`
