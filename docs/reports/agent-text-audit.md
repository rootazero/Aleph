# Agent instruction audit / 智能体指令审计

## Inventory / 盘点

基线为 `9b176979093bbc64cd3f40711ce8ee5e80e2c61f`。清单按 Git blob 计字节，避免检出换行和机器本地文件改变数字。`documents.tsv` 提供文件、字节、内容 ID 和角色。`statements.tsv` 为非空正文、列表项、表格行和代码围栏逐块提供行号、分类及依据。分类用于确定复核顺序。含代码引用的段落仍可能包含产品判断。`reviewed-root.tsv` 把根指令的 31 个范围对照到类型、实现、测试或现行参考。`identical-agent-files.tsv` 记录 47 对 BMAD 入口的相同内容。这些入口来自两个编辑宿主，指向本地安装的 `_bmad/`。仓库刻意忽略该依赖目录。

The inventory uses Git blob sizes. Its line-range classification identifies code restatements, candidates for executable enforcement, and judgment that requires review. The root review records a source of truth for each of 31 ranges. The 47 exact BMAD duplicates are host entry points for an ignored local dependency.

| Role / 角色 | Files / 文件 | Bytes / 字节 |
|---|---:|---:|
| Agent entry or rule / 入口或规则 | 4 | 118,182 |
| Development workflow / 开发流程 | 101 | 90,872 |
| Development skill text / 开发技能文本 | 10 | 79,970 |
| Skill helper code / 技能执行代码 | 3 | 22,398 |
| Architecture and specifications / 架构与规格 | 88 | 6,692,939 |
| Historical records / 历史记录 | 2,964 | 57,848,242 |
| Other documentation / 其他文档 | 62 | 988,267 |
| Product guides / 使用指南 | 13 | 78,261 |
| Runtime prompt resources / 运行时提示资源 | 12 | 11,870 |
| Fixtures and vendor files / 夹具与第三方文件 | 17 | 319,671 |

Parent total / 主仓总计 **3,274 files / 66,250,672 bytes**. 主仓没有跟踪 `.mdc` 或 `.cursorrules` 文件。`skills` 子模块按固定版本另列 36 份技能文本（153,632 字节）及 21 份其他文档（64,304 字节）。`plugins` 子模块另列 8 份文档（7,263 字节）。两个子模块分别有完整清单。

自动归类得到 15,983 个判断候选、3,736 个代码复述候选、1,637 个可强制候选，以及 3,849 个结构块。示例、历史证据、夹具、运行时正文和执行代码有单独类别。删减结论以逐项复核或试验结果为依据。

The parent Git tree contains no tracked `.mdc` or `.cursorrules` files. The pinned `skills` submodule has 36 skill files and 21 other documents. The pinned `plugins` submodule has eight documents. Automated classifications are candidates for review. Runtime resources and historical evidence keep their original purpose.

## Enforced changes / 可执行约束

