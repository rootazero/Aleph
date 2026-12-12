# 浏览器权限与格式验收 / Browser grants and workspace formatting

本次比较 `1da04e12d6` 与 `42dea3c4b3`。Core 计时版本为 `17252df176`，Provider 计时版本为 `8998dd701a`。两者与最终版的 Rust 差异仅涉及 Gateway 帧权限测试。上轮验收的 `fb9c900435` 只用于核对格式统计。范围见[设计](../specs/2026-12-12-browser-issuer-fmt-design.md)与[计划](../plans/2026-12-12-browser-issuer-fmt.md)。

Compare `1da04e12d6` with `42dea3c4b3`. Measurements used `17252df176` for Core and `8998dd701a` for the provider. Only Gateway frame tests changed in Rust after those builds. The earlier `fb9c900435` revision is a third data point for formatting only. See the [design](../specs/2026-12-12-browser-issuer-fmt-design.md) and [plan](../plans/2026-12-12-browser-issuer-fmt.md).

## 行为与证据 / Behavior and evidence

基线首次筛选后，五个失败用例各自单独运行三次，15 次均复现。随后重新编译起点，串行运行同一筛选，再次得到 156 项通过和 5 项失败。

The first baseline run yielded five failures. Each reproduced three times in isolation. Rebuilding the starting revision and running the same serial filter returned 156 passes and the same five failures.

| 范围 / Scope | 复现 / Observation | 自动检查 / Regression check |
|---|---|---|
| 普通签发 / Ordinary grants | LLDB 跟踪到空请求被拒，随后仅含 `HumanInput`、`Navigate` 的请求在 `grant.rs` 成功。旧断言仍要求拒绝。 / LLDB showed the empty request denied and the control-only request minted after `2b84fc3edb` expanded the allowlist. | 三种权限的 8 个子集逐项核对，分别加上 `CaptureElement` 后全部拒绝。 / Test all eight subsets and reject all eight variants containing capture. |
| 资源 / Resources | `ManagedTool` 与 `NotManaged` 组合返回 `InvalidDraft`。 / The fixture paired a managed source with missing provenance. | 保留非法来源和原绑定变更拒绝，另建合规目标并验证批准前后、用户、会话及关闭。 / Reject invalid provenance and identity changes. Check approval, ownership, session and closure on a separate valid target. |
| 期限 / Expiry | 测试辅助入口饱和计算使溢出变成有效期限。 / The relative test helper saturated on overflow. | 检查毫秒转换与加法，保留绝对截止时间、资源与策略上限。 / Check conversion and addition, then enforce the absolute deadline and both caps. |
| 登记 / Registration | 同一所有者重复登记返回既有代次。 / Repeated registration returned the existing epoch. | `fresh == false`，跨会话同名目标隔离，旧租约无法撤销替代登记。 / Verify idempotence, session isolation and stale lease rejection. |
| 断开 / Disconnect | Provider 在 `8cdb5e9a6e` 已保留目标，Core 测试替身却返回 `browser target control is closed`。 / The Core test owner diverged from the provider. | 同一测试在两端检查控制失效、路由保留与继续操作。 / Run the same test in both packages. Also cover reacquisition and stale releases. |
| 释放后销毁 / Destruction after release | 独立审阅发现控制记录已移除的情况。新增断言使真实 Provider 测试出现 `destroyed target mutation started after release`，56 通过、1 失败、1 忽略。 / The new test proved that an operation ran after the provider had processed destruction. | 在原状态锁内检查 `destroyed`。已销毁的目标返回 `TabNotFound`，其他目标与全局操作继续。Provider 57 通过、1 忽略，单独重复 10/10 通过。 / Check recorded destruction before starting a targeted operation. Sibling and profile operations still work. The provider passed 57 with one ignored, plus ten exact reruns. |

### Chrome 与扩展检查 / Chrome and additional checks

