# Browser Provider 整库与真实授权 / Library and real viewer authorization

2026-12-12 · [交接 / Handoff](../plans/2026-12-12-browser-provider-verification-handoff.md) · [设计 / Design](../specs/2026-12-12-browser-provider-verification-design.md) · [计划 / Plan](../plans/2026-12-12-browser-provider-verification.md)

## 范围 / Scope

基线 `3bd72ddd2bbb1a84bc7f47ab32f2ac0ab5e7f110`。本地分支 `codex/browser-provider-verification`。Rust Core 继续控制授权和代次，Gateway 持有 Browser Provider Capability 租约，Provider 执行浏览器操作。未修改凭据、线协议和授权策略。图谱刷新覆盖 Provider、Core browser 和 Gateway browser_provider，分别得到 3191、2884、286 个节点。

Rust Core retains authority over grants and generations. Gateway leases the Browser Provider Capability. The provider executes browser operations. Credentials, wire protocol and policy are unchanged. Graphify refreshed the provider, Core browser and Gateway browser_provider trees at the base above. All commits are local.

## Provider

| 串行库测试 / Serial library | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 秒 / Seconds | Exit |
|---|---:|---:|---:|---:|---:|
| macOS arm64 基线 / Base | 950 | 8 | 5 | 44.65 | 101 |
| macOS arm64 候选 / Candidate | 964 | 0 | 5 | 48.29 | 0 |
| macOS 审阅后执行 CI 步骤 / Local CI step after review | 964 | 0 | 5 | 48.44 | 0 |
| Debian-test x64 候选 / Candidate | 961 | 0 | 5 | 61.39 | 0 |
| Windows-test x64 MSVC 候选 / Candidate | 940 | 0 | 5 | 72.91 | 0 |

[逐名差异 / Name comparison](2026-12-12-browser-provider-verification/provider.json) · [对照与筛选 / Controls](2026-12-12-browser-provider-verification/controls.json)。macOS 保留全部 963 个原名称和 5 条忽略原因，新增 6 项。八项逐名重跑各命中一项，均从 101 变为 0。平台编译条件不同。单次整库时间仅描述本次运行。

macOS retained all 963 names and five ignore reasons and added six cases. Each of the eight exact runs selected one test and changed from exit 101 to 0. Platform filters differ. Single suite timings describe these runs only.

- `48dcd79943` 加入 macOS 崩溃报告开关与 CLI 隔离拒绝。参数测试现覆盖有冲突的用户参数和最终平台开关。隔离 Chrome 实测临时 profile 和随机调试端口生效。 / The argv contract includes conflicting operator arguments and the platform-specific switches. Disposable Chrome used the managed profile and ephemeral port.
- 原四条 CLI 正例在解析前被拒。两条 Manager 失败分别表现为缺关闭标记、缺 URL。macOS 仅为测试实例注入原始进程输出，沿用会话锁、错误分类和重试。成功时先在活进程上执行关闭再回收，扫描写入两条 URL。拒绝时仍回收并清除无效跟踪。Linux 六条正例走原子进程夹具。 / Four positive CLI tests hit containment. The same refusal left Manager without a close marker or tab URLs. Test instances supply process output on macOS, preserving locking, classification and retry. The success path closes before reaping and records two URLs. The refusal path still reaps and drops invalid tracking. All six Linux positives used subprocess fixtures.
- [变异补丁 / Mutation patch](2026-12-12-browser-provider-verification/cli-negative.patch) 在一次隔离构建中改变拒绝、耗时、重连、截图目录及回收行为。八个指定测试均在预期断言处失败，恢复后通过。多处变异同时存在，不能据此把每次失败单独归因。 / Eight exact checks detected the combined mutations and passed after restoration. This is a sensitivity check, not an isolated estimate per mutation.
- `6d52966649` 将 Harness 预算改成全文计行。共享扫描器仍要求旧截断出现一次。只删除这项登记，保留另外两项、去重和每文件精确次数检查。 / The scanner still required the cutoff removed by full-file Harness accounting. The two remaining registrations, duplicate detection and exact per-file count checks remain.