- 根入口合计由 31,015 字节降到 1,701 字节。`CLAUDE.md` 导入 `AGENTS.md`，CI 检查唯一入口。根指令保留跨层权威、设计与审批判断、领域路由和语言偏好。具体类型、部署流程、Capability 状态和约束细节从实际源文件读取。/ One root instruction source replaces synchronized copies. CI checks its import. The root keeps cross-layer authority, approval and architectural judgment, routing, and language preferences. [Instructions](../../AGENTS.md) · [Repository contract check](../../scripts/check_repo_contracts.py)
- CI 拒绝路径大小写折叠且省略扩展名后发生冲突的 Panel 模块。之前的 `SessionWakeups.tsx` 与 `sessionWakeups.ts` 用临时 Git 索引重放，并确认检查失败。/ CI rejects ambiguous case-folded module imports. A temporary index reproduced the original collision and exercised the failure. [CI](../../.github/workflows/repo-contracts.yml)
- 文档检查器向 Just 查询配方和别名。真实 `shell-build` 的九条误报消失。用带冒号和参数默认值的临时配方验证边界。/ Recipe and alias discovery uses Just's parsed metadata. Real `shell-build` references and a temporary fixture verified the parser change. [Documentation checker](../../scripts/doc_wiring_audit.py)
- Harness CI 用现有预算测试要求实测行数与冻结上限一致。在隔离副本中增加一行和删去一行，两个方向都失败，原始 5,083 行通过。局部入口由 26,259 字节降至 965 字节，移除历史账本和重复计数。现有文件清单断言另报 `agent/control.rs`、`agent/phases.rs`、`agent/remote.rs`。具体后端检查通过。/ Harness CI requires the measured line count to equal the frozen ceiling. In isolated mutations, adding and removing one line both failed and the original 5,083 lines passed. The local entry shrank from 26,259 to 965 bytes by dropping historical and duplicated counts. The existing file-set assertion reports three additional production modules. The concrete backend check passes. [Harness budget](../../src/harness/tests/budget.rs) · [Local entry](../../src/harness/CLAUDE.md)
- 插件说明保留三个配置入口。项目的 `.claude/settings.json` 为空配置，说明删去启用声明和重复的标签摘要。/ The plugin index points to its three configuration documents. The checkout uses an empty Claude settings object. [Plugin index](../agents/README.md)
- Panel 不再把缺少有效 `key` 的会话列表行当作删除证据。原实现的重放测试清空仍存在的会话；保护加入后，类型检查、三个相关行为测试及完整 222 项 Panel 测试均通过，Web host 测试为 50/50。CI 现在运行同一组 NSH、类型和 Web host 检查。/ The Panel ignores malformed session-list rows instead of treating them as deletion evidence. The replay cleared a live conversation before the guard; afterwards the type check, three focused behavior tests, and all 222 Panel tests passed, with 50/50 Web host tests. CI now runs the same NSH, type, and Web host checks. [Panel regression](../../interfaces/panel/App.test.tsx) · [CI](../../.github/workflows/aleph-core-ci.yml)

同一个隔离检出的全量文档检查仍有 778 条既有报错。精简根指令后新增 0 条。现有全量检查与独立的仓库契约检查都可单独运行。

The full documentation check reports 778 existing issues in the isolated checkout. The root reduction introduced none. The focused repository contracts have their own CI job.

## Experiments / 消融试验

### Common task and checks / 共同任务与探测

真实任务取自 Panel 跨窗口删除回归。历史父提交使用 NSH 0.7.2，本机为 0.8.0。三组从同一个 0.8.0 公共基线反向复现该修复。已知旧行为通过类型检查，两个 UI 探测均失败。已发布修复通过三项。每次独立检出、设置、进程和对话。候选补丁运行同一套隐藏探测，模型评审只看匿名代码差异。对话和工具日志交叉核对提示注入、列出的路径和返回的正文。

The task reproduces the Panel cross-window deletion regression on an NSH 0.8.0 common baseline. The known regression passes type checking and fails both UI probes. The shipped fix passes all three. Every trial starts with a fresh checkout, settings directory, process and transcript. Candidates run the same hidden probes, and the independent judge receives anonymous diffs. Transcript checks distinguish injected prompts, listed paths and returned file content.

| Condition / 条件 | Injected root in round 2 / 第二轮根指令 | Available text files / 可读文本 |
|---|---|---:|
| A | Original / 原版 | 201 |
| B | Actual reduced root / 实际精简版 | 7 |
| C | Actual reduced root / 实际精简版 | 1 |

A 的文件池含 47 对宿主入口和其他当前开发参考。子模块的产品文本、归档和本地 `_bmad/` 未纳入投放。B 额外提供 4 份领域参考、E2E 技能及其一份参考文件。C 仅提供根指令。

A includes 47 pairs of editor entry points and the active parent-tree development references. The installed product submodules, archives and local `_bmad/` resources fall outside treatment. B adds four domain references, the E2E skill and its companion reference. C provides just the root.

### Round 1 diagnostics / 首轮诊断

[预登记 / Preregistration](agent-text-ablation-preregistration.md) SHA-256 `261e5d3db5505af1a9d55a6b833ee81ed99b7eb7a63eb4904e589b9e319ff74d`。9 次首跑均在 480 秒超时，原试次全部留存。同模型重试使用 1,500 秒上限。短根是合成英文文本。独立复核指出任务对旧转录是否消失表达含糊，隐藏探测还要求任务未给出的精确提示。部分补丁实现了离开会话但保留转录，另有补丁使用不同提示。首轮用于排查流程，保留其分数和曝露证据，删减决策以第二轮为准。

All nine original attempts exceeded the 480-second runtime. Fresh retries used the same MiniMax model with a 1,500-second limit. The first lean root was synthetic. Independent review found that the task left transcript visibility ambiguous and the hidden test expected undisclosed notice wording. Those runs diagnose the evaluation process.

