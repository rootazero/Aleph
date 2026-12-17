# Windows 验收与首响应优化 / Windows acceptance and response latency

## 目标与基线 / Intent and controls

用户选择 B。让 Windows 用户可靠地发现项目、切换目录、安装 Provider、应用终端配置，量化双会话首轮等待。沿用[原设计](2026-12-16-mode-timeouts-and-recovery-design.md)及[任务约束](../prompts/2026-12-15-mode-timeouts-and-recovery.md)。固定 `9b4680d629` 为原始基线，`191d7f2e6c` 为增量起点，`72911502b6` 为上一轮实测程序。先验证后两者生产源码、特性与资产是否一致，差异单列并重建。候选同时对比原始版与增量起点。仅在 `.worktrees/` 独占工作树本地提交，不合并或推送 main。

The user selected B. Make Windows project discovery, directory changes, Provider installation and terminal reload reliable. Measure first-turn waits in dual sessions. Preserve the linked design and task constraints. Compare against both the original baseline and the incremental starting point above. Verify production sources, features and assets against the previously measured build before reuse. Rebuild and report differences. Commit locally in exclusive worktrees only.

## 方案 / Approaches

- A 保持生产路径，校准环境并扩大样本。它提供对照，无法消除已证实的产品缺陷。 / Keep production unchanged, correct the environment and expand sampling. This controls for noise but leaves product faults in place.
- B 逐项复现，按根因修夹具或生产边界，只优化反复测得的关键路径。代价是分组重建和复验。 / Reproduce each failure, fix its fixture or production boundary and optimize only repeatable critical-path costs. This requires repeated builds and controls.
- C 重建跨平台路径和缓存体系。影响面大，只有局部方案被实测否定时另行呈报。 / Redesign cross-platform paths and caching. Seek a separate decision if measurements rule out local fixes.

## Windows 验收 / Windows acceptance

固定[25 项原名、分片及哈希](../runs/2026-12-16-mode-recovery/candidate/windows-control.json)。逐项记录程序、环境、断言位置、退出码及首次失败。复用旧二进制做单变量 ABBA。两项 Python、cat 依赖分别验证存在与缺失，显式提供已核对的路径。其余分组是待检验假设。

Use the linked 25 exact names, shards and digests. Keep the first failure, executable, environment, assertion and exit per case. Vary one factor at a time in ABBA order on pinned binaries. Check presence and absence of Python and cat separately, supplying verified paths. Treat the remaining groups as hypotheses.

|数量 / Count|判别实验及保留行为 / Experiment and invariant|
|---|---|
|7|逐级记录安装目录所有者、继承和实际写权限。用任务私有目录做受信正例，保留不受信、junction、元数据错误及中断后旧版本仍可用的反例。 / Check owner, inheritance and effective write access along the install path. Test private trusted roots, untrusted permissions, junctions, invalid metadata and interrupted staging with the old selection intact.|
|2|为同一配置版本关联写入、锁释放、运行时应用与回执。受控延迟回执，验证可重试待处理版本及其他读取者进度。 / Correlate write, guard release, apply and receipt by revision. Hold the receipt and verify pending revision retry and reader progress.|
|1|记录共享冲突的具体操作、错误码与句柄寿命。对照关闭时点，保持父目录身份绑定、替换拒绝及一次性确认。 / Record failing operation, OS error and handle lifetime. Vary closure timing while retaining pinned parent identity, substitution rejection and single use.|
|13|分别控制仓库祖先、嵌套 Git 标记、路径长度、盘符和分隔符。让 TEMP、TMP、TMPDIR 指向同一隔离位置，核对进程实际临时目录。验证最近根、技能顺序、跨根拒绝、完整路径证据、失败回收与重试。 / Vary repository ancestry, nested markers, length, drive and separators independently. Align all temp variables and verify actual paths. Check nearest root, skill order, cross-root denial, whole-path evidence, cleanup and retry.|

所有本地临时文件留在独立工作树内。若祖先影响无法隔离，在 Windows-test 任务私有 `.worktrees/` 内使用无 Git 祖先的测试目录，保留有 Git 祖先的同长度对照。不得改变共享 ACL。先用真实失败写回归，再按最小边界改动。25 项分别单跑再以 1、4 线程整组跑，最后重跑 Windows Core 全清单。以 21,968 项及 44 忽略为增量起点，逐名解释新增与平台差异，零未解释缺失、零新增忽略、零失败才通过。任何缺失依赖或未覆盖项单列。

