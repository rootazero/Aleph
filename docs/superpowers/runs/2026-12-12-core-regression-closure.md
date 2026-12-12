# Core 回归验证 / Core regression verification

## 比较范围 / Comparison

从本地 Browser Provider 验收提交 `6829dccf25` 建立独立工作树。候选代码截至 `aea1132662`，参考文档截至 `629660f3cb`。环境为 macOS 27.2.1 arm64、Rust/Cargo 1.99.1。完整资源基线使用原始 Skills 和 Plugins 固定版本。两个子模块中，候选只改动 Skills 的内置说明。保留所有原始检查名。[设计](../specs/2026-12-12-core-regression-closure-design.md) · [计划](../plans/2026-12-12-core-regression-closure.md) · [逐项原因](2026-12-12-core-regression-closure/cases.md) · [实际结果](2026-12-12-core-regression-closure/results.json)

The comparison starts at the locally verified Browser Provider revision on a separate branch. Both Core builds embed both submodules. The only resource change updates the self-skill reference. Use the linked case table for test intent and the results for original names, panic locations, ignore reasons, log digests and per-run outcomes. Platform results here cover this Mac. Hosted CI and other operating systems were not run for this change.

## 整库与顺序 / Full library and ordering

| macOS | 通过 / Passed | 失败 / Failed | 忽略 / Ignored | 时间 / Seconds |
|---|---:|---:|---:|---:|
| 原工作树，资源未初始化 / Previous checkout without resources | 21,715 | 70 | 40 | — |
| 完整资源基线，串行 / Baseline serial | 21,718 | 67 | 40 | 1581.26 |
| 基线原名单 / Baseline focus | 12 | 58 | 0 | 79.20 |
| 候选原名单，32 MiB / Candidate focus | 70 | 0 | 0 | 117.42 |
| 候选串行，128 MiB / Candidate serial | 21,817 | 0 | 40 | 1300.35 |
| 候选默认并发与默认栈 / Candidate defaults | 21,817 | 0 | 40 | 253.05 |
| Browser Provider | 973 | 0 | 5 | 59.64 |

两次整库运行的 21,857 条结果按名称逐项一致。原有 21,825 项全部保留，新增 32 项。40 项忽略的名称和原因逐条相同。原 70 项中的 10 项还在 Provider 整库中按同名验证通过。运行时间含机器负载影响，未用整库用时推断性能。 / Both full runs matched by name and outcome across all 21,857 cases. They retained the 21,825 original names, added 32, and kept all 40 ignore reasons and names unchanged. The Provider suite passed the ten mapped cases under the same names. Machine load varied, so the suite durations do not establish a speedup.

[辅助检查及日志摘要](2026-12-12-core-regression-closure/controls.json)记录 CLI 267、CDP 97、Browser Provider IPC 37、Generation API 108、Voice Provider 216 项通过。后两者分别忽略 7 项与 1 项。格式检查、5 项 CI 验证脚本自测及 actionlint 通过，actionlint 未启用 shellcheck 与 pyflakes。 / Supporting checks passed 267 CLI, 97 CDP, 37 Provider IPC, 108 Generation API and 216 Voice Provider cases. The last two suites skipped seven and one respectively. Formatting, five CI checker tests and actionlint passed. Shellcheck and pyflakes were disabled for actionlint.

补齐资源后，原 18、23、27 通过。仅运行原 70 项时多通过 9 项。将前置用例放回同一进程能稳定重现这些差异。每组分别带前置和不带前置，各跑两次。插件组还包含一个与前置无关的 Dream 失败。下表给出每轮的失败数。[复跑顺序脚本](2026-12-12-core-regression-closure/order.py) · [逐轮记录 / Order controls](2026-12-12-core-regression-closure/order.json)

Resources alone restored cases 18, 23 and 27. The focused run also passed nine cases affected by process state. Repeat each pair twice in fresh processes. The plugin group includes one independent Dream failure. Entries below count failed tests per run, first without and then with the predecessor.

| 进程状态 / Process state | 基线 / Base | 候选 / Candidate |
|---|---:|---:|
| Loop 注册 / Loop selector | 0 → 1 | 0 → 0 |
| 插件发现与内联命令 / Plugin discovery and inline commands | 1 → 7 | 0 → 0 |
| Spend 策略 / Spend policy | 0 → 2 | 0 → 0 |

## 真实行为 / Live checks

Gateway 构建在 `fd84c87995` 启动，后续修改是技能文件写入和测试，不涉及以下四条 Gateway 链路。这里使用该次构建的二进制。 / The Gateway build started at `fd84c87995`. The later manifest writer and test edits did not touch the four exercised Gateway paths. These results use that build.

