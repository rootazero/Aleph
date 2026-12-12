# Browser Provider 整库回归与画面授权验证 / Browser Provider regression and frame authorization

## 目标与基线 / Intent and baseline

让维护者在 macOS 本机捕获受管会话逻辑回归，并能在真实浏览器上区分无权收帧、断链与帧源停顿。基线 `3bd72ddd2bbb1a84bc7f47ab32f2ac0ab5e7f110`，macOS arm64，Rust 1.99.1。按[交接](../plans/2026-12-12-browser-provider-verification-handoff.md)串行运行 Provider，950 通过、8 失败、5 忽略，退出 101。八项逐名单跑均只命中一项且退出 101。忽略原因与[历史断言](../runs/2026-12-12-browser-provider-baseline.txt)一致，失败段仅线程号不同。Provider live 57 通过、1 忽略，隔离 Chrome 点选单跑通过。Harness 预算独立运行 3 项通过。

Maintainers need local macOS coverage for managed sessions and a real browser check that distinguishes withheld frames from a dead socket or idle source. The serial run on the base above returned 101 with 950 passes, eight failures and five ignores. Each exact rerun selected one failure and returned 101. Only thread IDs differed in the failure excerpts. Ignore reasons matched. Provider live passed 57 with one ignore. Isolated Chrome selection passed separately, as did all three standalone Harness checks.

## 方案 / Approaches

用户选择跨平台验证。六项正向行为在 macOS 通过受控进程输出执行，Linux 保留原子进程夹具，另验 macOS 真实拒绝。代价是维护一个只在测试中构造的替身。另一方案按平台分工，仅在 Linux 验成功路径，代码较少，但 macOS 单机无法发现成功路径回归。

The user chose cross-platform verification. Exercise six positive cases with controlled process output on macOS, keep the existing subprocess fixtures on Linux and verify native refusal on macOS. This adds a test fixture. Splitting positive coverage out to Linux alone costs less code but leaves macOS unable to catch regressions in those paths.

## 进程边界与验收 / Process boundary and checks

以下是实施建议。让 [PlaywrightCliDriver](../../../crates/aleph-browser-provider/src/browser/playwright_cli.rs) 每个实例持有自己的运行方式。默认实例在 macOS 解析二进制前拒绝。仅测试能构造替身，输入为会话、参数和超时，输出为退出状态、标准输出、标准错误与耗时。替身无权解析或启动真实 CLI。两条路径共用错误分类、会话锁、重试、计时解释与标签解析。避免全局开关、环境变量豁免、生产配置或独立注册表。Manager 通过其已有驱动实例调用，截图经过原 backend，兼顾 Core 测试对共享 backend 的引用。除非实证暴露产品错误，保留现有产品行为、协议与授权。

Proposed implementation. Keep execution local to each driver. The default macOS driver refuses before binary resolution. A test-only fixture takes the session, arguments and timeout and supplies status, stdout, stderr and elapsed time. It cannot resolve or launch a real CLI. Share classification, session locking, retry, timing interpretation and tab parsing. Keep the existing Manager driver and screenshot backend, including the Core test consumer. Avoid global switches, environment overrides, production configuration or another registry. Preserve behavior, wire contracts and authorization unless evidence shows a defect.

| 入口 / Surface | 必须观察到的行为 / Required observation |
|---|---|
| macOS 默认驱动 / Default driver | 不存在路径与能写标记的夹具均返回 `LaunchFailed`，阶段 `provider-containment`。验证未启动，并用受支持路径证明标记有效。 / Both missing and marker-writing executables encounter the same refusal. Prove no launch and validate the marker on a supported path. |
| 超时 / Timeout | CLI 自报超时按实耗分类，保留 120 s 上限与原 `< 5000 ms` 断言，避免直接伪造领域错误。 / Classify raw timeout output using elapsed time and retain the original threshold. |
| 会话丢失与 `Refuse` / Lost session and `Refuse` | 分别验证原端点重连、重试、PID 不变、存活与释放。无活浏览器时 `Refuse` 不能新开。 / Check reattachment and retry, same endpoint and live PID, cleanup and refusal without a live browser. |
| 截图 / Screenshot | 按接收路径直接写入，检查目录预先存在、实际字节和文件清理。 / Write directly to the supplied path and verify directory creation, returned bytes and cleanup. |
| 回收 / Idle cleanup | 正例 `close` 时子进程仍在，随后 PID 消失、计数为一且会话不活跃。默认拒绝时仍清理。 / Observe a live child at close, then process exit, a count of one and an inactive session. Verify cleanup on refusal. |
| 扫描 / Tab sweep | 分开验证 `tab-list` 失败与成功。记录实际参数，检查两条 URL、零受害者和零关闭。 / Separate failed listing from a successful sweep. Check the command, both registered URLs, no victims and no closes. |

