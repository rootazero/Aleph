# NSH RPC 缓存交叉复核

使用 macOS arm64、Python 3.11 以上、Rust/Cargo 1.99.1、Apple ld、hyperfine 2.0.0。需要本仓库完整 Git 历史，锁文件中所有 crates.io 包及其稀疏索引已缓存在默认 Cargo 目录。若缺包，在准备机器上按锁文件获取后提供缓存。运行器只读取索引条目和按锁文件校验的包，不复制用户配置或凭据。运行期间不改全局配置。不要运行上一级 run.py，它会调度历史全矩阵。

## 准备和运行

从含本工具的提交新建专用工作树，产品须匹配 c3f9d9beb6，路径在批次内固定。先检查可用空间。可从同基线检出提供 interfaces/panel/out-bundle，或在实验工作树用 just panel-tsx-bundle 生成一次。比较输出清单与 summary.json 中的 panel 字段，差异须作为新环境记录。本次从主检出复制的 5 个文件逐项匹配旧摘要。以下示例在专用工作树根运行，父目录可替换为其他已有的专用外置路径。

```bash
python3 -B -m unittest discover -s qa/incremental_edits/crossover
M=qa.incremental_edits.crossover.run
python3 -B -m "$M" preview
A=$(python3 -B -m "$M" init /Volumes/TBU/Workspace interfaces/panel/out-bundle)
printf '%s\n' "$A"
python3 -B -m "$M" run "$A"
```

一次只运行一个驱动器。保存 A 的绝对路径。两阶段均先串行预构建和探测，每次 hyperfine 预热一次、正式一次。prepare 将版本、编辑起点装入对应槽并构建至全 fresh，再落盘终态。conclude 验证哈希、目标和产物。热对照不改变起点。switch.json 记录两次准备耗时（含起点构建），正式值只取 bench.json 的 time_wall_clock。槽位交换仅清理本批次 X、Y 的内容，保留两个目录身份及所有阶段证据。禁止同路径运行其他构建或编辑源码。

## 恢复和复算

进程中断后先确认原进程和子进程均已退出。使用同一环境和路径再次执行 run，或单独执行 python3 -B -m "$M" restore "$A"。未知源码、目录替换、环境偏离或归档损坏时保留现场，检查 journal.json、batch.json、slots.json 和失败尝试，禁止强制覆盖。单边中断的配对整对补测，失败记录保留在原尝试目录。不同 UUID 不能拼接。不可将已完成批次用于新的测量。

```bash
python3 -B -m qa.incremental_edits.crossover.report "$A" "$A/recomputed"
D=qa/incremental_edits/crossover
cmp "$D/manifest.json" "$A/recomputed/manifest.json"
cmp "$D/summary.json" "$A/recomputed/summary.json"
```

复算需要包含固定基线历史的仓库，读取 batch.json、sealed.json 和 phase1、phase2，不需要已清空的第一阶段 target。每阶段 X/Y 下存依赖树、timings 和锚点证据，u00 至 u41 按调度顺序保存配对或热对照。每次 try 目录内的 complete.json 绑定成员和原始文件哈希，成员目录内 warm、formal 分别保存 Cargo JSON、stderr、状态与证明。摘要 rows 可定位原始记录。section.md 是报告的自动生成段，文字解读另附。保留外置原始归档，仓库仅纳入独立清单和摘要。