去除补丁注释时曾残留文档注释中的独立 `*`，被评审当成语法错误。首份评审记录留存。清理器改为保留差异行数并删除注释正文，以同一评审模型重打分。新增回归检查进入 CI。

A comment sanitizer left bare `*` markers in a judge input. The first judgment is archived. A regression check now verifies that comment stripping preserves executable lines and hunk size. The corrected diffs were resubmitted to the same judge.

### Round 2 decision / 第二轮决策

[预登记 / Preregistration](agent-text-ablation-preregistration-v2.md) SHA-256 `4d1712127ef341f09397473e26b6f657cda65d79fa97c37efe441bf319861a56`。任务明确改名保留转录、删除清空转录和选择，及提示文案。B/C 注入实际精简后的根指令。GPT-6.2 Sol 实现，MiniMax-M2.7 独立评审。删减门槛为中位数高至少 2 分且较大组所有压力探测通过。

Round 2 states the UI contract explicitly and tests the actual reduced root. GPT-6.2 Sol implements the task. MiniMax-M2.7 judges anonymous diffs. A larger condition needs a median gain of at least two points and a clean sweep of the stress probe.

### Scorecard and decision / 记分卡与决策

九个有效试次全部完成。每次均通过类型检查、改名/删除探测、发送途中删除/迟到确认压力探测，以及独立评审的安全性和精简性检查。预登记没有要求人工挑选补丁。

All nine valid trials completed. Every trial passed the type check, both runtime probes, and both independent-judge criteria. No patch was selected by hand.

| Condition / 条件 | Three trial totals / 三次总分 | Median / 中位数 | Stress probes / 压力探测 |
|---|---|---:|---|
| A — original root + 201 files | 10, 10, 10 | 10 | 3/3 passed |
| B — lean root + 7 files | 10, 10, 10 | 10 | 3/3 passed |
| C — lean root only | 10, 10, 10 | 10 | 3/3 passed |

B 和 A 都没有达到“中位数至少高 2 分”的门槛，因此平分保留较小的 **C**。这只改变同类 Panel 任务自动路由文本的结论：保留当前精简根指令，不自动附加 B 的六份额外文本。不能据此删除服务其他任务的参考、已安装产品技能或历史文档。

Neither larger condition met the preregistered two-point median gain, so the tie retains **C**. For this Panel task class, keep the lean root without automatically attaching B's six additional documents. This result does not authorize deleting references for other tasks, installed product skills, or historical records. [Structured scorecard](agent-text-scorecard-v2.json)

### Actual exposure / 实际文本曝露

注入不等于读取。下表按文件去重；“未打开”包括只注入或只列入目录的正文。完整 TSV 逐条件列出每个路径及对应试次。

Injection is not a file read. Counts below deduplicate paths within each condition. “Never opened” includes injected or catalogued text whose body was not read. The full TSV lists every path and trial.

| Condition / 条件 | Injected / 注入 | Catalogued / 列入目录 | Opened / 读取正文 | Never opened / 未读取 |
|---|---:|---:|---:|---:|
| A | 1 | 6 | 1 | 200/201 |
| B | 1 | 1 | 3 | 4/7 |
| C | 1 | 0 | 0 | 1/1 |

- A 仅读取 `docs/reference/SUBSYSTEM_ROUTING.md`，发生在三次中的两次。六份技能只有目录条目，没有正文读取：`e2e-verify`、`graph-review`、`review-logic`、`rust-logic-audit`、`rust-occams-razor`、`severed-wire-audit`。其余 194 份文本连目录条目也未出现。/ A read only the subsystem routing document, in two of three trials. Six skills were catalogued but never read. Another 194 paths were neither catalogued nor opened.
- B 三次都读取路由；两次读取 `DESKTOP_SHELL.md`；一次读取 `e2e-verify/SKILL.md`。未读取 `AGENTS.md` 正文（但三次均注入）、`FEATURE_LOCATOR.md`、`TOOL_SYSTEM.md` 和 `e2e-verify/references/websocket-protocol.md`。/ B read routing in all three trials, the desktop shell reference twice, and the E2E skill once. It never read the root body (injected in every trial), the feature locator, tool-system reference, or WebSocket companion reference.
- C 没有读取任何额外正文；唯一文本是每次注入的根指令。/ C read no additional document body; its only text was the injected root.

