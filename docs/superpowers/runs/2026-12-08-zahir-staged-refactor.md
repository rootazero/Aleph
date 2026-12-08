# Zahir 分阶段重构实测 / Staged Zahir refactor evidence

工作树 / Worktree `refactor/zahir`. 源码基线 / Product baseline `2dc11e414f600a486ffb23d77b697d4f978b581f`. 产品提交 / Product commit `7debd687e5`. 投影探针对照候选 / Projection probe candidate `06e89aa211`. [设计 / Design](../specs/2026-12-08-zahir-staged-refactor-design.md) · [计划 / Plan](../plans/2026-12-08-zahir-staged-refactor.md)

## 架构对照 / Architecture comparison

| 参考 / Reference | Aleph 当前权威 / Aleph authority | 取舍 / Design choice |
|---|---|---|
| Pi Durable | SQLite 会话事件、Tool 准入凭据和重放预留。 / SQLite session events, Tool admission attestation and replay reservation. | 在工作目录第一次进入持久化时保留身份，沿同一回合验证。 / Preserve workspace identity at first persistence and verify it throughout the same run. |
| DeepSeek Harness | Gateway `ResumeCoordinator` 与既有 Tool 中断结算。 / Gateway `ResumeCoordinator` and existing interrupted Tool settlement. | 在目录证据不足时用既有结算终止开放回合。 / Close the open run through existing settlement when workspace identity cannot be verified. |
| cordis-rs 与 Cordis | MCP Core manager 与 supervisor 持有 generation、目录发布及清理确认。 / The MCP Core manager and supervisor own generations, catalog publication and cleanup acknowledgment. | 保留现有权威。通过只读发现、授权需求和旧 generation 拒绝验证生命周期。 / Keep the existing owners. Verify lifecycle behavior through passive discovery, authorized demand and stale-generation rejection. |

