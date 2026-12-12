# Shell 受控交互与本机授权验证 / Shell interaction and native consent verification

基线为 `3bd72ddd2b`。隔离分支为 `codex/shell-native-auth`。参见[设计](../specs/2026-12-12-shell-native-auth-design.md)和[计划](../plans/2026-12-12-shell-native-auth.md)。

The baseline is `3bd72ddd2b`. The integration branch is `codex/shell-native-auth`. These checks distinguish host probes, isolated component tests and Gateway execution.

## 可用性 / Availability

| 操作 / Operation | 限制与证据 / Limits and evidence |
|---|---|
| 托管作业 / Managed jobs | 继续使用 `bash`、`yield_ms`、进程登记表和游标。默认隐私策略可能扣留增量输出直到进程结束。The default privacy policy can withhold incremental output until exit. |
| 受控输入 / Controlled input | 原有 Linux JSONL 继续使用。新增 macOS 和 Linux 的 `git_object_type`，要求符合条件的个人配对 Panel、文件会话存储和工作区根目录里的真实 `.git` 目录。答复仅接受当前题号及完整对象 ID。No arbitrary PTY. Git accepts a current prompt ID and a full object ID. The existing Linux JSONL route remains separate. |
| 权限 / Authority | 保留 Global → Agent → Channel 合并及档位限制。每次提交均检查原始权限、本轮权限和实时权限。通道覆盖、项目覆盖、手动档位、恢复和无人值守请求不发布新入口。A native prompt cannot override a Core denial. The paired route excludes overlays and unattended or resumed runs. |
| 安装、登录和解锁 / Install, login and unlock | 默认宿主没有可信的本机执行器。Core 只在宿主能证明目标和操作员时发布动作。受控测试宿主验证状态流转，不代表实机授权通过。The bundled host registers no executor. No real elevation, package installation, account login or key unlock was exercised. |
| Windows | 普通作业沿用 PowerShell 路径。SSH Session 0 的隔离 Git 在启动时返回 `0xC0000142`。最小 USER32 对照也复现，Kernel32 对照退出 0。未放宽 AppContainer，Windows 不发布 Git 输入。Git dialogue remains unavailable on Windows. The Session 0 observation does not establish behavior in an interactive desktop. |

## 参考实现 / Reference comparison

| 代码 / Source | 取舍 / Decision |
|---|---|
| Codex `3ce49efb21`, `codex-rs/core/src/unified_exec/process_manager.rs` | 复用 Aleph 进程身份、限额和生命周期，串行处理一项交互。Reuse the process registry and serialize writes. A committed input with a lost reply is never replayed automatically. |
| cc-safety-net `deaf9af305`, `src/gate/pipeline.ts` | 在工具参数进入历史和审批前隐藏受保护字段，在执行前校验完整视图。Protect sensitive arguments before publication and require a bounded complete admission view. Pattern recognition cannot prove arbitrary scripts safe. |
| clawshell `bf285bdf63`, `src/translate.rs` | 保留跨块扣留策略。Git 只发布固定结果，授权使用独立状态结构。Preserve cross-chunk withholding. Git returns fixed result types and consent returns typed statuses. |

## 对照 / Controls

- 审批审计原测试读取同一全局流中的其他审批。基线并发复跑 10 次中 4 次失败。加入无关首行后，旧断言稳定失败。按唯一指令和事件类型取证后再验证操作者。候选 10 次并发、1 次串行，每次 73 项通过。The actor assertion now runs only after selecting the relevant event. No production audit filter was changed.
- 真实 macOS `gh 2.106.0` 在空环境和隔离目录中都返回文本退出码 1、JSON 退出码 0 及空主机表。成功退出不能证明登录。The private verifier checks account, host, active state, scopes, expiry and keyring source.
- macOS 临时包经 `pkgutil` 确认为未签名。替换载荷、脚本或依赖，产品标识和版本不变，完整包摘要均改变。No trust or installation result follows from matching names and versions. The probe only builds and inspects temporary packages.
- 当前沙箱协议为 5。握手在配置前拒绝 3、4。Core 先固定仓库和工作区，审批后 Provider 核验同一目录，再传给隔离进程。Core 持有唯一写端，先用全零对象 ID 确认真正的 Git 已响应。Protocol 5 binds both workspace and repository. An unrelated child cannot keep the writer open. The first prompt requires a real Git response.

## 命令预览 / Command preview