[扫描器复验脚本](2026-12-12-browser-provider-verification/scanner.py)把历史截断写回隔离工作树。两个已编译的测试产物各自拒绝，恢复后都通过，[退出码](2026-12-12-browser-provider-verification/scanner.txt)为 101、101、0、0。Harness 独立预算 3/3。CLI 和 Manager 91/91，Chromium 参数组 11/11。Provider live 57 通过、1 忽略。默认忽略的五项在显式实机运行中全部通过，点选 1 项用时 1.08 秒，隔离 Chrome MCP 4 项用时 4.74 秒。MCP 缺少显式端口时拒绝启动，原始回复也须包含夹具页。

The historical cutoff failed in both compiled tests, then passed in both after restoration. The standalone Harness budget passed all three checks. CLI and Manager passed 91 cases and Chromium passed 11. Provider live passed 57 with one ignored. All five opt-in tests passed in separate real runs, one Chrome selection and four isolated MCP cases. These results are separate from the default totals. MCP refuses a missing explicit port and checks the fixture page in the raw reply.

## Core

| macOS 串行 / Serial | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 秒 / Seconds | Exit |
|---|---:|---:|---:|---:|---:|
| 整库基线 / Full base | 21713 | 71 | 40 | 1463.16 | 101 |
| 整库候选 / Full candidate | 21715 | 70 | 40 | 1490.31 | 101 |
| 浏览器组合基线 / Focus base | 163 | 0 | 0 | 4.45 | 0 |
| 浏览器组合候选 / Focus candidate | 164 | 0 | 0 | 4.49 | 0 |
| 候选双传输子集 / Transport subset | 13 | 0 | 0 | 0.21 | 0 |

[整库逐名与失败位置](2026-12-12-browser-provider-verification/core.json) · [浏览器组合](2026-12-12-browser-provider-verification/focus.json) · [组合外 12 项](2026-12-12-browser-provider-verification/beyond.json) · [比较脚本](2026-12-12-browser-provider-verification/compare.py)

基线按交接的 32 MiB 线程栈运行，在 `cron_manage_create_is_visible_to_rpc_with_its_creators_scope` 栈溢出，进程收到 SIGABRT。128 MiB 下该项单跑通过。表中两版 Core 整库均以 128 MiB 线程栈、单测试线程、不同的临时 ALEPH_HOME 运行各自的 libtest 产物。保留全部 21824 个基线名称、40 项忽略及原因。新增同资源控制状态隔离测试。仅共享扫描器转绿。70 项失败的名称和 panic 位置与基线相同，无新增失败。未修复这些既有失败。

The first 32 MiB base run aborted on stack overflow in the cron test above. Its 128 MiB exact rerun passed. Both full results use the respective libtest binaries, separate temporary homes, a 128 MiB stack and one test thread. All 21,824 names and all 40 ignores and reasons were retained. The new viewer isolation case passed. Only the scanner recovered. All 70 remaining failures match base names and panic sites. Neither full run was green.

组合筛选之外，10 个 `browser::` 与 2 个 `builtin_tools::browser_tools::` 失败在两版各用同一批 `--exact` 名称复测，均为 0 通过、12 失败。包括源码扫描找不到预期实现、路径和字段，截图错误格式及引用形状检查。历史产物复跑会读取当前工作树，基线初次整库日志为变更前的证据。独立复跑不扩大本轮修复范围。

Ten browser and two browser-tool failures outside the combined filters failed again in both exact-name batches. They include source discovery, paths, field inventories, screenshot error formatting and reference shape assertions. Source scans read the current checkout even with an older executable. The initial full base log provides the before-edit evidence. These cases remain open outside the agreed repair scope.

## 真实授权 / Live authorization

[无仪表 / Native](2026-12-12-browser-provider-verification/native.jsonl) · [内部代次 / Epochs](2026-12-12-browser-provider-verification/epochs.jsonl) · [仅诊断构建 / Diagnostic patch](2026-12-12-browser-provider-verification/epochs.patch)

macOS 实际启动 Gateway、独立 Provider 和 Chrome。回环夹具提供固定模型响应和动态测试页。会话执行真实工具，发布 `Pending`，配对所有者按当前 revision 批准 `Safe`。同一资源和 binding 使用四份独立授权，逐一执行 consume、exchange、AuthHello、AuthOk、Attach。每组负例以匹配的 Snapshot 和 State 包围正例窗口，从认证开始检查所有二进制消息。