[chromium.py](2026-12-12-browser-issuer-fmt/chromium.py) 使用临时用户目录、本地网页和独立调试端口，先打开网页并等待服务端响应，再运行默认忽略的点选测试。基线和候选均通过，视口均为 756 × 469，裁剪图均为 1,545 字节，SHA-256 相同。覆盖绘制元素裁剪和页面变化后拒绝。启动脚本调试期间曾出现页面未加载与产物路径错误，修正后在两版上用同一脚本复验。

The [Chrome driver](2026-12-12-browser-issuer-fmt/chromium.py) opens a loopback page in a disposable profile and waits for its response. After correcting page readiness and the binary path, both revisions passed the normally ignored painted-element crop and changed-page rejection test. Both returned a 756 × 469 viewport and identical SHA-256 for the 1,545-byte crop. This exercise covers selection only.

扩展运行 Provider 整库时，两版均为 950 通过、8 失败、5 忽略。去除线程号后失败段相同。四处明确报告 macOS 的 `provider-containment`，另有 Chromium 启动参数、两项管理器断言和 `src/utils/source_scan.rs` 中 `src/harness/tests/budget.rs` 的登记检查。源码扫描读取当前检出，两处相关文件在两版间没有差异。未改动这些范围外的实现或跳过用例。

Both provider library binaries returned 950 passes, eight failures and five ignored tests. Failure sections matched after removing thread IDs. Four failures explicitly reported macOS `provider-containment`. The others covered Chromium arguments, two manager assertions and a `src/harness/tests/budget.rs` registration in `src/utils/source_scan.rs`. The source scanner reads the checkout. Neither relevant source file changed. These findings are outside the selected live-viewer suite.

## 复验 / Verification

| 检查 / Check | 起点 / Base | 候选 / Candidate |
|---|---:|---:|
| Core 原筛选 / original filter | 156 pass, 5 fail | 162 pass |
| Core 签发子集 / issuer subset | 7 pass, 3 fail | 10 pass |
| 两种传输 / both transports | — | 12 pass |
| Provider live | 57 pass, 1 ignored | 57 pass, 1 ignored |
| Chrome 单跑上述忽略项 / ignored test run separately | 1 pass | 1 pass |

[compare.py](2026-12-12-browser-issuer-fmt/compare.py) 核对同名测试，输入为保留用例名、结果与部分断言的日志摘录。原筛选包含全部 161 项与新增的原生 WebSocket 测试。第二个新增测试在 `browser_provider_viewer`，双传输筛选与原筛选重叠 11 项。两者并集共 163 项。原生测试检查实际 WebSocket 首条消息与后续状态。Provider 的测试检查广播接收和编码，未穿过完整的 Provider 进程与网络连接。在独立实验树中同时移除两处画面权限检查后，两条均因 `HumanInput` 收到画面而失败。恢复检查并移除测量补丁后，另补仅导航、两项控制和仅画面用例。最终两个测试分别重复通过 20 次。独立整分支审阅覆盖至 `f025537730`，后续的用例扩展由主控复验。

[compare.py](2026-12-12-browser-issuer-fmt/compare.py) compares names and results from filtered log extracts. The original filter retained 161 tests and added one real WebSocket check. The transport filter adds the provider test and overlaps on 11 names, giving 163 unique tests. The provider test exercises broadcast reception and encoding only. Disabling both checks in an isolated experiment made each test fail on a control-only frame. After restoration, the final tests added navigation-only, combined control and frames-only cases and passed 20 repeated runs each without instrumentation. Independent branch review covered `f025537730`. The controller reran the expanded tests.

## 实测 / Paired measurements

macOS arm64，Rust 1.99.1，测试构建关闭调试信息，256 个代码生成单元。相同输入和测量补丁，每版各预跑一次，随后交替 AB 与 BA 共 10 对。每次先预热签发与拒绝各 100 次或重连 5 次。计时单位为纳秒，p95 取最近秩。每组记录均通过返回值及计数检查。重连使用真实 Provider 代码与本地模拟 CDP 对端，包含撤销、最后一次释放、重连、绑定与修改。计时不包含真实 Chrome 网络或绘制延迟。