[测量程序](2026-12-12-shell-native-auth/compare_summary.py)在同一优化后的 Rust 进程中调用基线与新函数。先断言输出一致，交替顺序，预热 5 轮，计量 30 轮。P95 取排序后第 29 个值。短参数每轮 10,000 次，长参数每轮 16 次。[原始样本](2026-12-12-shell-native-auth/preview.csv)包含预热。This measures only preview construction. The 4 MiB case is rejected at execution admission. It measures neither the policy scan nor Gateway latency.

| 参数 / Argument | 旧 p50 / p95 (ns) | 新 p50 / p95 (ns) | 容量 / Capacity (bytes) |
|---|---:|---:|---:|
| 16 B | 49 / 57 | 23.5 / 29 | 40 → 24 |
| 4 MiB | 140631 / 183487 | 11586.5 / 19932 | 4194312 → 524288 |

## 策略扫描 / Policy evaluation

[脚本](2026-12-12-shell-native-auth/compare_policy.py)提取两版实际策略代码，在一个优化构建中比较输出和耗时。候选为 `053495cc74`。每组预热 5 轮，计时 30 轮，短输入每轮 100 次，长输入 2 次。编译同时进行，结果仅描述这次观测。[Samples](2026-12-12-shell-native-auth/policy.csv) include warmups. These figures measure policy evaluation under concurrent build load. They exclude process startup.

| 输入 / Input | 旧 p50 / p95 (ns) | 新 p50 / p95 (ns) |
|---|---:|---:|
| `git status --short` | 1077 / 3430 | 1091 / 3785 |
| 含密码选项示例的帮助文本 / Literal password option in help | 1687 / 1840 | 4026 / 9521 |
| 16 KiB | 446135 / 1235438 | 445959 / 1254917 |

帮助文本需要进一步判断参数是否为字面输出，实测中位数增长约 139%。The help case now distinguishes literal text from arguments that convey credentials. Its median increased by about 139%.

## Gateway 实测 / Gateway measurements

同机 macOS arm64，Rust 1.99.1，基线 `3bd72ddd2b` 和候选 `e96105d0e8` 使用 Cargo dev 构建。两个隔离 Gateway 交替先后顺序。每种工作负载、模式和版本预热 5 次，计入 30 次。共 280 个作业，含 40 个预热。测试使用本机合成模型，保留真实 Gateway、Shell 和 Provider。编译同时进行。未跑发布构建性能。Both sides use the same dev profile with a local synthetic model. Compilation overlapped measurement. Each entry is p50 / p95 in milliseconds. No human approval time enters these trials.

| 模式和负载 / Mode and workload | 启动确认 / Launch | 首次输出 / First output | 游标读取 / Read |
|---|---:|---:|---:|
| 默认短命令 / Default short | 31.33 / 54.11 → 30.17 / 59.85 | 168.51 / 261.96 → 172.06 / 229.62 | 23.88 / 44.91 → 24.18 / 33.17 |
| 默认分段 / Default staged | 31.43 / 59.21 → 33.11 / 62.23 | 174.82 / 216.23 → 160.96 / 312.86 | 25.88 / 41.57 → 25.58 / 46.11 |
| 流式短命令 / Streaming short | 38.16 / 62.17 → 34.76 / 52.31 | 84.82 / 151.08 → 93.83 / 151.83 | 26.71 / 40.61 → 29.12 / 43.60 |
| 流式分段 / Streaming staged | 41.67 / 69.53 → 35.74 / 65.55 | 99.82 / 174.25 → 95.07 / 162.73 | 29.92 / 41.96 → 29.43 / 43.60 |

[默认](2026-12-12-shell-native-auth/default.json)和[流式](2026-12-12-shell-native-auth/streaming.json)的冷启动各只有一次，分别为 498.37 → 393.70 ms 和 394.22 → 325.50 ms。流式对照只在隔离测试配置里关闭个人信息检测。Cold start has one observation per build and mode. Streaming disables PII filtering only in the isolated synthetic fixture. The default staged first-output p95 rose from 216.23 to 312.86 ms. Do not infer a general speedup.

同一 Git 子进程先完成五类查询，再计时 30 次。计时范围从测试模型发出工具调用到收到该调用的结果，包含 Gateway 往返。基线未发现入口。[首轮](2026-12-12-shell-native-auth/live5-gateway.json)重连时超时，[第二轮](2026-12-12-shell-native-auth/live5-gateway2.json)完整通过，p50 / p95 为 173.14 / 252.63 ms。[第三轮](2026-12-12-shell-native-auth/live5-gateway3.json)限定读取最近 16 行历史并细分超时阶段，也通过，174.95 / 252.03 ms。首轮超时原因未证实。The measured round trip includes the Gateway and excludes user wait. Completed runs checked the same child PID, single-use EOF, repeated close, cross-session rejection, old prompts, disconnect cleanup, restart, unattended refusal and absence of the canary in tool results. The first reconnect timeout remains unexplained.