Real macOS Gateway, Provider and Chrome processes used a local scripted model and changing loopback pages. A real tool turn published Pending and a paired owner approved Safe at the current revision. Four separate grants traversed the full HTTP and socket flow on one resource and binding. Matching snapshots and states bracketed each window. The reader rejects any binary on a control-only socket, including before Attach.

| 权限 / Permissions | 同期 Frames 序号 / Native positive seq | 诊断版 / Diagnostic seq | 各控制连接二进制数 / Binary per control |
|---|---|---|---:|
| HumanInput | 1–3 | 2–4 | 0 |
| Navigate | 4–6 | 5–7 | 0 |
| HumanInput + Navigate | 7–9 | 8–10 | 0 |

- 每个窗口至少三张 JPEG 可解码且像素变化。撤销 Frames 后流结束，旧 nonce、交换票据及最新轮换的 WS 密钥均被拒。 / Each window had at least three distinct decoded JPEGs. Revocation ended the stream. The original nonce, exchange ticket and latest rotated socket credential were refused.
- [审阅后去掉重试](2026-12-12-browser-provider-verification/stale.jsonl)，旧 Gateway 首次 `Take` 返回 `stale_control`，读回 0 而实际代次为 3。只更新 Provider 时，旧 Gateway 的 Snapshot 和 State 代次不同，检查器拒绝。Provider [撤销时递增代次](../../../crates/aleph-browser-provider/src/browser/live/control.rs)，[释放路径](../../../crates/aleph-browser-provider/src/viewers.rs)现在经一张仍存活的附件票据发布一次状态。[Gateway](../../../src/gateway/server/browser_provider_viewer.rs) 仅在 Provider 代次、文档代次、资源、绑定、连接与流一致时接受更新的控制代次，同步 Snapshot 与 State。画面与释放仍限原附件。 / Removing the retry exposed a stale first Take, expected 0 and actual 3. A provider-only change left the old Gateway snapshot behind its state. The provider now emits one shared state via a surviving attachment on release. Gateway propagates newer controller state only in the same generation, document, binding, resource, connection and stream. Frames and release stay ticket-bound.
- 人接管时 Agent 修改返回 `HumanHasControl`，CDP 读数保持 0。最后连接直接退出，未发送 `Cede`，同一操作后读数为 1。跨文档导航开始时旧流仍在出帧，随后结束。新授权首帧起仅出现新页标记。旧、新连接代次均为 1，WS generation 均为 1，流代次 1 → 2。独立诊断构建核对同一目标的 5 个旧附件、1 个新附件与操作回执，Provider generation 为 1，文档代次 3 → 6。 / During human control Agent mutation returned HumanHasControl and the page stayed at 0. Direct disconnect without Cede allowed the same operation to reach 1. Navigation ended an active stream. Only new-page pixels appeared from the first fresh frame. Both connection epochs and WS generations were 1. Stream epochs advanced from 1 to 2. Diagnostic receipts matched five old and one new attachment at provider generation 1 and document epochs 3 and 6.
- Chrome `Target.targetDestroyed` 和 Gateway `target_closed` 均匹配。公开工具对指定旧 ID 的切换返回 `Tab not found`。公开 `browser_evaluate` 只能对当前标签执行，诊断版用 [IPC 探针](../../../qa/browser_live/evaluate_probe.py) 复制兄弟目标的真实 Evaluate 请求，先指向已销毁的 ID，要求同代 Provider 明确报告 `completed`、`browser`、`selector_miss` 及对应 ID 的 `Tab not found`。随后原请求发往兄弟页，CDP 读数从 0 变为 1。 / Chrome and Gateway agreed on target closure. The public switch command refused the exact ID. Public Evaluate uses the active tab. Only the diagnostic run replays the same Evaluate on the existing IPC connection against the destroyed ID first, checks the exact typed and textual refusal, then forwards the original request. The sibling counter changes from 0 to 1.

### 证据的时序和边界 / Ordering and limitations