The macOS arm64 builds used Rust 1.99.1, the test profile without debug info and 256 codegen units. Both used the same [patch](2026-12-12-browser-issuer-fmt/bench.patch) and inputs. After one untimed run per binary, [measure.py](2026-12-12-browser-issuer-fmt/measure.py) alternated AB and BA for ten pairs. Each run excluded 100 warm-up calls per issuer case or five reconnects. Every measured case passed its count and result checks. Reconnection covers revoke, release, reacquisition, binding and mutation with the real provider and a local CDP fixture. It excludes Chrome rendering and real network time. Values are ns, with nearest-rank p95.

| 路径 / Case | 每版样本 / n per build | p50 起点 → 候选 / base → new | p95 起点 → 候选 / base → new | 各轮中位数范围 / round p50, base → new |
|---|---:|---:|---:|---|
| 签发 / Issue | 10,000 | 8,084 → 8,041 | 8,500 → 8,375 | 8,000–8,292 → 7,917–8,167 |
| 非所有者 / Deny | 10,000 | 1,041 → 1,042 | 1,125 → 1,125 | 1,000–1,042 → 1,000–1,042 |
| 重连 / Reconnect | 500 | 145,291.5 → 143,833 | 180,292 → 179,292 | 125,500–160,458 → 122,770.5–157,437.5 |

[全部原始样本 / Raw samples](2026-12-12-browser-issuer-fmt/samples.csv.gz)。三组中位数范围都重叠。签发和重连分别只有 6 对的候选中位数更低。没有稳定提速或 100 倍收益的证据。 / All three ranges overlap. Issue and reconnect each had lower candidate medians in six of ten pairs. The results establish neither a consistent speedup nor a 100× improvement.

## 复现 / Reproduction

在项目 `.worktrees/` 下分别检出起点和候选。每个检出单独指定 `CARGO_TARGET_DIR`。先运行无补丁测试。 / Use separate worktrees under `.worktrees/` and a distinct target directory per checkout. Start without instrumentation.

```bash
export CARGO_TARGET_DIR="$PWD/target/reproduction" RUST_MIN_STACK=33554432
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_CODEGEN_UNITS=256
export ALEPH_HOME="$PWD/target/verification-home"
mkdir -p "$ALEPH_HOME"
cargo test --locked -p alephcore --lib -- --test-threads=1 browser::live:: gateway::handlers::browser_viewer:: gateway::server::browser_viewer_ gateway::server::browser_live_runtime::
cargo test --locked -p alephcore --lib -- --test-threads=1 gateway::server::browser_viewer_ gateway::server::browser_provider_viewer
cargo test --locked -p alephcore --lib browser::live::issuer:: -- --test-threads=1
cargo test --locked -p aleph-browser-provider --lib browser::live:: -- --test-threads=1
cargo fmt --all -- --check
cargo fmt -p alephcore -p aleph-cdp -p aleph-desktop -p aleph-desktop-macos -p aleph-desktop-linux -p aleph-desktop-windows -- --check
```

在交付工作树执行，`P` 使用绝对路径。 / Run from the delivery checkout and keep the absolute path `P` for the experiments.

```bash
P="$PWD/docs/superpowers/runs/2026-12-12-browser-issuer-fmt"
python3 "$P/compare.py" "$P"/{fresh-core,core-final,dead-green,transports,no-gates}.txt
python3 "$P/lines.py" 1da04e12d6 42dea3c4b3
python3 qa/browser_live/check_docs.py
python3 qa/browser_live/check_docs.py --self-test
python3 qa/browser_live/check_memory.py --self-test
```

用上面 Provider 运行输出中的测试产物路径运行 `python3 "$P/chromium.py" "$CHROME" "$PROVIDER_TEST"`。测量时在两个临时检出中使用同一 `P`，分别保存 Cargo `Running unittests` 显示的两个二进制路径。 / Run the Chrome command with the executable and the provider test binary. For each disposable checkout, use the same `P` and save the two binary paths printed by Cargo. Run the last command once with all four paths.