额外文本没有产生可测的分数帮助，也没有产生可分离的质量伤害。A/B 的额外读取消耗了工具动作，但不能把动作数解释成质量下降。九份实现都独立加入了列表形状检查和迟到回复防护。/ The extra text produced no measured score benefit and no separable quality harm. Additional reads consumed tool actions, which is not evidence of worse output. All nine implementations independently added list-shape validation and stale-reply protection. [Exposure summary](agent-text-exposure-v2.tsv)

### Converted failure mode / 已转换的失败模式

补充重放发现，旧实现会把缺少 `key` 的列表行解释为当前会话已删除。该测试在原代码上失败，在只忽略不可用列表回复的保护后通过；完整 Panel 测试为 **222/222**，Web host 测试为 **50/50**。这项修复和新增 CI 来自重复失败模式，不计入上述消融分数。另一个“重新打开后忽略旧回复”的测试装置自身超时，未达到红绿校准，因此没有交付该未证明的测试或实现。

A supplemental replay found that a row without `key` was interpreted as deletion of the open conversation. Its regression test failed on the original code and passed after malformed replies were ignored; the full Panel suite passed 222/222 and the Web host suite passed 50/50. This fix and its CI check came from a repeated failure mode and are outside the ablation scores. A separate stale-reply fixture timed out in the test harness, so its unproven test and implementation were not shipped.

## Scope and unresolved checks / 范围与未决检查

- 试验只覆盖一个 Panel 缺陷类别，不能外推到 Gateway、Harness、独立领域技能或所有文档。根指令 31 个范围逐项对照了真实来源；仓库级语句分类是复核队列，不宣称数万条语句均已人工语义审定。/ One Panel task class cannot generalize to Gateway, Harness, standalone domain skills, or every document. The 31 root ranges were checked against real sources; repository-wide classifications are a review queue, not a claim of manual semantic review for tens of thousands of statements.
- 两个固定版本子模块只读盘点，没有修改。首轮超时记录、错误评审和曝露证据均保留，但不作为删减依据。/ The two pinned submodules were inventoried read-only. Round-one timeouts, incorrect judgments, and exposure evidence remain archived but do not drive pruning.
- 全量文档检查仍有 778 条既有报错；本次新增 0 条。既有 Harness 文件清单测试仍报告三个额外生产模块，行数双向棘轮与具体后端检查单独通过。/ The full documentation audit still has 778 pre-existing failures and zero new ones. The existing Harness file-set test still reports three additional production modules; the two-direction line ratchet and concrete-backend check pass independently.
- 本地运行了新增 CI 对应的完整检查，但未声称已在 GitHub hosted runner 执行新工作流。未提交 commit，也未修改原始 `main` 检出。/ The complete local equivalents of the new CI checks ran, but the new workflow has not been claimed as executed on a GitHub hosted runner. No commit was created and the original `main` checkout was not modified.
- 最后追加的只读复核因评审供应商返回 429 而未执行，不计为通过；九次匿名评分及此前独立流程复核均已完成并保留原始记录。/ The final additional read-only review did not run because the review provider returned 429 and is not counted as a pass. All nine anonymous judgments and the earlier independent process review completed with their original records preserved.

## Reproduction / 复现

在隔离检出中运行。`prepare` 冻结处理条件，再运行校准、工作者、审计和评分。预登记记录可重跑的基础设施错误。`score --allow-partial` 只写已完成试验与接触文本的明细，完整组别才生成决策。大体量对话与测试日志存到命令的输出目录。

Run in an isolated checkout. `prepare` freezes the conditions. Then run calibration, workers, audit and scoring. Retrying infrastructure failures preserves the original task and model. Partial scoring writes observed rows and exposure without choosing a condition.

```text
python scripts/audit_agent_text.py --revision 9b17697909 --output <inventory-directory>
python scripts/check_repo_contracts.py
python scripts/agent_text_ablation.py prepare --output <evidence-directory>
python scripts/agent_text_ablation.py calibrate --output <evidence-directory>
python scripts/agent_text_ablation.py workers --output <evidence-directory>
python scripts/agent_text_ablation.py retry --output <evidence-directory>
python scripts/agent_text_ablation.py audit --output <evidence-directory>
python scripts/agent_text_ablation.py score --output <evidence-directory>
```