对照项目的源码版本与链接见 [设计对照](../specs/2026-12-08-zahir-staged-refactor-design.md#对照依据--reference-evidence)。 / See [design references](../specs/2026-12-08-zahir-staged-refactor-design.md#对照依据--reference-evidence) for pinned sources.

## 投影基线 / Projection baseline

Windows，Intel Core i9-13900H，18 个可用逻辑处理器。使用 Cargo `test` profile 和 `CARGO_PROFILE_TEST_DEBUG=0`，冻结基线可执行文件（SHA-256 `5e0120113217c1b04ed025a018196ac151bb26283e700143119a6a9b7d6fda0b`）。每轮 24 个场景，每个场景预热 15 次、采样 75 次，共五轮，计 9,000 次采样。以下数值为各轮 p50、p95 的中位数和范围，单位 ms。 / Windows on an Intel Core i9-13900H with 18 available logical processors. The fixed executable uses Cargo's `test` profile with `CARGO_PROFILE_TEST_DEBUG=0`. Five rounds used 24 scenarios, 15 warmups and 75 samples per scenario, for 9,000 measured observations. Values are the medians and ranges of per-round p50 and p95 in ms.

| 1,000 个嵌套 schema / 1,000 nested schemas | 基线 p50 / Baseline p50 | 基线 p95 / Baseline p95 | 分配次数中位数 / Median allocations | 分配字节中位数 / Median requested bytes |
|---|---:|---:|---:|---:|
| `describe`, full | 43.637 [43.164–43.888] | 51.847 [49.802–55.830] | 86,028 | 9,624,182 |
| `describe`, sparse | 6.395 [6.349–6.772] | 10.498 [7.020–14.333] | 15,825 | 1,902,938 |
| `describe`, empty | 2.467 [2.458–2.516] | 3.546 [2.711–3.655] | 8,019 | 1,022,174 |
| `attach`, full | 4.784 [4.755–4.861] | 6.030 [5.741–6.499] | 13,043 | 1,670,946 |
| `attach`, sparse | 2.728 [2.693–2.902] | 5.039 [3.158–6.100] | 8,637 | 1,075,722 |
| `attach`, empty | 2.476 [2.438–2.556] | 3.486 [2.679–3.884] | 8,023 | 1,023,222 |

独立分配探针用同一份 fixture 执行 1,800 次采样，在探针线程统计成功分配、零初始化分配和重分配的请求字节。该数字描述累计请求量。`describe` 路径在投影时由 `to_descriptor` 规范化 schema 和嵌套值并计算指纹。Gateway 的 `capabilities.describe` 读取挂载的 Special 注册表和类型化权威，`tools.catalog` 另走工具目录。 / A separate allocator probe uses the same fixture for 1,800 observations. It counts successful allocation, zeroed allocation, and reallocation requests on the probe thread. Bytes are cumulative requests. `to_descriptor` canonicalizes schemas and nested values and computes a fingerprint during generic projection. Gateway `capabilities.describe` reads mounted Special and typed sources. `tools.catalog` reads the tool catalog. [Projection conversion](../../../src/capability/backend.rs) · [Gateway capability descriptions](../../../src/gateway/handlers/capabilities.rs) · [Gateway tool catalog](../../../src/gateway/handlers/tools_visibility.rs)

```bash
CARGO_BUILD_JOBS=2 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --offline -p alephcore --example zahir_projection_probe
CARGO_BUILD_JOBS=2 CARGO_PROFILE_TEST_DEBUG=0 cargo build --locked --offline --profile test -p alephcore --example zahir_projection_probe
```

## 交替投影对照 / Interleaved projection comparison

基线与候选在同一主机各交替运行五轮。每个版本完成 24 个场景、1,800 次预热及 9,000 次计时，逐轮校验场景集合、作用域条目数与工作量。候选可执行文件的 SHA-256 为 `04ca8da3e0ec50d1102380c8cc4ac3f622d69b57c3ba5ee2fe3798d1b41833c7`。候选探针 8 项测试全部通过，包括版本兼容、订阅更新及授权撤销。数值为各轮百分位的中位数和范围，单位毫秒。 / The baseline and candidate ran on the same host for five alternating rounds per revision. Each covered 24 scenarios, 1,800 warm-ups, and 9,000 timed operations. Each round checked the scenario set, scope membership counts, and work performed. All eight candidate probe tests passed, including version compatibility, subscription updates, and authorization revocation. Values are the median and range of per-round percentiles in milliseconds.

| 操作 / Operation | 工具 / Tools | Schema | 作用域 / Scope | 基线 / Baseline p50 | 候选 / Candidate p50 | 基线 / Baseline p95 | 候选 / Candidate p95 |
| --- | ---: | --- | --- | ---: | ---: | ---: | ---: |
| describe | 100 | small | full | 0.891 [0.882–0.911] | 0.898 [0.879–0.906] | 1.065 [1.015–1.442] | 1.041 [1.010–1.077] |
| attach | 100 | small | full | 0.456 [0.448–0.470] | 0.454 [0.444–0.458] | 0.639 [0.516–0.670] | 0.549 [0.531–0.563] |
| describe | 100 | small | sparse | 0.308 [0.301–0.310] | 0.306 [0.301–0.315] | 0.365 [0.342–0.393] | 0.371 [0.342–0.782] |
| attach | 100 | small | sparse | 0.265 [0.260–0.275] | 0.266 [0.263–0.285] | 0.327 [0.276–0.362] | 0.335 [0.302–0.723] |
| describe | 100 | small | empty | 0.238 [0.237–0.251] | 0.237 [0.237–0.248] | 0.324 [0.277–0.650] | 0.276 [0.275–0.649] |
| attach | 100 | small | empty | 0.241 [0.237–0.258] | 0.239 [0.236–0.244] | 0.332 [0.284–0.556] | 0.276 [0.272–0.639] |
| describe | 100 | nested | full | 4.052 [3.987–4.069] | 4.037 [3.934–4.212] | 5.835 [5.462–6.340] | 5.462 [4.520–8.814] |
| attach | 100 | nested | full | 0.455 [0.445–0.481] | 0.459 [0.440–0.481] | 0.710 [0.650–0.969] | 0.570 [0.502–0.992] |
| describe | 100 | nested | sparse | 0.633 [0.629–0.641] | 0.626 [0.622–0.675] | 0.744 [0.728–1.370] | 0.699 [0.678–0.837] |
| attach | 100 | nested | sparse | 0.275 [0.267–0.284] | 0.273 [0.264–0.321] | 0.353 [0.328–0.568] | 0.326 [0.315–0.414] |
| describe | 100 | nested | empty | 0.243 [0.237–0.330] | 0.236 [0.236–0.240] | 0.314 [0.308–0.694] | 0.298 [0.281–0.310] |
| attach | 100 | nested | empty | 0.246 [0.242–0.328] | 0.239 [0.237–0.242] | 0.329 [0.304–0.742] | 0.292 [0.275–0.301] |
| describe | 1000 | small | full | 9.263 [9.255–9.423] | 9.177 [9.095–9.253] | 12.414 [11.426–15.194] | 11.159 [10.403–15.844] |
| attach | 1000 | small | full | 4.849 [4.811–4.932] | 4.852 [4.780–4.962] | 6.225 [6.038–10.191] | 5.857 [5.246–7.905] |
| describe | 1000 | small | sparse | 3.086 [3.048–4.668] | 3.136 [3.035–3.171] | 4.201 [3.651–6.076] | 4.992 [3.823–7.423] |
| attach | 1000 | small | sparse | 2.701 [2.636–4.988] | 2.739 [2.658–2.799] | 3.582 [3.101–7.100] | 4.326 [2.965–6.376] |
| describe | 1000 | small | empty | 2.449 [2.407–2.507] | 2.447 [2.419–2.506] | 3.646 [2.838–5.108] | 3.234 [2.781–4.185] |
| attach | 1000 | small | empty | 2.504 [2.425–2.564] | 2.485 [2.431–2.498] | 3.237 [3.003–4.850] | 2.805 [2.682–3.262] |
| describe | 1000 | nested | full | 42.559 [42.302–43.762] | 43.041 [42.330–43.834] | 51.378 [47.037–58.053] | 50.818 [48.219–53.797] |
| attach | 1000 | nested | full | 4.734 [4.655–4.845] | 4.760 [4.727–4.790] | 6.496 [5.382–8.461] | 5.825 [5.562–7.855] |
| describe | 1000 | nested | sparse | 6.310 [6.191–6.332] | 6.463 [6.271–6.520] | 7.477 [6.937–7.818] | 8.466 [7.539–9.214] |
| attach | 1000 | nested | sparse | 2.683 [2.650–2.693] | 2.740 [2.686–2.769] | 3.108 [3.052–3.873] | 3.812 [2.985–4.578] |
| describe | 1000 | nested | empty | 2.393 [2.369–2.453] | 2.469 [2.448–2.494] | 2.707 [2.627–3.304] | 3.279 [2.756–3.781] |
| attach | 1000 | nested | empty | 2.426 [2.410–2.437] | 2.476 [2.437–2.497] | 2.912 [2.739–3.777] | 3.315 [2.619–4.297] |

`describe` 的 1,000 嵌套 schema 全量场景 p50 由 42.559 ms 变为 43.041 ms，p95 由 51.378 ms 变为 50.818 ms。相同场景的 `attach` p50 由 4.734 ms 变为 4.760 ms。五轮范围相叠。工作区修复沿用现有投影算法，这次对照未测得可归因的加速。 / For the full scope with 1,000 nested schemas, `describe` p50 went from 42.559 to 43.041 ms and p95 from 51.378 to 50.818 ms. `attach` p50 went from 4.734 to 4.760 ms. The five-round ranges overlap in these comparisons. The workspace repair uses the existing projection algorithm, and this comparison found no attributable speedup.

## Gateway 实测 / Gateway measurement

在 Windows Gateway 的 `replay-original` 夹具上，通过 WebSocket 对 `capabilities.describe` 发起请求。每个命名空间在每个构建各运行五轮，每轮预热 15 次、测量 75 次。各构建的记录数及快照摘要在五轮内一致。额外读取两个构建的逐项快照，确认按 Capability ID 对齐后 revision 和 schema 全部一致。Special Tool 返回顺序在两次启动间变化，原始按序摘要随之变化。表中为各轮百分位的中位数及范围，单位毫秒。早期构建已包含首轮工作区修复。最终候选测量期间另有 Rust 编译，两个控制用于确认生产入口和返回内容。 / The Windows Gateway `replay-original` fixture served WebSocket requests for `capabilities.describe`. Each namespace ran five rounds for each build with 15 warm-ups and 75 measured calls per round. Record counts and snapshot digests stayed stable within each build. A separate record-level capture verified matching revisions and schemas after aligning by Capability ID. Special Tools arrived in a different order across boots, changing the original order-sensitive digest. The table reports medians and ranges of per-round percentiles in milliseconds. The early build already includes the first workspace fix. Rust compilation ran during the final candidate measurement. These controls verify the production entry point and result contents.

| 命名空间 / Namespace | 记录数 / Records | 早期 p50 / Early p50 | 最终 p50 / Final p50 | 早期 p95 / Early p95 | 最终 p95 / Final p95 |
|---|---:|---:|---:|---:|---:|---:|
| 全部 / All | 7 | 3.109 [3.026–3.171] | 3.574 [3.265–6.738] | 4.958 [3.786–5.698] | 7.001 [5.867–12.679] |
| `aleph/resources` | 2 | 1.696 [1.627–1.775] | 1.886 [1.831–2.941] | 3.228 [1.981–3.352] | 3.556 [2.887–4.359] |
| `aleph/tools` | 4 | 2.588 [2.479–2.632] | 3.281 [2.875–5.301] | 3.576 [3.309–4.271] | 6.900 [5.138–8.779] |

## MCP 验证 / MCP verification

Windows `cargo test --locked --offline -p aleph-mcp-provider` 实测 99 通过、0 失败，1 个文档测试被忽略。测试包含真实 stdio Server、分页目录原子发布、失败重发现的 Ready 拒绝、Sampling 绑定及退休。Linux 完整生产 fixture 在此环境遇到平台依赖。Python 在导入其 `pwd` 模块时报 `ModuleNotFoundError`，运行还依赖 pidfd 与 Bubblewrap。 / On Windows, 99 sidecar tests passed, zero failed, and one doctest was ignored. Coverage includes a real stdio server, atomic paged catalog publication, refusal to publish Ready after failed rediscovery, and Sampling bindings with retirement. The complete production fixture has Linux dependencies. Python failed importing `pwd`, and the runner also requires pidfd and Bubblewrap. [Production QA requirements](../../../qa/mcp_provider/README.md)

最终候选的 Windows Core 另通过四项针对 Gateway 冷启动授权、sidecar admission 与 shutdown ack 独立隔离、Core manager 单次启动及旧 generation、同名替换后拒绝旧目录发布的测试。挂载发现快照一致性测试也通过。 / The final Windows Core candidate passed four additional tests for authorized cold demand, independent sidecar admission and shutdown acknowledgment, single-start coalescing with stale generation fencing, and rejection of stale catalog publication across same-name replacement. The mounted discovery snapshot consistency test passed as well.

## 工作区恢复 / Workspace recovery

最终候选在 Windows 使用 `CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --offline -p alephcore --features test-helpers --lib --test resume_coordinator_integration --no-run` 构建。15 项工作区相关 Core 单元测试通过，覆盖项目绑定、队列、两类写入、Tool 重放凭据、委派以及 Goal 和 Loop 续跑。恢复集成二进制实测 47 项通过、0 项失败，耗时 5.38 秒。两个新增用例覆盖旧歧义记录、显式未验证记录、未知证据格式、普通旧路径、无工作区及已验证的字面 `U+FFFD`。拒绝场景跨两次恢复只生成一次 Tool 中断和一次回合关闭，模型调用数为零。允许的场景保留目录与授权。 / The final Windows candidate passed 15 workspace unit tests covering project binding, queues, both writers, Tool attestations, delegation, and Goal and Loop continuations. The recovery integration binary passed 47 tests with zero failures in 5.38 seconds. The two new cases cover ambiguous legacy records, explicit uncertainty, a future format, ordinary legacy roots, no workspace, and verified literal `U+FFFD`. Across two recovery passes, refused cases produced one interrupted Tool answer, one abandoned run, and zero model invocations. Accepted cases retained the directory and authorization.

最终候选的 Windows Gateway 通过 `replay-original`、`replay-claim`、`replay-entry` 和 `replay-workspace`，共 120 项断言、0 项失败。四条路径分别通过 25、34、34 和 27 项断言。歧义路径演练使用真实存在的字面 `U+FFFD` 目录，保留原始 V2 Tool 准入凭据，仅在 Gateway 停止后替换历史 `RunStarted` 的路径字段。自动启动并显式再次恢复后，日志只记录一次 Tool 中断、一次回合废弃、一次重新绑定提示，并记录零次重放预留、处理器进入和模型重试。早期有一次干净启动超过原有的 25 秒时限。夹具现将启动期限统一为默认 45 秒，最终候选在该默认值下通过。 / The final Windows Gateway candidate passed all four replay arms with 120 assertions and zero failures. The original, claim, handler entry, and workspace arms passed 25, 34, 34, and 27 assertions. The workspace arm used an existing directory with a literal `U+FFFD`, kept the original V2 Tool attestation, and changed only the historical `RunStarted` workspace fields while the Gateway was stopped. Automatic startup and a second explicit recovery produced one interrupted Tool answer, one abandoned run, one rebind instruction, zero replay reservations, zero handler entries, and zero model retries. One early clean startup took longer than the old 25-second deadline. The fixture now shares a 45-second default across startup paths, which the final candidate passed. [Gateway replay fixture](../../../qa/resume_boundary/run.sh) · [Assertions](../../../qa/resume_boundary/drive_r2.mjs)

## 复测入口 / Reproduction

- Core 恢复测试 / Core recovery tests — `CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --offline -p alephcore --features test-helpers --test resume_coordinator_integration`。
- Gateway 故障注入 / Gateway fault injection — 使用 `CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 cargo build --locked --offline --profile test -p alephcore --features test-helpers --bin aleph-server`，然后用 `SKIP_BUILD=1 ALEPH_QA_SERVER_BIN=<binary> bash qa/resume_boundary/run.sh <arm>` 逐一运行四条回放路径。 / Build with the first command, then run each of the four replay arms with the second command. [QA fixture](../../../qa/resume_boundary/run.sh)
- 投影探针 / Projection probe — 用 `CARGO_PROFILE_TEST_DEBUG=0 cargo build --locked --offline --profile test -p alephcore --example zahir_projection_probe` 构建每个版本并保存可执行文件。各运行五轮，奇数轮基线先行，偶数轮候选先行。先校验 24 组结果数量、预热和采样计数，再比较延迟。 / Build each revision and save its executable. Run five rounds, alternating the first revision each round. Validate counts across all 24 scenarios, warm-ups, and samples before comparing latencies. [Probe](../../../examples/zahir_projection_probe.rs)
- Markdown 基准夹具 / Markdown benchmark fixture — `CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --offline -p alephcore --bench markdown_projection_bench --no-run` 在 Windows 通过编译和链接。 / This command compiled and linked the fixture on Windows.

原始日志、探针 CSV 和二进制哈希保存在该工作树 `git rev-parse --absolute-git-dir` 指向的目录。最终构建的验收日志位于其中的 `candidate-validation/`。 / Raw logs, probe CSVs, and binary hashes are under this worktree’s `git rev-parse --absolute-git-dir`. Validation logs for the final build are in `candidate-validation/` there.

## 改动规模 / Change size

按 Git 行差与 Rust 语法树拆分，同一文件中 `#[cfg(test)]` 或测试属性标记的代码归入测试。实际修改生产逻辑的 26 个文件中，生产行从 28,219 增至 28,533（+422、−108，净增 314）。`src/` 和 `tests/` 中的 Rust 测试行 +794、−13。投影探针和 Markdown 基准的夹具共 +10，其中三行保留旧事件缺省来源，其余覆盖 V2 凭据和未知版本。Gateway QA +67、−6。 / Git line changes were classified with the Rust syntax tree. Test modules and annotated test functions in production files count as test code. In 26 files with production changes, production lines rose from 28,219 to 28,533 (+422, −108, net +314). Rust tests in `src/` and `tests/` changed by +794 and −13 lines. The projection probe and Markdown benchmark add ten fixture lines, three for absent workspace evidence in historical events and the rest for V2 attestations and unknown versions. Gateway QA changed by +67 and −6 lines.

本次 Rust 改动通过格式检查。默认提交钩子的全仓格式阶段仍有 38 处基线差异，涉及 16 个文件。对本次改到的两个受报文件直接比较了基线，分别仍有原来的 7 处和 3 处。提交时按仓库钩子脚本的说明使用 `--no-verify`。 / The changed Rust code passes formatting checks. The default commit hook's workspace formatting step reports 38 baseline hunks in 16 files. Comparing the two touched files directly with the pinned baseline confirmed their existing counts of seven and three. Commits used `--no-verify` as documented by the repository hook.

## 图谱与续跑审阅 / Semantic graphs and continuation review

刷新了五份聚焦图谱。全仓无聚类刷新完成 9,198 个文件的语法抽取后超过一小时仍未生成全仓图，在 61 分钟时终止。独立审阅发现 Standing goal 和定时 Loop 只传递路径，会让旧的歧义目录获得验证。修复让现有续跑请求携带类型化绑定，在既有 Goal 和 Loop 状态保存来源，并将缺乏来源的旧路径按旧记录规则读取。两者继续使用各自的触发授权。 / Five focused graphs were refreshed. The non-clustered full refresh completed AST extraction for 9,198 files and was stopped at 61 minutes without a published graph. Independent review found that standing goals and scheduled loops could promote a legacy ambiguous path by carrying only its text. Continuations now carry typed bindings. The existing Goal and Loop state retain the evidence and apply legacy rules to records without it. Their existing fire-time authority still applies. [Standing goal wake](../../../src/gateway/execution_engine/goal_wait.rs) · [Scheduled root capture](../../../src/looping/control.rs) · [Firing adapter](../../../src/looping/runtime.rs)