- **批量填写 / Batch fill.** [真实工具脚本](2026-12-12-core-regression-closure/fill.py)在同一页面移除第二个输入框后调用 `browser_fill_form`，直接从隔离 Chrome 读回第一个输入框。基线返回失效引用，第一项却从 `initial` 变为 `ALPHA` 并触发一次输入。候选保留 `initial`，输入事件为 0，两个引用均有效时写入 `ALPHA`、`BETA`，共 2 个输入事件。写入过程中页面仍可变化，已完成的操作没有事务回滚。 / The fixture removes the second field, calls the tool through the Gateway and reads the first field independently from Chrome. The old tool reported a stale second ref after changing the first value and dispatching an input event. The candidate preserved `initial` with no input events, and wrote `ALPHA` and `BETA` with two events on the valid path. Preflight cannot roll back writes if the DOM changes during execution.
- **原生读取 / Native reads.** [原生探针](2026-12-12-core-regression-closure/native.py)在 Chrome 158.0.8127.109 与 Obscura v0.2.7 的临时目录运行。两个引擎的读取均保持 getter 计数 0、原始值不变，显式读取对照均调用一次并改写值。Obscura 首次快照未覆盖末尾节点，3 次子树读取找到了该节点。 / Both engines preserved page values with zero getter calls. A deliberate getter read changed each value once. The Obscura control reached a deep input with three subtree reads after a capped snapshot omitted it.
- **语音 / Voice.** [双端点脚本](../../../qa/standalone_generation_probe.py)使用回环地址和虚构密钥。基线在地址和类型不匹配时各发出 1 次请求，别名探测成功后已存验证状态仍为假。候选两种不匹配的请求数均为 0，别名探测向保存地址发出 1 次请求并写回成功状态。 / The baseline sent one request for each mismatch and did not persist successful verification under an alias. The candidate sent no mismatched requests, and verified the alias with one request to the saved endpoint. The check also verifies the inline draft key independently of the saved key.
- **删除 / Deletion.** [独立 IPC 探针](../../../qa/standalone_memory_delete_ipc.py)使用临时 Gateway、CLI、绑定身份与实际记录。目标冲突、缺少端点、未绑定 WebSocket、已绑定删除及提交后丢失回执五项通过。丢失回执时仅提交一次，CLI 报告结果未知。 / The probe checks target conflict, an unavailable IPC endpoint, unbound WebSocket rejection, bound deletion and a dropped reply after commit. The last outcome remains unknown to the CLI and must not trigger a retry.
- **授权 / Authorization.** [真实浏览器脚本](../../../qa/browser_live/provider_authorization.py)在三种控制权限下各观察到 0 个二进制画面帧，撤销结束画面且旧凭据被拒。接管从 3 变为 4，Agent 收到 `HumanHasControl`，断线后同一修改成功一次。导航后旧流关闭，目标销毁后切换返回 `TabNotFound`，兄弟页面仍可操作。本次使用原生产协议，未启用内部 epoch 插桩。 / Each of three control-only sockets received zero binary frames. Revocation and navigation ended old streams and invalidated their credentials. Take advanced 3 to 4, blocked the Agent, and disconnect restored mutation. The destroyed tab could not be selected and the sibling remained writable. This run did not use the internal epoch instrumentation.

## 复核与边界 / Review and limits

独立审阅指出页面 getter、副作用前的批量校验、RPC 接收者遮蔽、会话退役检查、团队删除归属、真实 MCP 撤回、语音密钥与别名、快捷命令依赖及嵌套测试输出等问题。修正后保留错误接收者、错误元数据、遗漏清理、越权访问、失效引用、截断输出等反例。基于语法树和词元的守卫不证明完整控制流。工具构造、权限与运行状态仍由 Core 和原能力来源裁定。

Independent reviews led to additional controls for page getters, partial writes, shadowed RPC receivers, lifecycle cleanup, team ownership, MCP withdrawal, credentials, aliases, isolated slash execution and nested test output. Source checks do not prove full control flow. Core and the existing capability owners still control admission and runtime state.

基线的 cron 创建用例在 2 MiB、32 MiB 栈上均中止，128 MiB 可通过。默认并发全量还在 ACP 提示用例中止。将跨作用域传递的大型 Future 固定在堆上，合并终端操作的重复分支，保留请求作用域及日志所有权。候选在 2 MiB 与 32 MiB 均通过，9 组默认栈探针全部通过。

The baseline cron fixture aborted at 2 and 32 MiB and passed at 128 MiB. The default suite also aborted during an ACP prompt. Heap-pinning large scoped futures and sharing the terminal dispatch path preserved request scopes and journal ownership.

默认并发还暴露了技能创建竞态。中间版本四个用例重读新建文件时找不到 YAML 头。用只读文件注入延迟错误，单独执行旧写法得到错误的成功结果，等待 `flush` 后能捕获失败。另一个路径告警用例在整库失败，和五个日志用例一起跑 32 轮未重现。现由独立进程执行同一组告警断言。候选 32 轮均通过。技能管理和模型目录合跑 12 轮，每轮 36 项通过。

