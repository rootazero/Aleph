# Core 与 Browser Provider 源码检查的重复工作 / Repeated work in Core and Browser Provider source checks

## 目标与边界 / Scope

让维护者更快得到同样完整的违规报告。按[交接](../plans/2026-12-13-core-source-scan-performance-handoff.md)以本地 `main` 的 `bf02e5536814030992c75c97425e55f51b6050cc` 为基线。只改测试、扫描辅助代码、相关验证和文档。保持 Core 对状态与授权的所有权。测试内部的文件处理没有动态发现或替换需求，无需注册 Capability。产品运行时、协议、部署、子模块发布和合并均在范围之外。

Give maintainers the same complete findings sooner. Use the local revision above and follow the [handoff](../plans/2026-12-13-core-source-scan-performance-handoff.md). Limit changes to tests, scanner helpers, verification and documentation. Core retains state and authorization. Test file processing needs no dynamic discovery or Capability registration. Exclude runtime changes, protocol changes, deployment, submodule publication and integration into main.

## 依据 / Evidence

macOS arm64，Rust 1.99.1。两轮诊断直接编译基线扫描函数，按 Core 的模块关系装入测试入口。每轮对同一检出分别执行一次 RPC 和一次事件扫描。清单逐字节一致。计时含插桩，构建在后台运行，各层时间有包含关系。下表仅用于排序，最终验收另用无插桩的库测试产物。

Two diagnostic rounds on macOS arm64 with Rust 1.99.1 used the baseline functions and Core module layout. Each round scanned RPCs and events once. Both inventories matched byte for byte. Spans overlap, instrumentation adds cost and a build ran concurrently. These measurements guide investigation. Acceptance uses uninstrumented library tests.

| 扫描 / Scan | 结果 / Findings | 总秒数 / Seconds | 父模块声明解析 / Parent item heads | `syn::parse_file` |
|---|---:|---:|---:|---:|
| RPC | 460 | 14.690, 11.141 | 8,112 calls, 48.4%, 48.2% | 219 calls, 1.792 s, 1.677 s |
| 事件生产点 / Event producers | 36 | 8.686, 8.548 | 7,443 calls, 55.6%, 55.9% | 无 / None |

另用绝对路径逐文件调用 `production_text` 两遍，每遍重新启动进程。Core 的 2,930 个 Rust 文件引发 25,353 次父文件读取尝试，7,410 次成功仅涉及 413 个路径。Provider 的 75 个文件对应 527 次尝试、135 次成功、8 个路径。这里统计逻辑读取，操作系统可能命中文件缓存。Provider 现有 `provider_code()` 已共享去字面量文本，DOM 检查仍要看字符串。

Two fresh processes per root also ran `production_text` with absolute paths. For 2,930 Core files, 7,410 of 25,353 parent reads succeeded across 413 distinct paths. For 75 Provider files, 135 of 527 succeeded across eight paths. These are logical reads. The OS can serve cached pages. Provider already shares stripped code through `provider_code()`. DOM checks depend on string literals.

本轮原始诊断保存在基线工作树 `target/evidence/diagnostic2.log`、`*-count-[01].log`、`rpc-[01].txt` 和 `events-[01].txt`。验收时将可复跑脚本和脱敏数据提交到 `docs/superpowers/runs/`。历史 100 倍提速与减半目标分别报告，禁止删测试、放松断言或预算、增加忽略、重试覆盖失败，禁止将检查耗时解释为产品延迟。

The baseline worktree holds the diagnostic logs and inventories listed above. Commit reproducible scripts and sanitized measurements with the acceptance report. Report progress toward 100× speed and half the code separately. Preserve tests, assertions, budgets, ignore reasons and every failed attempt. Report test costs separately from application latency.

## 方案选择 / Approaches

用户选择分两步验证。第一步在单轮内复用父模块声明，第二步独立验证同一进程能否复用固定仓库的最终清单。备选方案只做第一步，每次扫描都能看到仓库改写，但多个测试仍会重算相同清单。第二步不满足验收条件就退回第一步。两步都不采用按相对路径全局缓存文件或语法树的方案，它无法区分两个根目录中的同名文件，还会保留大量与最终结论无关的数据。

The user chose two independently measured stages. First reuse parent declarations within one scan. Then evaluate sharing final inventories across tests of a fixed checkout. The alternative stops after stage one. It observes every checkout edit between calls and repeats inventory work across tests. Keep that alternative if stage two fails acceptance. Global file or syntax tree caches keyed by relative path would conflate roots and retain unrelated data.

## 第一步，每轮只解析一次父模块 / Stage one, parse each parent once per scan