Keep local scratch in isolated worktrees. If ancestry cannot be isolated locally, use a private non-repository fixture under the task's Windows-test `.worktrees/` root with a length-matched repository control. Leave shared ACLs unchanged. Capture failing regressions before minimal fixes. Run all 25 individually and together with one and four threads, then the full Windows Core inventory. Reconcile all names against 21,968 entries and 44 ignored. Require zero unexplained omissions, new ignores or failures. Report missing dependencies and coverage gaps.

## 性能实验 / Performance experiments

[既有 Windows release](../runs/2026-12-16-mode-recovery/release.md) 双会话首轮 p95 为 160.87 → 201.01 ms。主指标预定为双会话首轮有效内容 p95。同步检查 p50、单会话 Auto、固定模式、新会话、首次与重复搜索、冷启动、最终回答、取消和峰值内存。按请求和会话分别追踪排队、快照复验、工具投影、分类、执行和客户端交付。单进程单调时钟计算区间，保留并发交叠，插桩与未插桩配对校验。

The prior Windows release dual-session first-turn p95 rose from 160.87 to 201.01 ms. Preselect that first useful content p95 as primary. Track median, single Auto, fixed mode, new sessions, first and repeated search, cold start, completion, cancellation and peak memory. Trace queue, snapshot verification, tool projection, classification, execution and client delivery by request and session. Measure within monotonic clock domains, retain overlap and calibrate probes against uninstrumented controls.

- 对照不变。若同一请求重复解析相同已验证字节，尝试只复用纯解析结果，保留每次必要的内容与身份复验。用同长度替换、恢复时间戳、删除、热替换和租约撤销否证。 / Keep an unchanged control. If the same verified bytes are parsed repeatedly within a request, reuse only pure parsing results. Preserve required content and identity checks. Challenge with equal-length replacement, restored timestamps, deletion, hot swap and lease withdrawal.
- 若两会话争用同一临界区，尝试把纯计算移出锁并在发布时复核版本。用并发配置变更、取消、晚到结果和失效快照否证。没有对应开销或无法维持授权、顺序和恢复语义就放弃。 / If contention dominates, move pure computation outside the lock and recheck revisions at publication. Challenge with concurrent updates, cancellation, late results and invalid snapshots. Drop unsupported hypotheses or any change that loses authorization, ordering or recovery semantics.

预热后各做至少 16 个有效交替 AB/BA 进程对，保持同机器、工具链、编译参数、输入、请求量及传输。全对重采样计算候选减对照的 95% 区间，保留失败、异常、顺序分层及追加样本。独立批次复核。只有目标阶段和主指标区间上界均低于零，且无可重复的其他退化，才保留纯性能改动。跨零、顺序相反、覆盖不足均报告未证实。百倍和生产代码减半沿用原统计范围。

After warmup use at least 16 valid alternating process pairs per comparison under matched host, toolchain, flags, input, volume and transport. Bootstrap whole pairs for 95% candidate-minus-control intervals. Retain failures, outliers, order strata and additions. Replicate independently. Keep speed-only changes only if both the target stage and primary upper bounds are negative without reproducible regressions elsewhere. Report inconclusive intervals, opposite order effects or insufficient coverage. Preserve the original 100× and half-size denominators.

建议将保留改动与宣称整体提速分开。以上保留判据相对 `191d7f2e6c` 执行。相对 `9b4680d629` 也满足同一判据，才报告整体提速。若仍有相对原始版的可重复退化，验收保持未通过并继续定位。

The proposed retention test uses `191d7f2e6c`. Claim an overall gain only if the same test also passes against `9b4680d629`. A repeatable regression against the original keeps acceptance open for investigation.

## 交付 / Delivery

Rust Core 独占状态和授权，保留 Capability、Zahir、R10、五模式、完整分类与原超时。Windows Local 继续关闭。沿用原协议的七项验证及 PVE 隔离规则。Windows-test 产品交互使用已登录非提权 RDP 会话，验证窗口归属和前台 PID。未实测则单列缺口。独立审查后固化回归，提交双语文档、复现脚本、脱敏样本、哈希及负结果。探针实现、文件拆分和等价的测试调度由实施者决定。

Rust Core retains exclusive state and authorization. Preserve Capability, Zahir, R10, all modes, complete classification and the original deadline. Keep Windows Local gated. Repeat the seven original checks under the existing PVE isolation rules. Verify window ownership and foreground PID in an unprivileged logged-in RDP session for Windows-test product interaction. Record any missing coverage. Follow independent review with regressions, bilingual docs, scripts, sanitized samples, hashes and negative results. Probe implementation, file layout and equivalent scheduling remain builder decisions.
