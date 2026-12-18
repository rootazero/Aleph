# 下一轮任务提示词 · 找出值得优化的增量构建等待

请从 Aleph 当前本地 main 开始实施一次只读历史分析，交付可复算的候选清单和决策报告。回答哪个真实开发动作最值得下一次计时，证据不足时明确建议停止。仅新增分析工具、测试和文档。未经我另行批准，不启动新构建测量矩阵、不改产品、依赖、架构、构建或发布配置，不回退 RPC、不拆 Core、不合并、不推送。回复和文档用中文，代码注释用英文。

## 已有判断和参考资料

- 阅读 AGENTS.md、docs/reference/SUBSYSTEM_ROUTING.md、docs/reference/REDLINES.md、docs/reference/DEVELOPMENT.md、docs/reference/SERVER_DEVELOPMENT.md、docs/reference/DESKTOP_SHELL.md。Rust Core 统一管理状态和授权，宿主负责适配，复杂界面复用 Panel，动态能力遵守 Capability 契约。
- 先读 report.md 第 6–13 节、qa/incremental_edits/README.md、qa/incremental_edits/summary.json 和 qa/incremental_edits/crossover/ 下的 README.md、manifest.json、summary.json、report.py。历史任务与上游文档索引见 docs/superpowers/prompts/2026-12-17-incremental-real-edits.md 和 docs/superpowers/prompts/2026-12-18-nsh-rpc-cache-crossover.md。对照 docs/superpowers/specs/2026-12-18-nsh-rpc-cache-crossover-design.md 和 docs/superpowers/plans/2026-12-18-nsh-rpc-cache-crossover.md。旧提示词仅供查证，不执行旧 run.py。
- 首轮真实编辑 301 个正式样本。Core 库占服务两段探测的 79.5%–90.1%，不能直接折算为可节省时间。调度文件 12 次都与其他 Core 文件同改，授权文件 11 次仅 1 次单改。继续暂缓装配上移和 PanelRefusal::stage 试拆，只有出现独立拒绝原因修改的实际需求才重评后者。
- 交叉实验的产品基线为 c3f9d9beb6，采样工具为 7970370c38，修订终点为 9a421f36de。macOS arm64 交换缓存后，NSH 调用端新版变慢从上轮 22/28 变为 10/28，四组分别 1、3、3、3 对变慢，每组 7 对。配对差中位数 −14.2 ms，四分位距 101.5 ms。保留 09ad673019，结束专项排查。不能断言提速或归因缓存。原始归档 /Volumes/TBU/Workspace/aleph-nsh-rpc-f2fc007b-c034-4507-bd64-0e6e562d812c 仅可选只读核对，复算新分析不依赖它。

## 执行顺序

1. 用 git status -sb、git worktree list、git log、git submodule status、cargo metadata --locked --no-deps --format-version 1 核对实际环境。记录 main 完整 SHA、历史完整性、平台、磁盘和工具版本。从该 SHA 新建独立分支与工作树。保护其他工作树、分支、用户改动、服务、原 target、全局配置和历史证据。不要在主目录新建文件。按适用的 Superpowers 流程先确认设计，再分解实施。
2. 在查看排名前固定口径。建议以基线可达最近 200 个非合并提交为主窗口，50 和 500 个作敏感性检查，历史不足时列实际分母。固定遍历顺序与端点，记录提交 ID。结合 Cargo.toml、Cargo.lock、build.rs、justfile 和包清单映射 Core、客户端、NSH、CLI、TUI、Panel 及受影响的其他包。用 NUL 分隔解析路径，区分重命名、删除、纯测试、生成物、依赖或特性变更与跨包同改。保留排除理由和未分类项。每次提交对同一候选只计一次，分别列出仅改该文件、仅改该包和跨包修改次数。检查合并、压缩提交和历史路径变化造成的偏差。
3. 在 qa/incremental_edits/ 下独立实现离线分析入口。先写失败测试，用临时 Git 仓库验证窗口边界、合并过滤、重命名、特殊路径、同包多文件、跨包、空样本和稳定排序。核对以前的调度、授权和 autostart.rs 样本，解释范围与分母差异。抽查排名靠前的提交差异，给出 SHA 与文件，确认修改的是实际编译路径。不要从提交次数推断保存次数、编译次数或每天浪费的秒数。
4. 将高频修改映射到真实开发命令、特性和已测重编集合。分别列出频率、独立性、可比的热编辑秒数与噪声、证据缺口和改动风险。缺失耗时标为未知。禁止用冷构建、IR、check 或启动时间填补。对比不同窗口排名，检查是否由单个批量重构驱动。没有稳定且可独立复现的高频动作时结束。若有，最多推荐一个场景，写明最小复现、反例、预期重编范围、可感知等待的证据或待确认项和停止条件，交用户决定是否实测。
5. 若未来重开 RPC 实测，须有高频真实编辑和可感知等待的新证据。沿用上轮完整设计与验收命令，包括 macOS arm64 原生、隔离离线环境、锁文件与 Panel 资产校验、固定源码路径、双阶段新缓存交换、正反序配对、同向真实编辑、独立预热和热对照、逐样本原始证据、异常保留、事务恢复及复算。四组各至少 6/7 变慢且配对差中位数均超过对应两版热对照四分位距较大值，才结合频率和绝对成本考虑提请回退。该门槛仅用于原 RPC 比较。

## 交付与验收

保存独立机器摘要、口径、运行命令和可追溯样本，保留旧摘要与 report.md 前 13 节，追加新结论。相同 SHA 离线运行两次逐字节比较，逐项核对报告和摘要。运行新增测试、python3 -B -m unittest discover -s qa/incremental_edits、python3 -B -m unittest discover -s qa/incremental_edits/analysis、bash qa/nsh_s2_shell/test_nsh_dev_fast.sh 和 git diff --check。按路由补测，确认产品文件相对起点无差异。历史分析默认无需虚拟机。若另有平台任务，先读 docs/reference/LINUX_DESKTOP.md、docs/reference/WINDOWS_RUNTIME.md，仅用授权别名 Debian-test、Windows-test，严格主机密钥检查，记录并隔离专用目录、缓存和独立文件，结束时逐项清理本轮新增并复查，分平台报告。

逐文件审阅，按路径提交。最终给出结论、能改变结论的证据、限制、分支与提交、报告及摘要路径、测试结果和未验证项，保留独立工作树等待确认。
