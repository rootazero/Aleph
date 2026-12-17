# 真实增量编译复现

使用本轮分支的干净独立 Git worktree，在其根目录执行。脚本以 Git 对象 be07c3a554 为产品基线，需保留历史。以下命令适用于 macOS，假设相邻 Aleph 是提供 Panel 资源的原始检出。必须用新目录，记录 RUN 绝对路径，所有后续命令复用它。

先运行工具自测。复制公开依赖缓存后离线执行，缺少依赖时在隔离环境单独按锁文件补齐。只需初始化一次。


```bash
set -e
Q=qa/incremental_edits
python3 -B -m unittest discover -s "$Q"
python3 -B -m unittest discover -s "$Q/analysis"
RUN=$(mktemp -d "$(dirname "$PWD")/aleph-real-edits.XXXXXXXX")
echo "$RUN"
(sw_vers; uname -a; ld -v || true; git submodule status; df -h .) > "$RUN/platform" 2>&1
pwd -P > "$RUN/owner"
mkdir "$RUN/home"
cp -R ~/.cargo/registry ~/.cargo/git "$RUN/home/"
cp -R ../Aleph/interfaces/panel/out-bundle interfaces/panel/
python3 -B "$Q/run.py" run "$RUN"
python3 -B "$Q/run.py" summarize "$RUN" > "$RUN/summary.json"
python3 -B "$Q/analysis/report.py" repeat "$RUN"
python3 -B "$Q/analysis/report.py" report "$RUN"
```

`summarize` 输出主矩阵。`repeat` 复用同一驱动器，只对 NSH 调用端追加第 9–15 轮正反序复核。`report` 读取全部 301 个样本，复验归档哈希、版本和变体，生成完整的 `machine.json`（对应仓库 summary.json）、`tables`（第 9 节数据表）和 `critical.md`（第 10 节关键路径）。使用原始归档复算时只执行 report。使用 Python 默认断言模式。

`09ad673019^` 即 `59b61ff55876b28819642d0a68b638cfad99a8cd`。脚本核对两个 blob、父提交和后续零差异。可用 `git diff --no-color --abbrev=10 59b61ff558 be07c3a554 -- shared/client/src/connection.rs | shasum -a 256` 复核已审阅补丁，SHA-256 为 `3a3549320684685c46486bedca3ded1e9063039de7d4a758411a53091bf205f0`。

每次编辑都发生在该独立工作树。中止时等待当前 Cargo 和 hyperfine 子进程退出。单独恢复用 `run.py recover`，同目录再次 run 会先恢复，再核对环境与已归档文件 SHA-256。第三方修改、并发写入、锁等待、非预期重编均停机，保留失败目录。核实原因后再续跑。不要修改环境清单绕过校验。工作树、工具、锁文件或依赖变化时另建批次。缓存空间不足时只释放本轮已完成且不再使用的 target。变体不启动服务，也不运行产品测试。

## 编辑和证据

edits.py 的 POINTS 固定锚点，原件从基线读取并验证 SHA-256。仅向该字符串添加等长的 [edit-A] 或 [edit-B] 前缀。Prompt 用 orphan_result_note 警告，调度用 confirm_with_memory 警告，Gateway 用 prepare_effect 的 expect 文案，避免改 PanelRefusal::stage 返回的拒绝原因。纯壳用 shell_operator 的 item 展示文本。共享客户端和 CLI 分别编辑配置读取和 JSON 参数解析的私有 map_err 闭包，TUI 编辑 subscribe_tui_events 警告。deep_link.rs 只有链接解析，改变字面量会改变协议，因此 NSH 调用端改用同库 autostart 的登录项写入失败日志。connection.rs 仅切换已核对的两个 Git blob。

每条正式记录附原始文件哈希和目录。initial 是切换和装入起始态，fresh 是空跑验证，timing 是单独的传播探测，reset 和 ready 恢复起点，warm 与 formal 分别为预热和正式。每个配置首次探测从 dep-info 和 rlib 校验锚点，探测结果保存在 .probe 文件。配对键包含目标、编辑、顺序、轮号，奇数轮 B→A，偶数轮 A→B。重编集合按 Cargo package ID、target 名、kind 去重。保留异常值。反序独立分析。

归档外另记录 sw_vers、uname、ld -v、git submodule status、df -h、cargo metadata --locked --no-deps --format-version 1。每个目标用相同包和 feature 执行 cargo tree --locked -e normal 及反向 -i aleph-client（Core 为 -i alephcore）。基线提交频率用 git log be07c3a554 --no-merges -200 --format=@%H --name-only -- src shared/client interfaces/cli interfaces/tui desktop/nsh-shell。验证命令和报告口径见[实施计划](../../docs/superpowers/plans/2026-12-17-04-incremental-real-edits.md)。
