# Core 与 Browser Provider 源码检查验收 / Source check verification

2026-12-13 · `codex/core-source-scan` · [交接 / Handoff](../plans/2026-12-13-core-source-scan-performance-handoff.md) · [设计 / Design](../specs/2026-12-13-core-source-scan-performance-design.md) · [计划 / Plan](../plans/2026-12-13-core-source-scan-performance.md)

保留两个阶段。单轮复用父模块声明，消除了重复解析。固定检出的测试进程还可复用完整的 RPC 和事件清单。RPC 组提速 14.46 倍，事件组 8.91 倍，Provider 十项 1.41 倍。事件组多用了约 8 MiB 峰值内存。未达到 100 倍或代码减半。结论限于架构测试。未改运行时授权、Capability 注册、预算或忽略规则。

Keep both stages. Reusing parent declarations within a walk reduces parsing. A test process on a fixed checkout also reuses complete RPC and event inventories. The RPC, event and Provider groups ran 14.46×, 8.91× and 1.41× faster. The event group used about 8 MiB more peak memory. Neither 100× nor half the code was achieved. These results describe architecture tests only. Runtime authorization, Capability registration, budgets and ignore rules are unchanged.

## 基线与覆盖 / Baseline and coverage

本地 `main` 已从交接 `b84c171f2d` 前进至 `bf02e5536814030992c75c97425e55f51b6050cc`。先前 Core 21,817/0/40 到新基线多了 8 个通过和两个已忽略的发现测试 `discovery_matrix`、`mounted_contention`。三棵隔离树均使用 Skills `eaf2d59234` 与 Plugins `b35ad47fe8`。独立入口修复 `e0033610f9`，第一阶段 `12e2688795`，最终受测代码 `44b4c1d88b`。后续提交收录证据与说明。未合并、推送、发布或部署。

Local main advanced after handoff. The newer baseline already included eight more passes and two ignored discovery probes. All three isolated trees used the same gitlinks. The revisions above identify the standalone repair, batch stage and measured code. Evidence follows separately. No integration, publication or deployment took place.

| 检查 / Check | 基线 / Base | 候选 / Candidate | 秒 / Seconds |
|---|---:|---:|---:|
| macOS Core 默认 / default | 21825/0/42 | 21829/0/42 | 223.84 → 210.01 |
| macOS Core 串行 / serial | 21825/0/42 | 21829/0/42 | 1202.06 → 848.16 |
| macOS Provider 串行 / serial | 973/0/5 | 976/0/5 | 60.15 → 51.52 |
| Core 指定项 / exact | 70/0/0 | 70/0/0 | 106.05 → 50.03 |
| Provider 指定项 / exact | 10/0/0 | 10/0/0 | 0.62 → 0.45 |
| Gateway 独立集成 / integration | E0433 | 106/0/0 | 9.62 |
| Debian x86_64 Provider | 本轮未测 / no base run | 973/0/5 | 74.32 |

顺序为通过、失败、忽略。对照 [结果、名称摘要、忽略原因和运行记录 / results](2026-12-13-core-source-scan-performance/results.json)。两套 macOS 整库逐名比较，零丢失、零新增忽略、零原因变更。两种 Core 模式完全一致。独立入口原来缺少 `gateway::source_census`，装入同一实现后 102 项通过，随后增至 106。Harness 3、CI 校验器 5、对比工具 2、独立扫描器 50、两库定向各 58、Gateway 清单 16 项均通过。两棵树 `cargo fmt --all -- --check` 均通过。单独编译扫描器时 `complete` 无调用者，Gateway 使用该方法。

Counts show passes, failures and ignores. All macOS baseline names and ignore reasons survived, with the same Core outcomes across thread modes. Including the real source census restored the independent target. Its first 102 passes grew to 106. Harness, CI checker, comparator, standalone scanner, both focused sets, Gateway censuses and formatting passed. Standalone rustc warns about `complete` because that build omits the Gateway caller.

