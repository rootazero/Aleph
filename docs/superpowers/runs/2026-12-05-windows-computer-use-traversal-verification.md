# Windows Computer Use 遍历验证 / Windows Computer Use traversal verification

基线为 `d1db4300b75665466b4bcce40904b289d3f8c58e`，候选为 `refactor/windows-computer-use` 上的实现 `916a8d6d1e`。六个参考项目的固定版本、代码锚点和取舍见[设计](../specs/2026-12-04-windows-computer-use-traversal-design.md)。 / The comparison uses baseline `d1db4300b75665466b4bcce40904b289d3f8c58e` and implementation `916a8d6d1e` on `refactor/windows-computer-use`. See the [design](../specs/2026-12-04-windows-computer-use-traversal-design.md) for the six pinned reference projects, code anchors, and trade-offs.

## 原生对照 / Native comparison

两版使用同一台 Windows x64 主机（系统构建号 28000，Intel Family 6 Model 186，18 个逻辑处理器），用 Rust 1.99.1 `x86_64-pc-windows-msvc` Release 构建。基线只叠加计时和测试夹具，保留基线生产代码。 / Both builds used the same Windows x64 host (OS build 28000, Intel Family 6 Model 186, 18 logical processors), Rust 1.99.1 `x86_64-pc-windows-msvc`, and the Release profile. The baseline used the same timing and fixture code with its original production implementation.

| 场景 / Case | 每版样本 / Samples per build | 基线中位数（范围） / Baseline median (range) | 候选中位数（范围） / Candidate median (range) | 结果 / Outcome |
|---|---:|---:|---:|---|
| 80 个额外子控件，精确窗口观测深度 0 / Exact-window depth cutoff with 80 extra controls | 20 | 410.310 ms (355.297–497.398) | 27.751 ms (15.586–36.194) | 基线中位延迟是候选的 14.79 倍。两版均返回根、节点数 1 和截断标记。 / Baseline median latency was 14.79× the candidate's. Both returned the root, a node count of 1, and a truncation flag. |
| 双窗口引用、按钮调用、中文编辑、回读和关闭检查 / Two-window reference, invocation, CJK edit, readback, and closure | 10 | 1.003 s (0.849–1.345) | 1.033 s (0.883–1.562) | 候选中位数高 3.0%，范围重叠。两版全部断言通过。 / Candidate median was 3.0% higher with overlapping ranges. All assertions passed on both builds. |

宽窗口测试先验证能读到 80 个额外控件，再在进程内仅计 `query_window_observation`。进程按基线、候选、候选、基线启动，每进程一次预热、十次计时。完整场景每版预热一次，随后交替首发版本，每次计时覆盖整个测试进程。测量期间同机正在编译 Core 测试。 / The wide test first confirms the 80 extra controls and then times only `query_window_observation` within the process. Processes run baseline, candidate, candidate, baseline, with one warmup and ten measured calls each. The complete scenario warms each build once, alternates which build goes first, and measures the full test process. The host was compiling the Core tests during this run.

深度边界现在只探测第一个子控件，无需读取其属性。此前遍历在已有足够证据报告截断后仍继续枚举兄弟控件。延迟结果适用于这个夹具与深度边界。 / At the depth boundary, Windows now probes the first child once without requesting its properties. The previous traversal kept enumerating siblings after it already had enough evidence to report truncation. The measured latency applies to this fixture and depth boundary.

<details>
<summary>原始样本，单位 µs / Raw samples in µs</summary>

| 场景 / Case | 基线 / Baseline | 候选 / Candidate |
|---|---|---|
| 宽窗口，第一轮 / Wide, first process | 405297, 374163, 392732, 396151, 355297, 468132, 437000, 447183, 420148, 431795 | 24665, 24948, 30005, 32317, 30471, 18692, 24541, 29964, 21175, 32319 |
| 宽窗口，第二轮 / Wide, second process | 420596, 409083, 412553, 497398, 381369, 411537, 380505, 398177, 417276, 376248 | 28505, 33200, 28983, 23732, 35482, 36194, 26996, 19116, 18131, 15586 |
| 完整场景 / Full scenario | 1011941, 993160, 1245184, 921853, 1236975, 1344597, 923711, 848734, 1015658, 952600 | 1561875, 1092259, 1193443, 964118, 1153005, 953264, 983466, 882838, 941528, 1082033 |

</details>

## Windows Gateway 配对验证 / Paired Windows Gateway verification

在独立的 `ALEPH_HOME` 和回环端口上，启动 Windows `aleph-server` 与最终 Release companion。安装树继承当前账户的可信 ACL，Gateway 按 protocol 1 清单和 SHA-256 校验后启动 companion。测试通过实际 WebSocket API，夹具持有同一进程内两个真实 Win32 窗口。 / A Windows `aleph-server` and the final Release companion ran with a private `ALEPH_HOME` and loopback port. The staged installation inherited the operator's trusted ACL, and the Gateway launched the companion after checking its protocol 1 manifest and SHA-256. The test used the real WebSocket API and two owned Win32 windows in one process.