## 规模与边界 / Size and limits

[统计脚本](2026-12-12-shell-native-auth/count_lines.py)按 `3bd72ddd2b..4205afeacd` 变动路径比较物理行，含注释。生产 53240 → 57715（+4475），测试 42680 → 45113（+2433），QA 219 → 2447，构建与 CI 15827 → 15849。文档和证据在本收据加入前为 15015 → 15535。Production lines rose by 8.41% on the changed paths. Test paths and inline Rust tests are counted separately. Neither 100× speed nor half-size was demonstrated.

## IPC 5 复验 / IPC 5 rerun

锁中毒修复后的候选 `d3cc60a493`，QA `4205afeacd`。沿用上面的 dev 构建和交替测量方法，独立于前一轮的另 280 个作业。数值为基线 → 候选，单位毫秒，每格为 p50 / p95。 / Same dev build profile and interleaving as above, another 280 jobs including warmups. Each cell shows baseline → candidate in ms, p50 / p95.

| 模式 / Mode | 启动确认 / Launch | 首次输出 / First output | 游标读取 / Read |
|---|---:|---:|---:|
| 默认短命令 / Default short | 29.85 / 53.61 → 29.79 / 64.43 | 140.86 / 271.04 → 153.05 / 241.47 | 26.15 / 35.49 → 23.45 / 40.15 |
| 默认分段 / Default staged | 31.13 / 62.69 → 30.94 / 64.30 | 149.65 / 221.96 → 147.83 / 298.66 | 24.65 / 33.41 → 24.57 / 42.20 |
| 流式短命令 / Streaming short | 28.66 / 54.77 → 30.11 / 56.05 | 86.04 / 134.25 → 96.42 / 137.98 | 22.20 / 41.85 → 22.47 / 41.23 |
| 流式分段 / Streaming staged | 29.38 / 58.56 → 31.24 / 66.30 | 84.43 / 137.29 → 96.39 / 163.72 | 22.85 / 36.82 → 23.39 / 35.26 |

[默认](2026-12-12-shell-native-auth/default-final.json)与[流式](2026-12-12-shell-native-auth/streaming-final.json)冷启动单样本分别为 336.91 → 370.55 和 381.15 → 378.47。默认分段输出的 P95 和两项流式输出的中位数均增加。 / Cold start has one sample per mode and build. Default staged first-output P95 and both streaming first-output medians increased.

- [早期产物](2026-12-12-shell-native-auth/end5-gateway.json)在跨会话拒绝后等待结果超时。[复测](2026-12-12-shell-native-auth/end5-gateway2.json)通过。增加探针阶段分类，未复现根因。[锁修复后](2026-12-12-shell-native-auth/checked5-gateway.json)同一进程 30 次，170.59 / 290.25 毫秒。 / The earlier timeout was not explained by the successful rerun. The final Gateway sample completed on one Git PID and checked revocation boundaries without replaying a failed action.
- Core `b82ef3b57b` 用 16 MiB 测试线程栈定向通过 615 项，另 1 项 macOS Seatbelt 真实隔离测试单跑通过。退役锁中毒另有独立源码探针 2 通过 1 失败 → 3 通过。 / The targeted Core suite predates the last poison fix. Its failing path was reproduced and independently retested against extracted source. Python QA passed 38 cases. Shared desktop tests passed 9.
- macOS Provider 与 IPC 172 项通过。Debian 167 项通过，含另跑的两个隔离测试。原有 JSONL 在 SSH 缺少委托时拒绝启动，在 systemd 委托组内同一 jq 进程收取 46 字节、返回 3 条、EOF 后退出 0 并回收。 / Provider-level results only on Debian. The Linux Core was not exercised. No interactive Windows Git success was observed.
- Panel 698 / 704。内存、会话选项及两项菜单测试在原始检出定向复跑同样失败，另两项详情页与 Canvas 超时在两边定向复跑都通过。新增授权控件 4 项和样式检查 4 项通过。 / Four failures reproduced on baseline. Two timed-out cases passed isolated reruns on both revisions. The full Panel suite remains red.
- 后续[本机登记设计](../specs/2026-12-13-shell-local-operator-design.md)和[计划](../plans/2026-12-13-shell-local-operator.md)单列验收。 / Enrollment and trusted native execution require separate evidence.