四项直接报告隔离拒绝。两个 Manager 断言只报告关闭标记缺失和 URL 为空。先用失败与成功对照定位两项，任何额外缺陷单独处理。原生子进程用例保持真实 I/O，失败时也要回收受控进程。

Four failures report containment directly. The two Manager failures show a missing close marker and an absent URL. Confirm each cause by contrasting failed and successful calls. Track additional defects separately. Retain native subprocess I/O and reap owned children even after assertion failure.

- [Chromium](../../../crates/aleph-browser-provider/src/browser/engine/chromium.rs) 保留 `48dcd79943` 引入的 macOS `--disable-breakpad` 与 `--disable-crash-reporter`。独立列出期望参数，覆盖重复及冲突的用户参数、受管目录、端口和 headless 顺序。用隔离 Chrome 验证实际端点与目录。 / Retain macOS crash flags. Assert independently specified argv including conflicts, managed profile, port and headless ordering. Check the effective endpoint and profile with isolated Chrome.
- `6d52966649` 已删除 Harness 截断逻辑。收缩[扫描器](../../../src/utils/source_scan.rs)过期登记，检查相邻说明。用临时引入手写截断的负对照验证 Core 和 Provider 均失败，恢复后均通过，同时跑 Harness 预算。 / Remove the stale scanner exception after the full-file budget change. Introduce a temporary handwritten cutoff, require both consumers to detect it, restore and rerun both and the Harness checks.

## 实机授权 / Live authorization

Rust Core 持有授权。Gateway 通过现有 Capability 租约取得 Provider，Provider 管理目标与 CDP。复用 [QA 驱动](../../../qa/browser_live/lifecycle-driver.cjs)的身份与资源流程。隔离 `ALEPH_HOME`、端口、工作区、配对身份和 Chrome 配置目录。使用本地动态页与独立兄弟标签，显式配置 viewer origin。允许可重复的本地模型响应驱动实际工具调用。禁止注入授权、伪造资源、直写状态或连接日常浏览器。四项 MCP 默认启用 `--autoConnect`，仅在夹具明确绑定本次隔离端点并关闭自动连接后单跑，否则报告未运行。

Rust Core owns authorization. Gateway leases the existing provider capability. The provider owns targets and CDP. Reuse the QA identity and publication flow with isolated home, ports, workspace, paired identity, Chrome profile and an explicit viewer origin. Use a changing local page and a sibling tab. A scripted local model may drive real tools. No injected grants, synthetic publication, direct state edits or personal browser connections. Run the four opt-in MCP cases only with an explicit isolated endpoint and automatic connection disabled. Report any unavailable cases.