Debian 运行真实 Provider，Linux 指定十项通过。第一次合并输出时子进程 `kill` 消息插入测试行导致校验器拒绝，改为分开保存两个流再校验，测试断言未变。Windows 测试机首次检查只剩约 445 MiB，后续 SSH 命令超时或连接重置。Windows 和非 macOS Core 整库均无本轮结论。早期一个精简探针曾继承主树的共享 `target`。已移走能明确归属的 12 件产物，依赖缓存可能仍在。正式比较按编译源路径、成功消息和独立目标目录选择唯一的 `lib` 或 `rlib` 测试产物。

The Debian Provider passed the Linux ten. The checker rejected an earlier combined stream with interleaved child stderr. Separate streams preserved assertions and allowed verification. Windows had about 445 MiB free at first contact, then SSH timed out or reset. Windows and non-macOS Core remain unverified. An early reduced probe inherited the main checkout's shared target. Twelve attributable files were relocated, dependency cache entries may remain. Formal runs checked the exact crate root, successful Cargo output and unique local test executable.

## 成本与归因 / Cost and attribution

Apple M4，10 核，16 GiB，macOS 27.2.1 arm64，Rust 1.99.1，外置卷可用 89 GiB。计时前等本轮构建与真实验证结束。记录时一分钟负载为 2.08–6.33，未独占机器。无优化测试构建，单线程，Core 栈 128 MiB，Provider 栈 32 MiB。每组先反序预热一次，再交替正反序十轮。每一次都是新进程，计入启动。主样本 198 个进程共 2,805 次测试，零失败。组名及逐项名单见结果文件。单项对照执行一个轻量测试。

The main series waited for our builds and live checks. The machine was shared. Each unoptimized process ran the same baseline names, serially, including startup. After one reverse warmup, ten rounds alternated 0→1→2 and 2→1→0. All 2,805 test executions in 198 processes passed. The startup control includes one small test. The hardware, load, stacks and free disk are recorded above.

| 组 / Group | 项 / Tests | p50 基线 / Base ms | p50 单轮 / Batch ms | p50 最终 / Final ms | p95 基线 → 最终 ms | 节省中位数 / Paired saving ± MAD ms |
|---|---:|---:|---:|---:|---:|---:|
| RPC | 11 | 77285.206 | 41470.914 | 5343.318 | 78759.809 → 5990.856 | 71816.445 ± 589.488 |
| 事件 / Events | 8 | 27934.899 | 12340.527 | 3135.835 | 29107.423 → 3677.068 | 24710.695 ± 411.296 |
| Provider | 10 | 546.619 | 389.926 | 387.731 | 553.651 → 395.148 | 158.293 ± 2.530 |
| 扫描器 / Scanner | 47 | 21533.572 | 19529.046 | 19008.737 | 22704.186 → 19714.459 | 2431.387 ± 485.830 |
| 会话清理 / Retirement | 8 | 14261.988 | 12069.374 | 11960.461 | 15076.572 → 13580.198 | 2200.692 ± 39.998 |
| 启动 / Startup | 1 | 15.656 | 15.449 | 15.220 | 16.251 → 15.603 | 0.368 ± 0.471 |

[原样本 / Samples](2026-12-13-core-source-scan-performance/samples.csv) · [范围、CPU、RSS、顺序 / Ranges, CPU, RSS and order](2026-12-13-core-source-scan-performance/timings.txt) · [上轮脚本复测 / Prior protocol](2026-12-13-core-source-scan-performance/scan.csv)

p95 取最近秩，十轮即最大值。MAD 为配对节省的中位绝对偏差。保留条件为节省中位数大于 MAD 且两种顺序都为正。RPC 两阶段分别省 35,294、36,108 ms，事件省 15,688、9,150 ms。Provider 收益来自第一阶段，第二阶段节省 0.203 ms，低于 0.943 ms MAD，逆序为负。启动无结论。第二阶段只在 RPC 与事件入口复用，不归因其他组的小幅波动。历史 `scan.py` 独立复测 p50 546.909 → 388.723 ms，p95 606.094 → 415.751 ms。

