# 社区前台命令审批计时实施计划

基线为 19584f0c95。设计见 [增量设计](../specs/2026-12-30-sandbox-approval-budget-design.md)。本机证据归档在任务树的 `.superpowers/verification/2026-12-30-sandbox-budget/`。

1. 用锁定依赖编译起点并保存库、服务、原生驱动和测试产物。独立核实四仓等待边界，记录静态图谱缺口。
2. 在 `src/sandbox/community/tests/process/workspace_dispatch.rs` 接入受控 Provider、真实 Guardian 和人工管理器。先跑慢自动授权与缓存同步越界，保留错误终态。补快速批准、人工回退、提权、取消、关闭与迟到答复。
3. 把 `src/sandbox/exec_approval/gate.rs` 的整段暂停替换为 Core 控制的回复等待，在 `src/sandbox/workspace/routing.rs` 处理同轮到期。对照 Operator、通道与审批管理器，单测独立、连续、嵌套等待及数值边界。复跑两项红测与审批组，独立核对规格和质量。
4. 在 `src/sandbox/community/tests/process.rs` 交叉控制首写、锁、路径和对端终止。先固定失败次序，再按证据调整 `process.rs`，重跑同组和并发组，复审。检查资源查询，保留全部实时检查。
5. 从任务根执行离线全量、夹具、双通道生命周期与社区流程。交替采样两臂，记录原始耗时、吞吐、内存和生产/测试行数。区分平台与已有失败。
6. 核对参考文档与功能定位，执行差异检查与全分支复审，将验收、取舍、未覆盖项和提交记录写入归档。仅保留本地分支。