Four authoring tests on an intermediate build reloaded a manifest before its YAML header became visible. A read-only file reproduced a deferred write error that surfaced only after flushing. The path warning assertion failed in a full run but passed 32 times alongside five log capture cases. All 32 runs with an isolated child passed. The combined discovery and skill management tests passed 36 cases in each of 12 runs.

中间版本的默认并发整库为 21,811 通过、5 失败、40 忽略，原 70 项均通过。除 3 个技能创建失败和 1 个缺失告警，模型目录用例的第二个调用返回了 `Superseded`。后续一次并发整库为 21,815 通过、2 失败、40 忽略，出现模型目录等待请求超时与 OAuth 等待者二次刷新。两个测试进程内共享的状态分别是全局配置修订号与按服务商名记录的路由版本。OAuth 续期单跑 6 轮通过，混合 89 项时续期失败 4 轮，默认服务商晋升失败 6 轮。最终为相关场景使用独立子进程，保留每个场景内部的并发，删除原有场景级重试。修正后 89 项混合测试连续 6 轮全过。未改变产品的失效判断。另一次探针使用长度 81 的 `HOME`，Unix 套接字超过 macOS 路径限制。相同二进制改用长度 16 的临时目录通过。将 `HOME` 设在 `/tmp` 时，Seatbelt 已授权该目录，安全反例无法建立，70 项中有 1 项拒绝运行。改为用户目录下的 29 字符独立子目录，两项均通过。长路径限制仍存在。

The intermediate concurrent run passed all 70 original cases but failed five others, including three manifest reloads, one missing warning and a superseded second caller. A later run failed in discovery and OAuth. Independent tests shared a global revision and provider-keyed route epochs. The renewal case passed six times alone but failed four times alongside related handlers, and promotion failed in all six mixed runs. The affected scenarios now run in fresh processes while retaining internal concurrency. The prior retry loops were removed. All 89 handler tests passed in each of six mixed runs. Production invalidation is unchanged. A separate diagnostic probe showed that an 81-character home exceeded the Unix socket path limit. The same test passed with a 16-character home. Seatbelt already permits `/tmp`, invalidating the negative witness and failing one of the 70 checks. Both checks passed with a 29-character fixture under the user directory. The OS length limit still applies.

## 测量 / Measurements

同机交替执行 Provider 中原名单对应的 10 项测试。每版预热一次，正式各 10 轮，每轮 10 项命中、退出码为 0。计时包括进程启动与扫描。p50 为中位数，p95 取最近秩，10 个样本时为最大值。构建使用相同测试参数、独立目标目录。[原始样本](2026-12-12-core-regression-closure/scan.csv) · [脚本](2026-12-12-core-regression-closure/scan.py)

Alternate the ten corresponding Provider tests in the two checkouts after one warmup each. All 20 measured processes passed exactly ten cases. Wall time includes process startup. With ten samples per version the nearest-rank p95 is the maximum. These data do not establish a speedup.

| 项目 / Metric | 基线 / Base | 候选 / Candidate |
|---|---:|---:|
| p50 ms | 544.922 | 575.652 |
| p95 ms | 690.646 | 692.940 |
| 工具数 / Tools | 64 | 64 |
| 工具 Schema 字节 / Schema bytes (limit 104,185) | 105,341 | 102,390 |

[代码量脚本](2026-12-12-core-regression-closure/line_counts.py)使用 Git 零上下文差异与 Rust 语法树识别测试项，计算至 `629660f3cb`，包含空白与注释，不含本收据和附件。[分文件结果](2026-12-12-core-regression-closure/lines.json)中 other_rs 是剔除识别出的测试后剩余 Rust，属生产侧估计口径。Skills 子模块另改一行。未达到 100 倍性能或代码减半目标。

Count physical lines through the candidate commit, excluding this receipt and its attachments. Test paths and test items are identified syntactically. Remaining Rust approximates production changes. The Skills repository replaced one documentation line. Neither the 100× target nor the halving target was achieved.

| 类别 / Category | 新增 / Added | 删除 / Removed | 净增 / Net |
|---|---:|---:|---:|
| Rust，测试外 / Other Rust | 1,030 | 639 | 391 |
| Rust 测试 / Test Rust | 4,209 | 2,473 | 1,736 |
| CI 与 QA / CI and QA | 400 | 1 | 399 |
| 设计、计划、参考文档 / Design, plan and references | 259 | 15 | 244 |
| Gitlink | 1 | 1 | 0 |

## 复验入口 / Reproduction