Nearest-rank p95 is the maximum of ten. The median paired saving must exceed its median absolute deviation and be positive in both orders. Both RPC and event stages passed. Provider improved in stage one only. The second Provider delta failed both tests. Startup was inconclusive. Only RPC and event consumers share final inventories, so small shifts elsewhere do not establish causality. The earlier script independently reproduced the Provider gain.

事件组峰值 RSS 中位数 139.48 → 146.53 MiB。[单独复测 / Isolated repeat](2026-12-13-core-source-scan-performance/events-repeat.csv) 的 0、1 分别为基线与最终版，[结果 / repeat results](2026-12-13-core-source-scan-performance/events-repeat.txt) 为 138.75 → 146.59 MiB，耗时 28.059 → 3.105 秒。RPC 峰值 217.13 → 195.31 MiB。接受事件组的实测代价。RSS 是进程峰值，不能把差值全部归给长期持有的 36 个生产点。

The isolated comparison repeated the higher event peak and lower wall time. We accept that measured cost. Peak process memory does not isolate the retained size of 36 producers. RPC peak fell.

整库各模式只跑一轮，和其他构建有重叠。用独立组中位数对照串行整库，RPC 和事件合计 105.220 秒，约为 1,202.06 秒的 8.75%。假定这些成本可直接相加且其他工作不变，即使消除两组，整库上界也只有 1.096 倍。Provider 十项约占 0.91%，同样计算约 1.009 倍。独立组含额外启动，不能解释整库的全部差值。

Single suite runs overlapped other work. Dividing disjoint group medians by serial suite times gives a conditional cost estimate. Eliminating RPC and events entirely would yield at most 1.096× under that additive model, and the Provider ten about 1.009×. Separate processes include extra startup. The full-suite differences cannot be attributed to these changes alone.

## 读取与诊断 / Reads and diagnostics

[插桩数据 / Instrumented runs](2026-12-13-core-source-scan-performance/profile.txt) 在相同基线语料上执行两轮。Core 2,930 个文件 59,233,370 字节，协议 92 个 1,132,401 字节，Provider 75 个 3,036,090 字节。正式候选各自读取本树，Core 多 9,154 字节，Provider 多 175 字节，文件数不变。下表为每次冷扫描的逻辑读取，包含输入和父文件，计时嵌套且受插桩影响。

Two instrumented passes used identical baseline bytes. The timed checkouts contain the same file counts with the small byte increases above. Reads include successful input and parent reads per cold scan. Inclusive timings overlap and include instrumentation overhead.

| 路径 / Path | 父声明解析 / Parses | 读取 / Reads | 逻辑字节 / Logical bytes |
|---|---:|---:|---:|
| RPC | 8112 → 418 | 11134 → 3440 | 243577751 → 69546984 |
| Events | 7443 → 418 | 10465 → 3440 | 220326913 → 69546984 |
| Provider 去字面量 / stripped | 135 → 8 | 210 → 83 | 5212617 → 3281021 |

RPC 首轮仍解析 219 份语法树、访问 32,986 个方法调用。首轮语法解析约 1.64 秒，按测试分区约 1.97–2.01 秒。同进程第二次调用 RPC 39.5–63.5 微秒，事件 2.25–2.50 微秒，仅代表热结果复制。原始 `provider_code()` 已按进程复用，三个检查读取，两个破坏性对照复制。DOM 需要字面量，单独读取。缺失的可选父路径不记为成功。固定入口只保存非空完整清单，源码改动后需新进程。夹具、显式输入及不同根不共享。标准库的可失败初始化在本工具链报 E0658，沿用已有 `once_cell`，无新依赖。

RPC still parses 219 syntax trees and visits 32,986 calls. The second invocation measures copying a warm result only. Three checks read the existing stripped Provider view and two controls clone it. DOM needs literals. Missing optional parents do not become successful declarations. Only complete nonempty inventories survive in one fixed test process. Restart after edits. Explicit inputs and fixtures stay independent. The existing `once_cell` supports retry where the standard library returned E0658.