[共享扫描器](../../../src/utils/source_scan.rs)在父目录与祖先目录查找 `mod.rs` 和同名 `.rs` 文件。让一轮批量扫描持有从父文件完整路径到测试项声明的局部映射。复用已读入的同一份原文，或在首次查询时读取。保留现有路径解析、可见性剥离、文件模块和内联模块判定。扫描结束即释放。先接入实测的 [RPC](../../../src/gateway/method_census.rs)、[事件](../../../src/gateway/source_census.rs) 和 [Provider](../../../crates/aleph-browser-provider/src/browser/source_guards.rs) 批量路径。单文件接口及显式输入重读保持独立。只在有实测收益的调用点保留新增接口，清除被替换的重复逻辑。

The [shared scanner](../../../src/utils/source_scan.rs) checks `mod.rs` and the sibling `.rs` file at each ancestor. Give each batch its own map from full parent paths to test item declarations. Use identical input already read or read the parent on demand. Preserve path resolution, visibility stripping and both file and inline module rules. Drop the map when the batch ends. Start with RPC, events and Provider batches linked above. Keep single-file and explicit input calls independent. Retain new interfaces only where measurements justify them. Remove superseded logic.

保留遍历器的范围、顺序和错误契约。严格入口拒绝非法子树、别名、符号链接、空集及发现和读取错误，错误指出路径。历史入口保持原有遍历顺序与尽力读取行为。父文件查询原本可跳过不可读路径，禁止把读失败跨轮记成空声明。保留原文、保留字面量、去字面量、保持行号与测试部分之间的差异。RPC 的两种文本视图共用同一轮父模块判定。语法解析仍使用原文的字节位置，按生产行筛选。重名方法保留首个来源，未知绑定保留错误。现有 Provider 缓存仍只负责原来的视图。

Preserve traversal scope, order and error behavior. Strict scans reject invalid subtrees, aliases, symlinks, empty inputs and discovery or read failures with a path. Legacy scans retain their order and best-effort reads. Never retain a failed parent lookup as an empty declaration across scans. Keep raw, literal-preserving, stripped, line-preserving and test views distinct. Both RPC views share the same parent decisions within a scan. RPC parsing uses original bytes and filters by production lines. Keep first-source attribution and unresolved bindings. Preserve the existing Provider cache boundary.

## 第二步，验证跨测试复用 / Stage two, measure reuse across tests

仅评估无参数的 `sweep_rpc_methods()` 和 `all_topic_producers()`。前者有八处调用，后者有四处。分别按需初始化一次，只保留完整的方法来源与未知项，或事件文件、表达式和主题。保留每项测试的断言、名称及独立运行能力。共享对象不可变，初始化不依赖其他测试先运行。每个测试产物、进程独立。显式输入、临时目录、可变夹具及子树查询绕开共享。固定入口假设进程运行期间检出及 `shared/protocol/src` 不变，变异后用新进程。失败、空扫描和不完整的发现或读取都不得发布为有效清单。未解析的注册属于检查结果，必须保留给调用者。若发现现有调用需要同进程观察仓库变更，或无法可靠区分部分读取和成功，撤回该入口的复用。

Evaluate only the no-argument `sweep_rpc_methods()` and `all_topic_producers()` entry points. They have eight and four call sites respectively. Lazily retain immutable results separately per executable and process. Include method origins and unknowns, or event files, expressions and topics. Preserve every assertion, name and standalone run. Initialization must work in any order. Explicit inputs, temporary roots, mutable fixtures and subtree reads bypass sharing. Fixed scans assume unchanged checkout and protocol sources during a process. Start a fresh process after mutations. Never publish failed, empty or incomplete scans. Unresolved registrations are findings and must reach callers. Drop reuse for any entry point that must observe in-process checkout edits or cannot distinguish partial reads from success.

## 独立编译入口 / Standalone compilation

[Gateway 集成测试](../../../tests/gateway_method_census.rs)自行组装模块。精简 Cargo 探针复现 `E0433`，`method_census.rs:596` 引用的 `gateway::source_census` 缺失。单列正式 `cargo test --locked -p alephcore --features test-helpers --test gateway_method_census` 的基线。若确认，先让该测试使用同一份常量解析实现，保持旧测试可执行，记录新增测试。保留库、独立入口和 CI 的覆盖差异，禁止复制常量表或屏蔽编译错误。

The [Gateway integration test](../../../tests/gateway_method_census.rs) assembles its own modules. A reduced Cargo probe reproduced `E0433` for the missing `gateway::source_census` at `method_census.rs:596`. Verify with the full command above. If confirmed, restore the shared constant resolver in that target before timing the changes. Retain existing tests and list additions. Distinguish library, standalone and CI coverage. Avoid duplicate constant tables and suppressed errors.