本地子模块提交 `eaf2d59234501b91021bd826a0f8a941b7a94da3` 尚未发布。新环境需要原始父提交 `6c90f1b707378788e62db94ee00732f7b7feaa37` 和[增量包](2026-12-12-core-regression-closure/skills.bundle)。已在缺少新提交的独立克隆中验证导入与文件一致性。若子模块已就绪，直接核对版本。请勿从未发布的远端引用推断 CI 状态。

The Skills commit is local. A fresh checkout needs the parent and the included incremental bundle before recursive checkout. A separate clone with the parent but without the child verified the bundle and reproduced the same file. These commands assume a clean, isolated checkout with both submodules cloned. Neither repository was pushed.

~~~bash
ev=docs/superpowers/runs/2026-12-12-core-regression-closure
if ! git -C skills cat-file -e "$(git rev-parse HEAD:skills)^{commit}"; then
  git -C skills bundle verify "$PWD/$ev/skills.bundle"
  git -C skills fetch "$PWD/$ev/skills.bundle" refs/heads/codex/core-regression-fetch-docs
fi
git submodule update --init --recursive -- skills plugins
git submodule status -- skills plugins
mkdir -p target/evidence target/verification-home
export CARGO_TARGET_DIR="$PWD/target/verification" ALEPH_HOME="$PWD/target/verification-home"
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256
export CARGO_PROFILE_DEV_DEBUG=0 PROPTEST_CASES=1024
cargo build --locked -p aleph-sandbox-provider
export ALEPH_TEST_SANDBOX_PROVIDER="$CARGO_TARGET_DIR/debug/aleph-sandbox-provider"
set -o pipefail
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$(mktemp -d "$HOME/.ac-XXXXXXXX")"
export ALEPH_HOME="$PWD/target/accepted-home-default"
mkdir -p "$ALEPH_HOME"
env -u RUST_MIN_STACK cargo test --locked -p alephcore --lib | tee target/evidence/candidate-default.log
export ALEPH_HOME="$PWD/target/accepted-home-serial"
mkdir -p "$ALEPH_HOME"
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=1 | tee target/evidence/candidate-serial.log
RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib -- cron_manage_create_is_visible_to_rpc_with_its_creators_scope
python3 scripts/check_core_regressions.py core target/evidence/candidate-default.log --platform macOS
cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1 | tee target/evidence/provider-new.log
python3 scripts/check_core_regressions.py provider target/evidence/provider-new.log --platform macOS
cargo test --locked -p aleph-cli
for package in aleph-cdp aleph-browser-provider-ipc aleph-generation-api aleph-voice-provider; do
  cargo test --locked -p "$package" -- --test-threads=1
done
cargo build --locked -p alephcore --bin aleph-server
cargo build --locked -p aleph-cli --bin aleph
cargo build --locked -p aleph-browser-provider --bin aleph-browser-provider
bin="$CARGO_TARGET_DIR/debug"
python3 qa/standalone_memory_delete_ipc.py --server "$bin/aleph-server" --cli "$bin/aleph"
python3 qa/standalone_generation_probe.py "$bin/aleph-server"
chrome='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
for check in "$ev/fill.py" qa/browser_live/provider_authorization.py; do
  python3 "$check" --server "$bin/aleph-server" --provider "$bin/aleph-browser-provider" --chrome "$chrome"
done
OBSCURA_PROBE_BIN="$OBSCURA_027" python3 "$ev/native.py"
python3 "$ev/line_counts.py" 6829dccf25 629660f3cb
~~~

使用计划中 Task 0 的 `run_group` 在两个检出中各跑 70 项，分别保留 `exact70.log` 和 `candidate-focus70.log`。原始完整基线保存为 `full.log`。在各版本根目录运行对应测试，使用独立的 `ALEPH_HOME`。汇集日志后运行 [compare.py](2026-12-12-core-regression-closure/compare.py)。原始日志和本机二进制保存在本工作树 `target/evidence/` 中，不随 Git 发布。

Use the plan's exact selection in each checkout. Collect the three logs above with the candidate suite logs under a single evidence directory. For order controls, run the corresponding binary in each source tree. Before the scan comparison, write the absolute paths of the two Provider libtest binaries to `scan-base-bin.txt` and `scan-new-bin.txt` in that directory. Pass the baseline checkout path to the scan script. Local runtime versions were websockets 16.0, Pillow 12.3.0, tree-sitter 0.25.2 and tree-sitter-rust 0.24.2. Set OBSCURA_027 to the v0.2.7 executable.

~~~bash
python3 "$ev/order.py" target/evidence --label base --run target/evidence/base-lib
python3 "$ev/order.py" target/evidence --label candidate --run target/evidence/candidate-lib
python3 "$ev/compare.py" target/evidence
python3 "$ev/scan.py" "$BASE_CHECKOUT"
~~~