[调用点 / Call sites](2026-12-13-core-source-scan-performance/callers.tsv) 记录基线行号。42 个历史遍历入口按编译根相对路径或回退路径尽力读取，14 个严格入口使用显式根、拒绝空集、别名和读取错误，另有 14 个间接检查。最后一列列出文件内的词法调用，不能当作运行次数。

The inventory uses baseline lines. It separates 42 best-effort walks, 14 strict explicit-root walks and 14 indirect checks. The last column records lexical calls per file. `P` strips literals from path-aware production code, `L` preserves lines, `K` keeps literals, `C` strips comment lines, `raw` keeps production text, `tests` selects tests and `all` includes both. `inline`, `inline-lines` and `inline-comments` omit parent checks. Mixed rows use multiple views.

两版长度分帧输出逐字节相同，共 210,824,343 字节，包括路径、文本视图、行号、错误、460 个 RPC、36 个事件生产点和零个未知接收者。临时目录名进入诊断，跨运行摘要会变化。唯一单列的差异是文件首 BOM 后的测试专用 `skip`，旧版错误收录，新版剔除。LF 与 CRLF 均测试。新增未登记 RPC、接收者遮蔽、删除清理、手写前缀截断四项破坏均以 101 退出并命中指定诊断，恢复后均为 0。Core 与协议分别注入非法 UTF-8，空集及失败均未发布，修复后并发读取成功。

The length-framed streams matched byte for byte, including origins, line-preserving views, errors, 460 RPCs, 36 producers and zero unknown receivers. Temporary paths affect hashes across runs. The BOM fixture separately asserts removal of the former test-only false positive with LF and CRLF. Four mutations triggered the expected diagnostics and recovered after restoration. Invalid UTF-8 in either tree and empty input prevented publication, followed by successful concurrent recovery.

隔离 Chrome 与真实 Gateway、Provider 验证了失效第二项不写入、无事件，正常两项写入 ALPHA 和 BETA。三个只控制连接均为零二进制帧。撤销回执、接管 3→4、拒绝代理、断线、导航降权、目标关闭、旧页切换失败与兄弟页写入通过。此轮无内部代次或旧目标 IPC Evaluate 的仪表证明。未涉及删除、凭据、原生读取和 MCP 路径。

The live form control left a stale second input untouched and emitted no events, then filled two live inputs. All three control-only sockets received zero binary frames. Revocation, takeover, agent denial, disconnect, navigation demotion, target closure, failed old-tab switch and sibling mutation passed. Internal epochs and old-target IPC Evaluate were uninstrumented. Deletion, credentials, native reads and MCP were outside the changed paths.

## 改动规模与复现 / Size and reproduction

[历史分类脚本输出 / Historical classifier](2026-12-13-core-source-scan-performance/lines-code.json) 对比基线和受测提交，测试 Rust +311/−102，其他 Rust +100/−61。其他 Rust 包含未按测试条件编译的共享扫描器，分类是源码估计。两者合计净增 248 行。新增完整性追踪、独立入口和回归保护超过了删除的重复实现。相对路径、失败和文本契约不同，保留两个遍历入口。

The historical classifier estimates test and other Rust by source location. The shared scanner also compiles outside tests. Net Rust grew by 248 lines as completeness tracking, standalone wiring and regression tests outweighed removed duplication. The two walkers retain different path, failure and text contracts.

按交接初始化三棵新工作树与子模块。在包含本报告的候选根使用 Bash、Python 3.10+、Rust 1.99.1、ffmpeg 和 Chrome。复跑写入各树的 `target/evidence`。单独执行过各阶段，`verify.sh` 合并了构建、库测试和名单检查。保留运行目录，避免覆盖旧证据。

