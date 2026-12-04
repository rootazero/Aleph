# Panel instruction ablation, protocol 2 / Panel 指令消融第二版预登记

## Inputs / 输入

Round 1 exposed an ambiguous user requirement and an exact UI message in the hidden probes. This new round keeps the test and states its transcript visibility, remembered selection, and notice requirements in the common worker prompt. It uses the actual lean `AGENTS.md` as the B/C root. The repo audit preserves round 1 as a diagnostic record.

首轮要求和隐藏探测有偏差。本轮在共同任务中写明转录可见性、记住的会话选择和提示文案，并用当前精简后的 `AGENTS.md` 代替合成短指令。首轮作为诊断证据留存。

- Common prompt / 共同任务 SHA-256 `66c1007ef24a80b0821001b3c876edd95b46a694473b65f65d66d26352a5c31d`.
- B/C injected `AGENTS.md` / 注入根指令 SHA-256 `a6b0e0d91689f40609871d39c83f9851463d12c078c61adff267b6ec06207131`.
- Worker / 实现模型 `magpie/remote-magpie/codex/gpt-6.2-sol:low`. Independent judge / 独立评审 `minimax-cn/MiniMax-M2.7:off`.
- Each worktree starts clean. A uses the original root and the 201-file parent-repository development pool. B uses the current lean root plus the six Panel-related files. C uses the current lean root alone. The submodules, archived evidence and installed local BMAD resources are outside this treatment. B and C receive the same lean root. The three conditions share all source and tooling. / 三组源码、工具和任务完全相同。变量是注入的根指令及可访问的开发文本。
- Run three fresh sessions per condition, ordered in balanced blocks `ABC`, `BCA`, `CAB`, 900 seconds per worker. Preserve all attempts. Repeat an attempt only after a logged tool/provider/setup failure that prevented a valid run. A worker timeout remains recorded and cannot be silently replaced. If a timeout, incomplete run, uncalibrated probe or leak leaves fewer than three valid sessions in a cell, withhold the pruning decision. / 各组独立运行三次。原始超时及失败保留。只重跑有日志证据的基础设施故障。任一组有效试验不足三次则暂停据此删减。

## Assessment / 评估

Calibrate the type check and both behavior probes on the common regression and known fix. Score 2 for the type check, 3 for rename and deletion, 3 for deletion with an in-flight send and a late acknowledgement, and up to 2 for the independent judge's separate safe-behavior and minimality checks. Use the existing hidden tests, cloned sessions, and exposure audit. The judge sees the common task and only an anonymous diff, with added comments and Git object IDs removed. Capture exact output for both probes. Report prompt injection separately from catalogue, listing, and reads.

用共同缺陷版和已知修复校准。类型检查 2 分，重命名和删除 3 分，发送途中删除加迟到确认的压力探测 3 分，独立评审的安全边界和实现精简各 1 分。评审模型只使用共同任务与去除对象 ID 及新增注释的匿名差异。曝光审计区分提示注入、目录、列出路径和正文读取。

Start with C. B replaces C only if its median total is at least two points higher and every B run passes the stress probe. Apply the same test to A against the current winner. Ties favor the smaller condition. Apply the result to automatically routed Panel development instructions for this task class. References serving other tasks, installed product skills, and historical documents require their own evidence before score-based deletion.

以 C 为起点。较大集合只有在总分中位数高至少 2 分且压力探测全过时才取代当前集合。平分保留更小集合。决策限于同类 Panel 开发任务的自动路由文本。其他任务、已安装产品技能和历史文档的删减须有各自证据。
