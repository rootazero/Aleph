# 增量编辑历史优先级实施计划

> 执行者按 superpowers:executing-plans 或 superpowers:subagent-driven-development 逐项执行，使用复选框跟踪。

**目标**　离线复算三个窗口与两个历史口径，决定是否提请一次计时。

**架构**　Python 标准库读取 Git 对象，先形成逐提交变更记录，再按已批准的规则排序。人工核查与机器结果分别存放，报告引用完整证据。

**技术栈**　Python 3.11+、Git、unittest。

**设计**　[已批准设计](../specs/2026-12-18-incremental-edit-priorities-design.md) 与 [任务书](../prompts/2026-12-18-incremental-edit-priorities.md)。

## 全局约束

仅在独立工作树操作。基线 `56b2dd275dccc54cd690c48533ed55608ec6bbb3`，不构建、不改产品和旧证据、不合并推送。下文 P 为 `qa/incremental_edits/priorities`，命令在仓库根执行，文档中文、代码注释英文。

## 审查重点

- 特殊路径逐字节往返，改名不重复。
- 合并不能占用窗口，短历史不补齐。
- 测试块与格式变动不能冒充生产单改。
- 同改锁文件不能获得单文件资格，跨包移动保留两端。
- 旧路径窗口须匹配存档全部 ID，不能把缺失时间替换为零。

## Task 1　历史与排序

新增 P 下 `__init__.py`、`history.py`、`test_history.py`。接口 `scan(base: str, limit: int = 500) -> list[dict]` 从当前仓库返回由新至旧的提交，`rank(rows: list[dict]) -> list[dict]` 返回排名。

- [ ] 临时 Git 仓库测试 `test_window`、`test_rename`、`test_counts`、`test_exclusions`、`test_empty`。断言合并过滤后 `len(scan('HEAD', 2)) == 2`，带换行和制表符的改名只一条，跨包移动计跨包，同包双文件、跨包、伴随锁文件三次得到 `(single, package, cross) == (0, 1, 1)`，删除、测试块和纯格式不进榜，`rank([]) == []`，平局按路径字节排序。
- [ ] `python3 -B -m unittest discover -s "$P"` 先见缺失入口。
- [ ] 实现设计中的拓扑窗口、NUL 解析、归包、历史路径追踪及排序。用 Git 对象读取清单和源码，记录排除理由。
- [ ] 同命令通过后按上述三个文件提交。

## Task 2　复算与筛选

新增 P 下 `analyze.py` 和 `test_analysis.py`，调用 `scan`、`rank`。`legacy() -> dict` 复算旧口径，`summarize(rows: list[dict]) -> dict` 给出窗口和待核名单。

- [ ] `test_legacy` 断言旧序列逐项相等、调度与授权同改 5 次、壳 4 次。`test_windows` 断言短样本实际分母、20 文件边界、缺失计时为 `None`、单次命中不能推荐。
- [ ] 运行任务一测试命令，确认新测试因缺失接口失败。
- [ ] 实现固定基线入口 `python3 -B -m qa.incremental_edits.priorities.analyze OUT`，写 `summary.json` 与 `commits.jsonl`。按设计分别重排两个反事实窗口，记录合并数、完整 ID、旧分母与新分母。
- [ ] 测试通过后按路径提交代码与测试。

## Task 3　证据与报告

- [ ] 运行入口，逐项检查前五实际 diff、调用链、命令与特性，按设计核验所有可能过门槛的样本。记录反例、批量影响、噪声、风险与停止条件。
- [ ] 在 P 新增 `README.md`、机器输出和必要的人工核查记录，追加 `report.md` 第 14 节。核对旧基线、当前窗口与实际建议，保留 RPC 重开条件。
- [ ] 相同 SHA 两次运行，`diff -ru` 无输出。逐项对照摘要、明细和报告。
- [ ] 分别运行 `python3 -B -m unittest discover -s` 加 P、`qa/incremental_edits`、`qa/incremental_edits/analysis` 三个目录，均须 OK。`bash qa/nsh_s2_shell/test_nsh_dev_fast.sh` 和 `git diff --check` 退出 0。
- [ ] 比较报告前缀和基线文件清单，按路径审阅提交，核对基线至 HEAD 的差异与工作树状态，保留工作树。