```bash
git apply "$P/bench.patch"
CARGO_PROFILE_TEST_INCREMENTAL=true cargo test --locked -p alephcore --lib bench_issue -- --nocapture --test-threads=1
cargo test --locked -p aleph-browser-provider --lib bench_reconnect -- --nocapture --test-threads=1
git apply -R "$P/bench.patch"
python3 "$P/measure.py" "$BASE_CORE" "$NEW_CORE" "$BASE_PROVIDER" "$NEW_PROVIDER" > samples.csv
```

初次基线构建沿用仓库配置的共享忽略缓存，后续显式使用隔离缓存。首次基准曾命中零项，现脚本要求精确命中且样本完整。Core 编译仍有既有警告。CI 工作流只做了本地语法与命令检查，未运行远端矩阵或全量 Core。

The first baseline build inherited the shared ignored Cargo cache. Later builds used dedicated caches. An early run matched zero tests, so the runner checks the exact match and all counts. Core compilation still emits warnings. Validation covered local workflow syntax and commands. The remote matrix and the full Core suite were not run.

## 格式与代码量 / Formatting and physical lines

| 检查 / Check | 差异块 / Hunks | 不同路径 / Spellings | 实际文件 / Files |
|---|---:|---:|---:|
| `fb9c900435` 全仓 / workspace | 188 | 84 | 83 |
| `1da04e12d6` 全仓 / workspace | 159 | 71 | 70 |
| `1da04e12d6` 原 CI 六包 / original six packages | 99 | 53 | 52 |
| 候选全仓与六包 / candidate, both commands | 0 | 0 | 0 |

`tests/../src/gateway/panel_project_context_tests.rs` 与 `src/gateway/panel_project_context_tests.rs` 指向同一文件。两次全仓基线有 66 个共同文件，17 个消失，新增 4 个。`d069be4f30` 只包含起点的 70 个文件。新增的 CI 检查覆盖 Browser Provider 路径并要求两端实际运行断开测试。两条命令的输出检查都拒绝缺少该名称的样本。

Both path spellings resolve to one file. The historical and current baselines share 66 files, with 17 removed and four added. Commit `d069be4f30` covers exactly the 70 current files. The workflow now includes provider paths and requires a passing disconnect test on each side. Both output checks rejected a missing test name.

| 范围 / Scope | 起点 / Base | 候选 / Candidate | 变化 / Delta |
|---|---:|---:|---:|
| 全仓 Rust，4,279 个文件 / all Rust, including vendor and tests | 2,068,429 | 2,069,064 | +635 |
| 设计指定的 27 个文件 / 27 browser files in scope | 18,865 | 19,158 | +293 |
| 其中生产文件非测试部分 / production sections of browser files | | | +35 |
| 其中测试与测试专用实现 / tests and test-only owners | | | +258 |
| 独立格式提交 / formatting commit | | | +342 |
| CI 工作流 / workflow | | | +10 |
| 设计、计划和验收文档 / design, plan and report | | | +263 |
| 参考文档 / reference docs | | | 0 |
| Python 脚本与测量补丁 / scripts and benchmark patch | | | +315 |
| 测试摘录 / extracted test logs | | | +411 |

[lines.py](2026-12-12-browser-issuer-fmt/lines.py) 统计两版路径并集中的 Git 文件内容。生产差异来自 Provider 目标检查 +3、Gateway 帧接收与编码 +38、删除过期签发注释 −6。其余浏览器变更位于测试代码。未达到 Rust 行数减半目标。

[lines.py](2026-12-12-browser-issuer-fmt/lines.py) counts blobs over the union of tracked paths. Production changes include three added provider lines, 38 net lines for Gateway frame reception and encoding and six deleted issuer comment lines. The other browser changes are test code. Rust line count did not halve.
