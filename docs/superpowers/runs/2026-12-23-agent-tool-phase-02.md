# 工具体系第二期验收记录 · 单个 PR 的限期委托

本轮验证的是 Linux 隔离环境里一条完整的委托。本人在 [Panel 计划任务页](../../reference/FEATURE_LOCATOR.md#单个-pr-委托)核对来源、账户、仓库、PR、检查步骤、UTC 截止时间、读取额度和接收位置后确认。Core 跟随最新提交，首次看到指定步骤失败就尝试提醒一次，包括首次读取已经失败的情况。暂停或停机期间不追补历史。送达不明会显示未知，重启不重投。

普通构建不提供委托。全程只用 `example/app` 的 PR #412、本机 stdio 服务、脚本模型和假接收端。没有访问真实 PR、发送业务通知或建立长期跟进目标。`coexist` 的独立目标和循环仅存在于隔离测试库。

[设计与批准范围](../specs/2026-12-23-agent-tool-phase-02-design.md) · [实施计划](../plans/2026-12-23-agent-tool-phase-02.md) · [后续路线](../specs/2026-12-22-agent-tool-system-roadmap.md)

## 实测版本与复现条件

- 起点 `2963171fd67b0b6bc87915aebe38dbbd287dd695`，产品及测试 `bdcb713fb6989bbc209420e9f3568f6e48877857`。报告和计划勾选单独提交。`plugins` 为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，`skills` 为 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。先核对 gitlink、检出和 `plugins/diagnostics/package.json`、`skills/self/SKILL.md` 等嵌入内容。
- Linux x86_64，Rust 1.101.0，NSH 0.11.0，wasm-bindgen 0.2.129，Python 3.14 独立环境，websockets 16.1.1。Bubblewrap 只开放回环，隔离 HOME、ALEPH_HOME、技能、数据库和临时目录。浏览器使用 Chrome 159，Linux 原生使用私有 PID 命名空间、无头 sway、D-Bus 和 AT-SPI。主机内存有限，串行 Cargo，Core 和服务器的 rustc 使用无网络 KVM，关闭调试信息，包级增量编译。测试线程栈 32 MiB。
- 本机证据根为本工作树的 `target/p2/`，下文 `F` 指 `task-11/bdcb713fb6-final/`，`R` 指 `task-11/bdcb713fb6-suite/`。每一步保留命令、退出码、日志和用时。`builds/bdcb713fb6-final/artifacts.sha256` 与 `task-10/bdcb713fb6-final/hosts.sha256` 记录构建时摘要。清理后按下列步骤重建应用与工具链缓存。含本机证书、会话和调试输出的原始目录不随仓库发布。

### 如何复跑

在上述隔离条件内按 [MCP 验收说明](../../../qa/mcp_provider/README.md#单个-pr-委托的跨进程验收)准备普通 Gateway `$G0`、启用 `pr-delegation-qa` 的 `$G`、同版暂存的 MCP Provider `$P`。先复制普通构建，再构建测试版。核对两者与 Provider、清单的摘要。`$W` 指向新的私有证据目录。先建 `phase1` 子目录，二期入口自行创建 `phase2`。每次重跑换新目录。

```bash
export RUST_MIN_STACK=33554432
cargo test -j 1 --locked -p alephcore --lib -- --test-threads=4
cargo test -j 1 --locked -p alephcore --features pr-delegation-qa --lib tasks::pr_delegation
cargo test -j 1 --locked -p aleph-protocol
cargo test -j 1 --locked -p alephcore --test pr_delegation_gateway --test loop_wakeups_gateway
cargo test -j 1 --locked -p alephcore --features pr-delegation-qa --test pr_delegation_gateway
python3 scripts/check_git_history.py 2963171fd67b0b6bc87915aebe38dbbd287dd695
python3 scripts/check_repo_contracts.py
python3 scripts/capability_wiring_audit.py
python -B -m unittest discover -s qa/mcp_provider
python -B qa/mcp_provider/baseline.py --gateway "$G0" --provider "$P" --work-dir "$W/phase1" --keep
bash qa/mcp_provider/run.sh --gateway "$G0" --provider "$P" --work-dir "$W/phase1"
python -B qa/mcp_provider/delegation.py --gateway "$G" --default-gateway "$G0" --provider "$P" --work-dir "$W/phase2" --keep
python -B qa/mcp_provider/delegation.py --work-dir "$W/phase2" --replay
python -B qa/mcp_provider/delegation_mutations.py --work-dir "$W/phase2" --copy-dir "$W/copy"
```

本轮将完整库的编译与运行分开，`--no-run` 后对同一二进制执行上面的四线程全库检查，单独隔离测试进程。Panel 依次执行 `bash scripts/nsh_web_package.sh`、`nsh build interfaces/panel -o interfaces/panel/out-bundle`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel`、`cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel`。按[双端实服说明](../../../qa/nsh_s2_shell/README.md#pr-委托实服验收)在 Web 和 Linux 原生分别运行。再执行 `nsh test interfaces/panel`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs` 和 `cargo test --locked -p aleph-panel-ui --lib`。

## 最终实测

### 同版 Gateway 与 Provider

- `F/live.tsv` 记录双构建与暂存共 1,737 秒，Web、打包和原生构建含宿主测试及资源等待共 189 秒。普通和测试 Gateway 摘要分别以 `f6af2f16f073`、`0dffe3299d52` 开头，Provider 以 `22aae8d85695` 开头。按文件复核清单通过。
- `F/phase1/pr-baseline-x3uana6d/` 的 20 例用时 16 秒，原有 `run.sh` 另用 16 秒。冷、热各 8 次有效直读，都得到 A 账户的 `h2/r2`、`failed`、`unit-test`。空搜索和撤权拒绝各 2 次，均无业务读取。12 份入口账本合计 114 次模型请求，其中决策 54，规划、模式和标题各 20。另有 48 次协议请求。`F/recount.log` 记录把首例 `h2` 改为 `h1` 后校验失败。
- `F/phase2/summary.json` 的 35 例共 70 次进程启动、73 个步骤，用时 147 秒。等待和命中各 **0 次模型 HTTP 请求**。创建阶段 7 次均来自 `coexist` 设置独立循环和目标，主动查询阶段 `query` 有 5 次。该例真实等待 60 秒，手动直读和后台命中所见快照一致。二期 HTTP 入口先记序号再解析，阶段切换等待标题等辅助任务完成、连接排空。计量单测覆盖畸形、截断和延迟请求。
- 主账户 49 次自动读取准入、3 次手动直读，服务实际收到 51 个业务请求和 274 个协议请求。差的一次是 `read-claimed` 在领取后、请求发出前退出。第二账户另外收到 1 个业务请求和 4 个协议请求。发送准入 16 次，接收端收到 15 次，`send-claimed` 领取后进程退出，结果保持未知。接收次数不等于成功回执数。
- `hour` 按文件时钟模拟一小时，12 次读取、48 次协议交互，任务库及伴随文件增长 811,640 字节。全矩阵各例增长之和为 4,288,920 字节。步骤耗时从发布输入算至获取结果，含重启、故障和屏障，p50 为 232 毫秒，p95 为 1,512 毫秒，最大为 10,171 毫秒。不同场景的聚合耗时不能当作单次工具延迟。
- 逐例核对跨截止、交接往返、候选作废、重新观察、原目标及循环、双账户、双进程接管和回退。`F/replay.log` 与汇总逐字段相同。普通与 `-O` 两次独立副本各拒绝 30 种篡改，317 份原件摘要不变。`F/invalidate.log` 再次单独确认了 `candidate was not discarded`。摘要只能发现未经同步重封的改动，无法证明恶意重写者没有同时更改所有证据。

### 回归与界面

`F/checks.tsv` 中仓库契约、历史及其 4 项单测、能力接线检查均通过。MCP 目录 93 项通过，耗时 18 秒。另跑一期 53 项、二期 28 项的普通与 Python `-O` 模式和项目作用域 1 项，均通过。各组有重叠。额外尝试过全目录 `-O`，旧版 PID 身份测试在基点也会失败，该组合不计为通过。`task-10/bdcb713fb6-final/shelltest.log` 记录宿主测试 154 通过、2 忽略。

`F/shell/` 的双端实服测试耗时 318 秒。Web 和 Linux NSH 通过 25 例，覆盖 1440×900、390×844、768×1024、1280×720，含 Gateway 和 IPC。独立复核 124 张截图尺寸、操作记录及模型入口，17 次读取与服务记录一致，4 次接收后结果未知，无重复投递。12 个撤销或完成的详情均隐藏了读取计划。没有模型请求。抽查 `web01/main/preview.png`、`native02/main/revoked.png` 和 `web02/unknown/background.png`，核对预览、停止与未知提示。辅助反例脚本移动后首次未找到历史目录，改用原目录重跑，`mutations2.log` 确认 12 份错误能力快照与 12 份旧终态计划全部被拒。

`R/results` 记录下列结果。除完整库的执行时间外，耗时含构建以及等待其他 Cargo 退出的时间，不能用来衡量应用性能。过滤数只适用于 Rust。表中所有命令均以 0 退出。

| 入口 | 通过 | 失败 | 忽略或跳过 | 过滤 | 耗时 |
|---|---:|---:|---:|---:|---:|
| Core 默认特性完整库 | 23,344 | 0 | 47 | 0 | 编译 855 秒，执行 328.28 秒 |
| Core QA 特性，仅委托 | 131 | 0 | 0 | 23,260 | 1,709 秒 |
| aleph-protocol 全包 | 499 | 0 | 2 | 0 | 68 秒 |
| 普通版 Gateway 委托和循环 | 2 | 0 | 0 | 0 | 4,173 秒 |
| QA 版 Gateway 委托 | 2 | 0 | 0 | 0 | 2,990 秒 |
| NSH Panel 全量 | 1,575 | 0 | 0 | — | 1,784 秒 |
| Web 宿主 | 59 | 0 | 0 | — | 0.55 秒 |
| Panel Rust | 33 | 0 | 0 | 0 | 1 秒 |

`R/panel.xml` 逐项核对 1,575 条，`R/check.log` 类型检查无错误，含等待共 2,490 秒。保留了 Rust 库测试 40 条警告和 NSH 导出项文档提示。初次调度全库和实服时输出目录重名，前者在创建目录时退出，未执行测试。改用独立 `R` 目录，待实服结束后重跑全部步骤。

### 工具链变更

`e67e083c2a` 锁定 Rust 1.101.0、NSH 0.11.0 并迁移本地平台补丁。最低 Rust 版本仍为 1.99。`c84d0778e4` 适配文件对话框与测试数据。旧版 15 个定向对照全过，新版最初有 7 个失败，`72675530b8` 和 `e54baa95c5` 修正退出前的草稿同步、宿主异步应答推进与输入法测试。升级阶段 Linux、Windows GNU 交叉检查和 WebAssembly 检查通过，见 `versions/`。查询工具链时曾触发 rustup 自动下载，未完成的本轮文件已移入本树 `versions/interrupted-rustup/`，未更改全局默认版本。

## 预算、成本和可见缺口

先冻结一小时内每秒一个失败起点、半开区间、首读立即进行、最多读 12 次。`F/rate.log` 重跑固定时钟脚本，Rust 调度回归独立检查。下表的延迟仅统计命中的持续失败。它衡量调度采样，未计服务耗时。

| 基础间隔 | 实读 | 持续失败命中 / 3600 | 持续 120 秒的失败命中 / 3600 | 命中后检出延迟 p95 |
|---|---:|---:|---:|---:|
| 60 秒 | 12 | 661 | 661 | 56 秒 |
| 300 秒 | 12 | 3301 | 1321 | 284 秒 |
| 600 秒 | 6 | 3001 | 601 | 569 秒 |

一分钟一读会在第 11 分钟用完预算。Core 按确认时剩余时长除以次数向上取整，至少 60 秒。连续断线时，五分钟基础间隔配 10、15、30 分钟退避上限分别读 6、5、3 次。本期选 15 分钟与基础间隔的较大值，遵守更晚的 `retry_at`。暂停不补充预算，恢复时要重新确认。到达截止点后禁止新准入，已派发的结果可单独结算。停机错过计划会留下观察缺口，不能推断缺口内一直正常。

`git diff --numstat 2963171fd6 bdcb713fb6` 按文件分组，明细在 `F/numstat.tsv`。先分出 vendor、Markdown，再将 QA、tests、协议夹具、脚本测试和独立测试文件归为验证。其余 Rust、TS、TSX 和 Shell 归产品，含内联测试。未将新增功能当成等功能压缩，也没有据此或按模型请求数推算百倍提速。

| 分组 | 文件数 | 新增行 | 删除行 |
|---|---:|---:|---:|
| 产品与脚本 | 67 | 7,642 | 97 |
| 验证 | 29 | 10,250 | 44 |
| 文档 | 12 | 375 | 13 |
| 清单与配置 | 11 | 62 | 55 |
| 随 NSH 升级的 vendor 目录 | 118 | 57,597 | 4,396 |

## 代码图谱和定位

在工作树用 Graphify 0.9.129 执行 `graphify extract "$PWD" --out "$PWD" --code-only --max-workers 2`，对只读 Pi 参考源用同参数另存至 `graphify-out/pi/`。最终刷新 Aleph 复用 6,740 个文件、重提取 27 个，Pi 复用 5,107 个，分别用时 181 秒、54 秒。未分类跳过各 1,168、90 个，敏感文件跳过各 5、1 个。增量复用不能消除初次提取时的缺口，Aleph 的 `PermGuide.swift` 与 Pi 的四个测试文件存在语法解析警告，初次各有 364、570 个代码文件未得到符号。见 `F/graph.log`、`F/*-graph.log` 和证据根下初次两份图谱日志。授权、观察、回执、界面及验证入口均回到[子系统路由](../../reference/SUBSYSTEM_ROUTING.md)指向的源码复核。

## 审查发现与回归

逐项实施、独立审查、修复复审的本机记录在 `.superpowers/sdd/2026-12-23-agent-tool-phase-02/`。`progress.md` 记录实施裁决，`task-11-code-review.md` 与 `task-11-fix1-review.md` 覆盖全分支审查及复审。以下列出会改变实际结果的发现。

| 复现 | 修复与证据 |
|---|---|
| 回拨后可能早于服务指定的 300,000 毫秒再次读取 | 两种暂停路径从 60,010 校正到 300,000，保留预算和退避。见 `probe-t2/`。 |
| 同角色另一账户会使原来源退役，同名重建也可能误用旧授权 | 按来源与位置登记，复核实例、代际、程序摘要和原会话。取租约与派发都检查，身份失效拒绝。见 `task-3/`、`task-7/`。 |
| 数据库忙时误走重启恢复会丢最后一次有效观察，子进程继承锁描述符会延后接管 | 区分运行期重试与崩溃恢复，最后持有者显式解锁。继承实验立即接管从 0/50 到 50/50。见 `task-6/6a3c8b28e5/`。 |
| 目录刷新期间 Gateway 偶发无法启动 | 禁止夹具启动重试，限定同一连接等待目录并复验身份。空库失败从 9/60 到 0/60。见 `boot-original/`、`boot-fixed/`。 |
| 终态仍显示下一次读取，预览可能受无关进度干扰 | Core 仅投影有效等待计划，终态限定缺口结束时刻。Panel 按目标和权限变化刷新确认。修复前后记录见 `task-10/`。 |
| Agent 往返误报无权，后台工具可能绕过扩展策略，纯等待跨截止缺少缺口 | 全分支独审发现。增加交接版本解释、入队前钩子校验和从首次错过的计划起计的缺口。加入候选作废反例。旧证据重放 3 例失败，见 `task-11/fixes/`。 |
| 首轮全库 23,335 通过、3 失败、47 忽略，工具名称、描述与分派登记不一致 | 保留原计数和字节门槛，补齐分类与有条件注册。`task-11/fixes/red2.log` 7 败，首次修复仍有终态投影回归，`green2.log` 171 项聚焦通过。未将该次聚焦结果计为全库通过。 |

管理确认只接受本人、原连接和有效预览。模型工具只起草或在原会话查状态。`Store::attempts` 已用于详情读取，交付阶段与送达结果分开显示。后台进度不使控制版本失效，重复操作按操作号查回。交接冲突只能解释拒绝，不能放行。旧来源缺少实例证据时仍可依原权限手动查，不能继承自动读取授权。

## 交付与证据保留

产品验收完成时，本地 `main` 和 `origin/main` 都已指向 `38db37688912e8d04fdfbb97f6933db9fdcbb1da`，该提交不包含原起点。以私有对象目录执行 `git merge-tree --write-tree --name-only main bdcb713fb6` 预演，报告 87 个冲突路径，见 `F/merge-preview-product.log`。补齐文档后再预演 `main` 与 `c5c2e3d0a0`，冲突增至 90 个路径。新增三项是 `docs/reference/MCP_CAPABILITY.md`、研究文档与路线图，见 `F/merge-preview-final.log`。上述结果只适用于独立分支，未实测整合后的代码。保留分支和工作树，未合并、推送或部署。

清理仅涉及本次工作树。退出编译进程并复核摘要后，移除编译目录、私有缓存、虚拟交换盘和测试应用副本。`target/p2/` 实占由 197.09 GiB 降至 1.21 GiB，分区可用空间从 61.95 GiB 增至 257.78 GiB。`F/cleanup-*.json` 记录清单。22,432 个早期测试数据库及伴随文件按原相对路径打包为 `F/staged-sqlite.tar.zst`，逐文件比较通过。最终实服日志、截图、账本及图谱保留在本机。清理后一期重计和二期重放与原结果完全一致。重新运行实服或核对可执行文件时须先重建。

## 回退与限制

- 按[启停说明](../../reference/CAPABILITY_SETTINGS.md#单个-pr-委托的隔离开关)先在同库启用 `rollback`，停掉新建、恢复和后台准入，保留查询与撤销。恢复开关后需本人重新确认。直接移除入口不会撤销既存记录。保留数据库与配套调度锁，停机替换 Agent 时由可信启动方更新实例号。退役写入同时失去数据库与锁文件时只能保证本进程停止，锁记录不完整需人工核对。
- 后台读取遇工具执行钩子时暂停。启动时扩展管理器不可用需重启，钩子发布锁短暂竞争也可能显示无权并需手动恢复。时钟回拨与错过读取重叠时，缺口可能从较早的计划时刻起算。没有把这些情况当成可自动放宽授权的理由。
- 同步 SQLite、程序逐次摘要、长期操作记录的负载上限未测。有条件注册的模式有形状回归，现有无条件注册表字节计数未覆盖其大小。回包丢失后的待查操作号限当前 Shell 的同一主体，完整重启后需核对列表。未实测 macOS、Windows 桌面和真实模型效果、生产通知与费用。
- [基点仓库契约](https://github.com/rootazero/Aleph/actions/runs/51217652051)通过。[Security Audit](https://github.com/rootazero/Aleph/actions/runs/51217652215) 的语音 IPC 枚举、[Rust Doctor](https://github.com/rootazero/Aleph/actions/runs/51217652087) 的模块解析和 [Rust Core](https://github.com/rootazero/Aleph/actions/runs/51217652108) 的默认栈溢出、文档、格式、Loom 超时与 Windows 计数断言均已有失败。小栈对照在本机复现。未推送，分支未跑托管 CI。
- 三期需另定外部事件来源及权限、断线后的回放界限、可接受的观察缺口和回退轮询条件。本轮未实现订阅、跨领域关联或自动立项目标。