撤销授权的 RPC 先确认旧凭据失效，Provider 异步执行释放。收到三次释放后的控制状态，存活查看者才发送 Attach，要求回读代次 3，首次 Take 推进到 4。中间不重试 Take。若其他用户同时操作，或只等 RPC 应答就接管，仍可能得到 `stale_control`。保持现有并发检查和线协议。

A revocation RPC acknowledges credential invalidation. Provider lease cleanup is asynchronous. The survivor waits for a state covering three committed releases, reads back epoch 3, and takes control once at epoch 4. Concurrent changes or acting before the state arrives can still cause a stale-control refusal. Compare-and-set checks and the wire contract remain intact.

原生运行在同一导航回合核对工具开始、旧资源降级和断链。两个 WebSocket 的收包顺序可能颠倒，单靠它不能判断断链原因。诊断运行在 Provider 文档边界处记录被移除的存活票据和同机时间，要求该记录落在工具开始和断链之间。销毁时从 Chrome 目标事件移除的门闩读取最后的文档代次，在同一目标上依次要求旧附件组、旧流失效、新附件、销毁。诊断不进入产品。延迟状态、提前断链、跨代销毁、重复附件、无帧、陈旧首帧与控制连接收到二进制等负例由 [Python 测试](../../../qa/browser_live/test_provider_authorization.py) 检查。CI 在 Linux 运行检查器，三平台运行 Provider 整库。真实浏览器另跑。

Native observation ties tool start, demotion and disconnect to the same navigation. Delivery across two sockets can reorder. The diagnostic run identifies the active ticket removed at the Provider boundary and checks its same-host timestamp against tool start and disconnect. It reads the document epoch from the gate removed on target destruction. Old attachments, invalidation, new attachment and destruction must occur in order for the exact target. The patch is diagnostic only. CI runs the checker on Linux and the Provider library across three platforms. Real browser runs remain separate.

第一轮原生和诊断的导航工具开始至旧连接关闭分别为 10.861 ms、10.027 ms。诊断记录中，工具开始后 9300 µs 移除对应票据，再过 727 µs 观察到关闭。重新创建安装、资源与凭据后，[第二轮原生](2026-12-12-browser-provider-verification/repeat-native.jsonl)和[第二轮诊断](2026-12-12-browser-provider-verification/repeat-epochs.jsonl)也通过，分别为 11.323 ms、10.341 ms。四次均首次接管成功。共 12 个控制连接收到 0 条二进制消息。这些时间仅用于核对顺序。

Tool start to disconnect took 10.861 ms natively and 10.027 ms with diagnostics. The matching ticket was removed after 9,300 µs, followed by disconnect 727 µs later. Fresh installs, resources and credentials passed again in 11.323 ms and 10.341 ms for this interval. All four first takes succeeded. All 12 control sockets received zero binary messages. Timing here establishes order only.

## 测量与改动量 / Measurements and size

[原始样本 / Raw samples](2026-12-12-browser-provider-verification/samples.csv.gz) · [统计 / Summary](2026-12-12-browser-provider-verification/benchmark.txt) · [插桩 / Instrumentation](2026-12-12-browser-issuer-fmt/bench.patch) · [采样 / Runner](2026-12-12-browser-issuer-fmt/measure.py)

| 操作 / Operation | 每版样本 / n each | 基线 p50 / p95 ns | 对照 p50 / p95 ns | 基线轮次 p50 范围 / Base range ns | 对照轮次 p50 范围 / Comparison range ns |
|---|---:|---:|---:|---:|---:|
| 所有者签发 / Issue | 10000 | 6708 / 8334 | 6583 / 8166 | 6584–8167 | 6459–8041 |
| 非所有者拒绝 / Deny | 10000 | 834 / 1083 | 834 / 1042 | 833–1042 | 833–1000 |
| 租约重连 / Reconnect | 500 | 127521 / 242334 | 128750 / 216375 | 119250–143021 | 121375.5–168646 |