1. 经真实操作发布 `Pending`，所有者按当前版本批准 `Safe`。同一资源和 binding 分别签发 `Frames`、`HumanInput`、`Navigate` 和后两者组合。各自通过 consume、exchange、WebSocket `AuthHello`、`AuthOk` 和 `Attach`。 / Publish through an actual operation, approve the current revision as owner and issue four independent grants on one binding. Exercise the entire HTTP and socket handshake for each.
2. 每个负例前后通过 `Attach` 收到匹配的 `Snapshot` 和 `State`。全程记录二进制消息。重叠窗口内正例至少三张 JPEG 可解码、序号递增且像素有变化，负例零二进制。断链、缺少响应、无正例帧或仅超时均失败。 / Bracket each denial with matching snapshot and state readbacks. Count every binary message. Require at least three decodable, increasing positive frames with changing pixels during the overlap and zero binary messages on control-only sockets. Fail on silence, disconnect, missing controls or timeout.
3. 撤销已收帧授权，验证回执、连接结束、旧凭据被拒。让仅剩的 `HumanInput` 查看者 `Take`，确认人类持有控制权时同一目标的 Agent 修改因 `HumanHasControl` 被拒且页面未变。直接断开，不主动 `Cede`，验证 Agent 重试相同修改成功并读回。 / Revoke a streaming grant and require acknowledgment, termination and rejected credentials. Have the sole remaining `HumanInput` viewer take control. Require `HumanHasControl` on the Agent mutation and verify unchanged page state. Disconnect without ceding, then retry the same operation and read back its effect.
4. 在独立场景中先让 `Frames` 收到旧文档的动态帧，保持连接并触发跨文档导航。验证旧流终止，按现有生命周期重新发布、审批并签发。新连接从首帧起只允许新页面标志与当前代次。Provider 路由在断开后撤销原授权，分别核验旧凭据被拒和新授权重连。 / In a separate scenario keep an active `Frames` stream across the start of cross-document navigation. Observe the old stream terminate, republish, approve and reconnect with a fresh grant. Check current epochs and the new page marker from the first frame onward. Verify old credential rejection separately because the provider route revokes on disconnect.
5. 观察 `Target.targetDestroyed` 处理，旧目标修改失败，同一操作在兄弟目标成功。证据分列资源、目标、Provider generation、document epoch、WS generation 与帧序号。内部字段取自匹配的 [BrowserReceipt](../../../crates/aleph-browser-provider-ipc/src/request.rs) 与 [ViewerAttachment](../../../crates/aleph-browser-provider-ipc/src/viewer.rs)。优先用现有诊断，必要时在独立测量构建上加脱敏观测并在无仪表产物上复跑外部断言。缺失标为未证实。禁止记录密钥、令牌、完整授权网址或用户页面。 / Observe destruction and failed mutation on the old target, then success on the sibling. Correlate resource, target, provider generation, document epoch, socket generation and sequence with `BrowserReceipt` and `ViewerAttachment`. Prefer existing diagnostics. If necessary, instrument a separate build with redaction and repeat external assertions on the uninstrumented build. Report missing evidence. Exclude credentials, full grant URLs and user pages.

## 交付与边界 / Delivery and limits

按[交接命令与证据要求](../plans/2026-12-12-browser-provider-verification-handoff.md)执行。逐名比较基线与候选，保留五项忽略原因和原有覆盖，Provider 整库零失败。复用前轮名称解析，按本轮日志核对计数、重名、缺失、忽略变化和退出码，去掉旧脚本固定的失败数假设。复跑 Core 全库、浏览器筛选、两种传输、Provider live、点选、格式、文档和内存脚本自测。区分既有失败、新失败和缺测。优先在本地证明负对照，再按收益扩大 CI。按环境验证 Linux 和 Windows，未获授权不推送。

Follow the handoff commands. Compare test names on both builds, retain existing coverage and five ignore reasons, and require zero Provider failures. Reuse name parsing and check current totals, duplicates, omissions, ignore changes and exit codes independently of historical failure counts. Rerun Core, browser filters, both transports, Provider live, selection, formatting, documentation and memory checks. Separate pre-existing failures, regressions and gaps. Prove negative controls locally before expanding CI. Verify Linux and Windows where available. Keep all commits local.

沿用[前轮样本](../runs/2026-12-12-browser-issuer-fmt/)的成功路径做同机交替测量，记录构建选项、样本数、p50、p95、波动和失败数，差异小于波动时不主张提速。生产、测试、QA 与文档分开计数。100 倍和减半是愿景，禁止通过削弱安全、少做工作或删覆盖达标。按功能提交，独立审查，校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)、Provider、Viewer 与 Harness 相关说明，提交双语验收和可重跑脚本。工具选择、夹具细节和采样次数由实施者根据环境确定。重大语义变化另行确认。

Alternate successful runs on one machine using the previous measurements where applicable. Report build settings, sample size, p50, p95, spread and failures. Make no speed claim within noise. Count production, tests, QA and docs separately. Treat 100× speed and half the code as aspirations while preserving safety, work and coverage. Commit by function, obtain independent review and update the locator, relevant references, bilingual results and rerunnable checks. The builder chooses tools, fixture details and sample sizes. Seek approval for material semantic changes.
