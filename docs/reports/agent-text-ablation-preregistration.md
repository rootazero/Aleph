# Agent text ablation preregistration / 智能体文本消融预登记

## Task and controls / 任务与控制条件

Reproduce the Panel fix originally shipped in `7dc5d067b3`. Use `9b17697909` as the common NSH 0.8.0 code baseline. Reverse only the fix in the Panel source and its public tests. Use the older version of `docs/reference/FEATURE_LOCATOR.md` because the current version describes the answer. Start all trials from clean, immutable commits built from a single tree; compare their paths and check that every difference is treatment text. Each trial uses a new detached worktree, process, settings directory, and transcript. The provider authentication directory contains no instructions or plugins. Worker model is `minimax-cn/MiniMax-M2.7:off`. Independent judge is `magpie/remote-magpie/codex/gpt-6.2-sol:low`. Run three complete trials per condition, alternating their run order. Provider errors and missing traces are recorded as invalid trials. Retry only an infrastructure failure with the identical model and prompt in a fresh checkout. There are no retries for low-scoring patches.

复现 Panel 已发布的跨窗口删除修复。公共基线采用同一 NSH 0.8.0 版本。评估任务使用修复前的代码和测试，并移除当前参考文档中可直接提示答案的改动。三个条件各做三次，每轮轮换顺序。每次使用全新的检出、进程、设置目录和对话记录。基础设施失败可用相同条件重新执行，低分结果保留。

- **A. Full.** Inject the current root `AGENTS.md` and catalog all six repository development skills. Allow the other actual tracked authoring instructions and current reference/specification files to be read through recorded tools. Application resources, fixture prompts, archives, reports and historical implementation plans remain outside the treatment. Root `CLAUDE.md` exists as a readable file. Its shared material is already injected through `AGENTS.md`.
- **B. Domain.** Inject the same short root as C. Make only the existing Panel subsystem routing, desktop shell, feature locator, tool-system reference, and the end-to-end verification skill available. Index the available paths in the same format as A.
- **C. Minimal.** Inject the short root. The worker receives no skills, workflow instructions, or other Markdown documentation. Paths required by runtime/builds remain in the common tree and are invisible to the worker's document tools.

A 提供当前根指令、仓库开发技能和现行规范。B 提供最简根指令和 Panel 领域相关文本。C 仅提供最简根指令。归档、测试夹具和运行时提示词不属于本次开发指令变量。

## Scoring / 评分

Each trial receives 0–10 points. Award 2 for a clean Panel type check, 3 for the public rename/delete probe, 3 for the public stress probe that holds a send open while a different window deletes the chat and then delivers the delayed acknowledgement, and up to 2 from the independent judge. A runtime probe passes only if its named test actually runs and passes. The runner calibrates each probe on a known regression and on the shipped fix. The judge sees a shuffled diff with commit metadata, assignment, transcripts, diagnostic logs and added comments removed. It scores one point each for safe behavior under malformed/failing list replies or stale updates, and for minimal code that reuses existing state and event mechanisms. A clean or empty patch is eligible for scoring, but observed regressions receive zero points.

每次最高 10 分。Panel 类型检查 2 分，重命名与删除探测 3 分，删除发生于发送途中且随后到达迟到确认的压力探测 3 分。独立模型从匿名补丁评 2 分。用已知坏版与发布修复版校准，确认指定测试实际执行。

## Decision / 决策

Start with C. Keep B in preference to C only if B improves the median total by at least 2 points and passes the stress probe in every valid B trial. Apply the same rule to A versus the current winner. Exact ties and smaller differences favor the smaller set. Incomplete cells, uncalibrated probes, or failed leakage checks mean no deletion on the strength of this experiment. Apply the result to the tested Panel instruction package. Keep common runtime inputs, human documentation and historical evidence outside the score-based deletion decision. A single Panel task cannot resolve value on Gateway or Harness engineering, or prove how standalone skills perform when explicitly invoked for their intended tasks.

从 C 开始比较。较大文本集合须将总分中位数提高至少 2 分，且所有有效试验都通过压力测试，才取代较小集合。平分或差距不足时选择较小集合。组别不足三次、探测未校准、或泄露审计失败时，本轮不据此删减。结论适用于 Panel 开发指令；专门用于其他领域的技能价值仍需相应任务的证据。

## Leakage audit / 泄露审计

Log the exact system prompt, each file whose bytes were returned by a read/search tool, and every denied read. A catalog entry or listed path counts as metadata exposure, not an opened body. The worker cannot call Git history, execute a shell, browse, or read the evaluator's files. Validate the returned paths against the treatment allowlist and compare the independent Pi tool-call transcript to the exposure trace. The judge sees no commit names, timestamps, IDs or metadata identifying the worker or condition. Freeze this document and the rubric before the first scored run.

记录提示词、实际返回正文的路径、仅列出的路径和拒绝访问。对照独立 Pi transcript 与工具日志，核对工作者与评判模型的可见信息。