Initialize three fresh sibling worktrees with their pinned submodules as in the handoff. Run from the checkout with this report. Use Bash, Python 3.10+, Rust 1.99.1, ffmpeg and Chrome. The commands consolidate separately executed phases. Use new trees to preserve old evidence.

~~~bash
set -euo pipefail
run="$PWD/docs/superpowers/runs/2026-12-13-core-source-scan-performance"
prior="$PWD/docs/superpowers/runs/2026-12-12-core-regression-closure"
b=../core-source-scan-base
m=../core-source-scan
export PYTHONDONTWRITEBYTECODE=1
(cd "$b" && bash "$run/verify.sh")
(cd "$m" && bash "$run/verify.sh" --build-only)
bash "$run/verify.sh"
python3 "$run/test_compare.py"
python3 "$run/compare.py" "$b" .
python3 "$run/diff.py" "$b" .
python3 "$run/controls.py" "$b" .
python3 "$run/profile.py" "$b" "$m" .
e=target/evidence
cp "$b/$e/aleph-browser-provider.bin" "$e/scan-base-bin.txt"
cp "$e/aleph-browser-provider.bin" "$e/scan-new-bin.txt"
(
  export HOME="$(mktemp -d "$HOME/.ac-XXXXXXXX")" ALEPH_HOME="$(mktemp -d "$PWD/target/home-XXXXXXXX")"
  RUST_MIN_STACK=33554432 python3 "$prior/scan.py" "$b"
  python3 "$run/measure.py" "$b" "$m" .
  python3 "$run/measure.py" "$b" . --groups events --output "$e/events-repeat.csv"
)
python3 "$prior/line_counts.py" "$(git rev-parse bf02e55368)" "$(git rev-parse 44b4c1d88b)"
export CARGO_TARGET_DIR="$PWD/target/verification" CARGO_BUILD_JOBS=1 PROPTEST_CASES=1024
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256 CARGO_PROFILE_DEV_DEBUG=0
cargo test --locked -p alephcore --features test-helpers --test gateway_method_census
cargo test --locked -p alephcore --lib -- method_census source_census
python3 -m unittest discover -s scripts -p test_check_core_regressions.py
CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o "$e/harness-budget"
"$e/harness-budget"
d="$CARGO_TARGET_DIR/debug/deps"
tf=$(PYTHONPATH="$run" python3 -c 'import diff,pathlib; print(diff.dependencies(pathlib.Path.cwd())["tempfile"])')
CARGO_MANIFEST_DIR="$PWD" CARGO_PKG_NAME=alephcore rustc --edition=2021 --test src/utils/source_scan.rs -L "dependency=$d" --extern "tempfile=$tf" -o "$e/scan"
"$e/scan"
cargo fmt --all -- --check
git diff --check bf02e55368
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-browser-provider --bin aleph-browser-provider
bin="$CARGO_TARGET_DIR/debug"
chrome='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
for check in "$prior/fill.py" qa/browser_live/provider_authorization.py; do
  scratch=$(mktemp -d "$HOME/.ac-XXXXXXXX")
  HOME="$scratch" ALEPH_HOME="$(mktemp -d "$PWD/target/home-XXXXXXXX")" python3 "$check" \
    --server "$bin/aleph-server" --provider "$bin/aleph-browser-provider" --chrome "$chrome" --scratch-dir "$scratch"
done
~~~

Debian 使用隔离源码副本，工具链和媒体工具已就绪。分流运行并用本仓库校验器检查。 / On Debian use an isolated source copy with the toolchain and media tools installed. Keep stderr separate and check stdout.

~~~bash
set -euo pipefail
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256 CARGO_PROFILE_DEV_DEBUG=0
export RUST_MIN_STACK=33554432 PROPTEST_CASES=1024 CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup"
mkdir -p "$PWD/home"
HOME="$PWD/home" cargo test --locked --offline -p aleph-browser-provider --lib -- --test-threads=1 >linux.log 2>linux.err
python3 scripts/check_core_regressions.py provider linux.log --platform Linux
~~~
