# 增量编辑优先级复算

从仓库根目录用 Python 3.11 以上和 Git 运行。需要本地完整历史，退出码非零表示缺失对象、旧摘要不符或写入失败。输出放在新目录，保留已有文件。入口只读固定 Git 对象，不调用 Cargo、旧采样器、网络或外置归档。

    P=qa/incremental_edits/priorities
    OUT=$(mktemp -d)
    python3 -B -m qa.incremental_edits.priorities.analyze "$OUT/a"
    python3 -B -m qa.incremental_edits.priorities.analyze "$OUT/b"
    diff -ru "$OUT/a" "$OUT/b"
    cmp "$OUT/a/summary.json" "$P/summary.json"
    cmp "$OUT/a/commits.jsonl" "$P/commits.jsonl"
    python3 -B -m unittest discover -s "$P"
    python3 -B -m unittest discover -s qa/incremental_edits
    python3 -B -m unittest discover -s qa/incremental_edits/analysis
    bash qa/nsh_s2_shell/test_nsh_dev_fast.sh
    git diff --check

[设计](../../../docs/superpowers/specs/2026-12-18-incremental-edit-priorities-design.md) 在首次排名前冻结。详见 [报告第 14 节](../../../docs/reports/incremental-compilation-audit-2026-12-17.md#14-增量编辑优先级)。

## 读取证据

- summary.json 的 base 是不可变起点。windows 各含完整 ids、首尾、实际分母、到末项经过的合并数、分类计数、三套完整排序、批量提交和最大提交。largest 同大小取拓扑序首个。所有排序沿用原窗口，过滤后不补入更早提交。anchors 是历史路径原始命中，含纯测试。top 给出主窗口前五的名次与独立 SHA，seconds、iqr 为空表示没有同场景热编辑实测。shortlist 只通过数值门槛，非空还要人工核验，不能自动授权计时。
- commits.jsonl 每行一个提交，按 Git 拓扑序由新至旧，files 保留 Git 状态、旧新对象 a/b、改名前路径 old、包 owner、分类 kind 和候选路径 candidate。NUL 分隔的 raw 记录同时提供路径和对象号。JSON 转义的路径可由 Python os.fsencode 还原。用 git show <完整 SHA> -- <路径> 追溯。Git 识别出的一对改名按一个逻辑文件处理。
- single 是全仓只改该文件且未改名。package 含单改，要求所有文件同属一包。cross 至少两个已知包，mixed 是余下带仓库级或未知路径的提交。total 为后三类之和。每个候选每次提交至多一次。文件名按原始字节打破平局。
- legacy 复算旧路径窗口的有序 ID 和计数、仅 src 单改、同改以及交叉实验当前路径的文件数与诊断搜索。命令等价于旧 README 的五路径 log 选 ID，再取整次差异检查这些前缀。旧摘要从基线对象读取。仓库内同名文件按完整路径区分。

## 边界

按最近 Cargo 清单归包，随历史回溯清单变更，含 Cargo.toml 覆盖且 Cargo.lock 锁定的 vendor 平台包。根包只认 src、测试、基准和 build.rs。Panel 前端与 aleph-panel-ui 分开。脚本、示例、清单、构建配置、纯测试、生成物等保留分类，不占生产榜。测试块依赖常规顶层 Rust 模块或函数布局，格式按词法近似比较，无法完整理解宏、条件编译、原始字符串和语义等价改写。含测试标记且初判为生产编辑的文件带 review 提示，可能包括未识别的纯测试。人工复核主窗口前五及全部单改，history.py 的 AUDITED 按完整提交和路径另排除六处测试变更（平台测试、TUI 按键测试和测试专用方法）与两处模块声明换序。500 次窗口从 29 次疑似单改降到 25 次，主窗口不变。未逐条人工验证其余同改。build.rs 属于生产脚本，scripts/ 中的安装、打包和评估工具单列。对于有侧支的复杂路径复用，线性回溯改名与清单可能失真。本窗口未检出改名，删除项为 .cargo/config.toml 和桌面示例。未分类的五项是两套 vendor 的 Cargo.toml.orig、.cargo_vcs_info.json 和 .tmp_docscan.py，没有发现漏掉的独立生产修改。

打包、缓存、机器负载和日常命令选择在 Git 历史中不可观察。压缩提交会隐藏单改，侧支重复补丁会放大频率，合并冲突解决可能遗漏。不要将命中次数换算成保存次数、编译次数、日均等待或收益。

## 本轮验收

在独立工作树按上列命令复算两次，两个输出文件逐字节相同。新增测试 12 项通过，父目录发现 34 项通过（含新增测试），analysis 单独 2 项通过，NSH 快入口脚本、Ruff 和 Git 差异空白检查通过。已核对旧摘要、报告前缀及产品文件。只验证本机离线分析，没有运行产品构建或跨平台实测。