同一台 Mac，基线 `3bd72ddd2b`，对照 `e370a35d79` 加 `f79698b675` 的扫描器改动。两版使用相同测试插桩、未优化 test profile、debug=0、256 个 codegen units、128 MiB 测试线程栈。每个产物先预热一次，十轮交替先后次序。每轮剔除前 100 次签发和拒绝及前 5 次重连。41,000 个保留样本均满足断言，预期拒绝单列。逐轮中位数范围重叠，未证实提速。

The same Mac ran the base and the comparison revision above. Both used the same test instrumentation, unoptimized test profile, debug=0, 256 codegen units and 128 MiB stack. One warmup run preceded ten alternating rounds. Each round excluded the first 100 issue and deny pairs and five reconnects. All 41,000 retained observations met their assertions, with expected refusals counted separately. Round medians overlap and do not establish a speedup.

对照构建早于控制事件修复 `bc86f55747`。被测签发、拒绝及 Provider 租约重连代码此后未变。重连仅测撤销、释放、重新绑定与一次允许的修改。未测新增的存活附件查找和 Gateway 广播处理成本，不能用表中数字代表最终端到端性能。

The comparison build predates the control-event fix. Issuance, denial and the measured lease path remained unchanged. The reconnect sample covers revocation, release, rebind and one allowed mutation. The new surviving-attachment lookup and Gateway event handling were outside the measured path. Final end-to-end performance remains unmeasured.

[计行脚本 / Line counter](2026-12-12-browser-provider-verification/lines.py) 按 Git 物理行和本轮核对的测试区间分类，压缩样本单列。 / Physical Git lines with test ranges audited for these revisions. Compressed samples are separate.

| 分类 / Category | 新增 / Added | 删除 / Removed | 净增 / Net |
|---|---:|---:|---:|
| Rust 生产 / Production | 133 | 63 | +70 |
| Rust 测试 / Tests | 634 | 395 | +239 |
| QA | 1285 | 0 | +1285 |
| CI | 29 | 6 | +23 |
| Markdown | 299 | 38 | +261 |
| 脚本、补丁与文本证据 / Scripts, patches and text evidence | 983 | 0 | +983 |

未达到 100 倍提速或代码减半。保留授权检查、已有测试和逐名追溯。 / Neither a 100× speedup nor a 50% reduction was achieved. Authorization checks, coverage and test identities were preserved.

## 审阅与门禁 / Review and gates

审阅覆盖设计、CLI 与 Manager、扫描器和真实查看者路径。去掉首次接管重试后暴露状态过期，单独修复。另补入导航前意外断链、销毁代次不匹配、同一附件重复计数、IPC 探针过早读取和 MCP 只看响应类型的对照。最终 12 项 Python 检查通过。独立复核对照新版检查器、诊断补丁及四份实机记录，确认首次接管、画面矩阵、导航票据、销毁代次、销毁后修改与脱敏六项证据完整。三平台实际运行 Provider 库。macOS 另取工作流中的原始 shell 步骤执行并核对三个关键测试名。未推送，未运行远端 GitHub Actions。Linux 与 Windows 未跑完整画面授权场景。

Independent review covered design, CLI and Manager fixtures, scanner and live viewer. Removing the first-take retry exposed stale state, fixed separately. Reviews tightened early disconnect, destruction epoch, attachment uniqueness, IPC publication ordering and raw MCP response checks. All 12 Python tests passed. Independent review of the checker, instrumentation and four final runs confirmed the first take, frame matrix, navigation ticket, destruction epoch, post-destruction mutation refusal and redaction. Three systems ran the Provider library. macOS also ran the workflow shell block with its three named assertions. No push or hosted Actions run. Full live authorization ran only on macOS.

本地检查包括 `cargo fmt --all -- --check`、文档检查与自测、内存脚本自测、`git diff --check` 和 actionlint 1.7.9（关闭 shellcheck、pyflakes）。编译仍有警告。 / Local checks included workspace formatting, documentation checks and self-tests, memory checker self-test, whitespace checks and actionlint 1.7.9 with shellcheck and pyflakes disabled. Build warnings remain.

## 复跑 / Reproduction