| 请求 / Request | 实测结果 / Observed result |
|---|---|
| 未配对的 `capabilities.desktop.session.open` / Unpaired session open | `pairing_required`，companion 未启动。 / The companion remained cold. |
| 配对后 `snapshot` / Paired snapshot | 返回选中窗口的 HWND、夹具 PID 和该窗口的专属按钮。 / Returned the selected HWND, fixture PID, and its unique button. |
| 配对后 `verify` / Paired verify | 目标按钮在正确窗口返回 `satisfied`，在同进程相邻窗口返回 `unknown`，原因为 `target_missing`。相邻窗口可验证自己的按钮。 / The target was `satisfied` in its own window and `unknown` with `target_missing` in the sibling. The sibling verified its own button. |
| 错误 PID 与有效 HWND / Wrong PID with a valid HWND | `window_scope_unsupported`。 |
| 关闭会话和 Gateway / Session and Gateway shutdown | 确认 companion 为该 Gateway 的子进程，且从校验过的安装树启动。会话关闭，Gateway 返回 0，子进程已回收。 / The verified install supplied the companion, its parent was the Gateway, the session closed, the Gateway exited 0, and the child was reaped. |

## 回归和范围 / Regression coverage and size

Core 基线的测试目标在浏览器恢复分类的穷举匹配处触发 `E0004`。先在测试匹配中补齐 `CdpOutcomeUnknown` 的 `EngineOnly` 分类，再重试桌面回归。 / The Core baseline test target hit `E0004` in an exhaustive browser recovery match. The desktop rerun first added the `EngineOnly` classification for `CdpOutcomeUnknown` to that test match.

- 基线的 `uia_window_observation_keeps_last_budgeted_node` 在已计数的根未出现在结果中时失败。候选保留根并报告截断。候选 Debug 和 Release 单元测试各 69 通过、2 忽略。5 个自有窗口用例通过，覆盖真实叶窗口、宽树、快照行与树的独立截断、角色查询、作用域及写入回读。确定性测试另验证缺失选择器与导航证据产生的截断、焦点标记，以及匹配父子节点的前序顺序。 / The baseline budget regression failed because the charged root was missing. The candidate returns the root and reports truncation. The candidate passed 69 unit tests with two ignored in each of the Debug and Release profiles. All five owned-window tests passed, covering a real leaf, wide tree, independent row and tree truncation, role queries, window scope, and mutation readback. Deterministic tests cover the published truncation and focus flags for missing selector and navigation evidence, and preorder for matching ancestors and descendants.
- Desktop Bridge AX 协议测试通过 18 项，覆盖结果序列化及兼容行为。Core 桌面组 290 项、Computer Use Provider 组 24 项通过。Core `paired` 筛选的 18 项在设置 `RUST_MIN_STACK=16777216` 后全部通过。默认栈的 `0xc00000fd` 可在同一个测试二进制单独复现。 / All 18 Desktop Bridge AX protocol tests passed, covering result serialization and compatibility. All 290 Core desktop tests and 24 Computer Use provider tests passed. All 18 matches for the Core `paired` filter passed with `RUST_MIN_STACK=16777216`. The default-stack exit `0xc00000fd` also reproduced in the individual test on the same binary.
- `desktop/windows/src/ax.rs` 为 2,111 → 2,278 行，其中新增测试模块占 113 行，模块之外净增 54 行。`desktop/windows/src/automation.rs` 为 350 → 350 行。角色投影移除了递归子树克隆，遍历共用预算准入和子节点导航。 / `desktop/windows/src/ax.rs` grew from 2,111 to 2,278 lines, with 113 lines in the new test module and a net 54 outside it. `desktop/windows/src/automation.rs` stayed at 350 lines. Role projection no longer recursively clones subtrees, and the walks share admission and child navigation.

默认 Core 测试构建与仅调整调试信息的重试均因 LLVM 内存不足退出。单作业、Core 测试关闭调试信息及 256 个代码生成单元的组合完成编译。 / The default Core test build and the debuginfo-only retry ran out of LLVM memory. A single Cargo job, disabled Core test debuginfo and 256 code generation units completed the test build.

```bash
cargo test -p aleph-desktop-windows --locked --lib --test uia_live
cargo test -p aleph-desktop-windows --release --locked --lib --test uia_live
cargo test -p aleph-desktop-windows --release --locked --test uia_live reference_fixture:: -- --ignored --test-threads=1 --nocapture
cargo test --locked -p aleph-protocol --lib desktop_bridge::methods::ax

core_test() {
  cargo test --locked -j 1 --config 'profile.test.package.alephcore.debug=0' \
    --config 'profile.test.package.alephcore.codegen-units=256' \
    -p alephcore --lib "$1" -- --test-threads=2
}
core_test builtin_tools::desktop::
core_test gateway::desktop_capability::provider::
RUST_MIN_STACK=16777216 core_test paired
```