## 验收与撤回条件 / Acceptance and rollback

先列出调用方的根、相对路径、失败语义和文本视图，再分开记录遍历、读取次数和字节、规范化、词法处理、语法解析、复制与匹配。记录 `provider_code()` 的实际使用范围。分列新进程、同进程复用、测试组和整库，报告范围、失败数、环境负载、端到端占比和上界。插桩只用于归因。

Inventory roots, relative paths, failures and views by caller. Measure walks, reads, bytes, normalization, lexing, parsing, copying and matching separately. Record actual `provider_code()` coverage. Separate fresh processes, in-process reuse, groups and full suites. Report ranges, failures, machine load, end-to-end share and the measured upper bound. Use instrumentation only for attribution.

1. 两版在同一份语料上逐文件比较视图、行号、命中、来源、错误和顺序。覆盖 CRLF、注释、原始字符串、嵌套与文件中部测试项、`cfg(all(test, ...))`、`cfg(any(test, ...))` 和外部测试模块。两个根放同名子文件，交替及并行读取，再改父声明重读。验证缺文件、非法 UTF-8、链接及坏兄弟目录对全树与窄子树的不同影响。在隔离副本的 `src/` 和 `shared/protocol/src/` 分别注入非法 UTF-8。对每种故障验证首次不完整扫描未发布共享清单，修复后同进程重读得到完整结果。按[交接](../plans/2026-12-13-core-source-scan-performance-handoff.md)逐个注入违规，核对失败原因、位置和恢复结果。

   Compare every file view, line, finding, origin, error and order on identical inputs. Cover CRLF, comments, raw strings, nested and mid-file tests, both conditional forms above and external modules. Alternate and parallelize two roots with matching names. Edit and reread parent declarations. Check missing files, invalid UTF-8, links and damaged siblings under both subtree and full scans. Inject invalid UTF-8 separately under `src/` and `shared/protocol/src/` in isolated copies. In each case verify that the first incomplete scan publishes nothing and a same-process retry after repair returns complete results. Verify each handoff mutation fails for its intended reason and location, then passes after restoration.

2. 各阶段使用独立目标目录与各自 Cargo 产物。核实编译根与读取根，每组预热一次，至少十轮交替先后顺序。分别测 Provider 原十项、Core 的共享扫描器、RPC、事件、会话清理及单项启动对照。检查逐名命中与退出码。报告 p50、最近秩 p95、配对差值及离散度、CPU、峰值内存与输入规模。以相邻阶段为对照，配对节省中位数须大于配对差值的中位绝对偏差，两种先后顺序的中位数都须改善。若结果被负载、尾延迟、内存或规模差异干扰，先隔离复测。未证实收益或诊断退化就撤回相应复杂实现，保留测量与保护。

   Use separate Cargo artifacts and targets per stage. Verify build and read roots. Warm up once, then alternate order for at least ten rounds. Time the historical Provider ten, Core scanner, RPC, event and retirement groups plus single-test and startup controls. Verify names and exit codes. Report p50, nearest-rank p95, paired differences, dispersion, CPU, peak memory and input size. Compare adjacent stages. Require median paired savings above the median absolute deviation of paired differences and positive medians in both orders. Isolate load, tail latency, memory and corpus effects before deciding. Revert complexity without proven benefit or with weaker diagnostics. Keep measurements and protections.

3. 执行交接的 Core 默认并发及 128 MiB 串行、Provider 串行、原 70 项与对应十项、Harness 独立预算、CI 检查器及相关集成测试。核对完整名单和忽略原因。隔离浏览器与测试凭据复跑真实批量填写和查看器授权，包括撤销、接管、断线、导航、销毁、兄弟页与只控制连接零画面。分列 macOS、Linux、Windows 实测和缺口。校对功能索引和相关 reference，分列生产、测试、脚本、文档与附件行数。独立复核后在隔离分支本地提交。

   Run both Core modes, serial Provider, the original 70 and mapped ten, standalone Harness budget, CI checker and affected integration tests. Compare full names and ignore reasons. Run live form filling and viewer authorization with disposable profiles and credentials. Cover revocation, takeover, disconnects, navigation, destruction, sibling pages and zero frames on control connections. Separate macOS, Linux and Windows results and gaps. Verify the feature index and references. Report production, test, script, documentation and evidence lines separately. Review independently and commit locally in the isolated branch.

实现者决定局部映射的具体类型、测试分组和脚本组织。若瓶颈转移到产品运行时，先报告证据并另行确认范围。

The builder chooses local data types, test grouping and script layout. Report any runtime bottleneck and confirm scope before pursuing it.