macOS arm64，Rust/Cargo 1.99.1，Chrome 158.0.8127.109，Python 3.14.2，websockets 16.0，Pillow 12.3.0，Node 26.13.1，npx 11.20.0，ffmpeg/ffprobe 9.1。先按[交接](../plans/2026-12-12-browser-provider-verification-handoff.md)分别检出两版并导出环境。 / Use separate checkouts and the handoff exports. Use a private, trusted default cache directory for the real install. An ancestor with group write permission triggered the expected installation trust refusal on this Mac. No permissions were changed.

```bash
r=docs/superpowers/runs/2026-12-12-browser-provider-verification
prior=docs/superpowers/runs/2026-12-12-browser-issuer-fmt
chrome='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-browser-provider --bin aleph-browser-provider
libtest=$(cargo test --locked -p aleph-browser-provider --lib --no-run --message-format=json | python3 -c 'import json,sys; (p,)=[v["executable"] for v in map(json.loads,sys.stdin) if v.get("executable") and v["profile"]["test"]]; print(p)')
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=1
python3 "$prior/chromium.py" "$chrome" "$libtest"
python3 qa/browser_provider/isolated_mcp.py "$chrome" "$libtest"
python3 -m unittest discover -s qa/browser_live -p test_provider_authorization.py -v
python3 qa/browser_live/provider_authorization.py --chrome "$chrome" \
  --server "$CARGO_TARGET_DIR/debug/aleph-server" --provider "$CARGO_TARGET_DIR/debug/aleph-browser-provider"
```

诊断版在独立 worktree 应用 `git apply "$r/epochs.patch"` 后仅重建 Provider，换用该产物并增加 `--require-epochs`。此模式在临时安装中启动诊断转发器，偶数请求号对应 Gateway，前一个奇数保留给销毁探针。无仪表版直接安装原二进制。实际 Gateway 使用默认 features。临时目录必须处于受信任目录树内。 / In a disposable worktree apply the diagnostic patch, rebuild just the provider and repeat with that executable and `--require-epochs`. The diagnostic relay uses even IDs for Gateway requests and a preceding odd ID for the one probe. Native runs stage the unmodified binary. Use the default-feature Gateway and trusted temporary storage. Keep ephemeral profiles, credentials and logs out of the evidence bundle.

Core 整库已知返回 101。分开保留两版标准输出、标准错误合并日志及退出码。比较脚本参数依次为基线日志、基线退出码、候选日志、候选退出码和模式（`provider`、`core`、`focus`）。扫描器反例须在编译对应产物的干净临时工作树执行。 / Expect exit 101 from the full Core run. Save merged output and exit codes separately. Pass the base log and status, candidate log and status, then mode to the comparison. Run scanner mutations in a clean disposable checkout that built both test executables.

```bash
python3 "$r/compare.py" provider-base.log 101 provider-final.log 0 provider
python3 "$r/compare.py" core-base.log 101 core-final.log 101 core
python3 "$r/compare.py" focus-base.log 0 focus-final.log 0 focus
python3 "$r/scanner.py" "$core_libtest" "$libtest"
python3 "$r/lines.py" HEAD
```

微测在两个独立工作树应用同一 `bench.patch`，在对照树另应用扫描器提交的差异。分别用 `cargo test --locked -p <package> --lib --no-run` 构建，传入四个独立产物。 / Apply the same benchmark patch in separate worktrees at the revisions above, plus the scanner change on the comparison tree. Build each package as a libtest executable and pass four distinct paths.

```bash
RUST_MIN_STACK=134217728 python3 "$prior/measure.py" \
  "$base_core" "$new_core" "$base_provider" "$new_provider" > samples.csv 2> benchmark.txt
```

Linux 和 Windows 设 `CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0`，Rust 1.99.1，串行执行同一 Provider 命令。Linux 补齐本地 ffmpeg、ffprobe。Windows 使用 VS x64 Developer Command Prompt、Rust 工具链 bin、Git usr/bin 和本地 ffmpeg、ffprobe。预跑曾因缺少编码器、探测器、文档夹具、子进程工具或空间失败，补齐后才计入上表。 / Linux and Windows used three build jobs, no incremental compilation and serial tests. Both need the media tools. Windows also used the MSVC x64 environment, Rust toolchain binaries and Git Unix utilities. The table uses reruns after restoring disk capacity, fixtures and missing tools. Hosted GitHub Actions was not run.
