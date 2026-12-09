# 配对桌面批处理验证 / Paired desktop batch verification

[设计 / Design](../specs/2026-12-09-paired-desktop-batch-design.md) · [CLI 契约 / CLI contract](../../reference/DESKTOP_BRIDGE.md#paired-reference-batches--配对引用批次) · Windows x64、MSVC

## 测量方法 / Method

同一 CLI 构建发送 16 次不同值的 `set_value`。逐步组启动 16 次 `aleph desktop act`，批次组启动一次 `aleph desktop batch`。回环 WebSocket 夹具验证设备握手与有序动作，两个组都等待回执。每组先预热一轮，随后交替调换两组先后顺序，记录 12 轮。p50 取中位数，p95 使用最近排名法。计时包含 CLI 进程、凭据读取、握手、传输和结果解析。真实 Core 审批、原生写入和应用响应通过其他测试覆盖。

The same CLI build sends 16 `set_value` actions with distinct values. The single-action arm starts `aleph desktop act` 16 times. The batch arm starts `aleph desktop batch` once. A loopback WebSocket fixture checks device handshakes and ordered actions, and both arms await receipts. One warmup per arm precedes 12 recorded trials with alternating order. The p50 is the median and p95 uses nearest rank. Timings include the CLI process, credential lookup, handshake, transport, and response parsing. Separate tests cover actual Core approval, native writes, and application effects.

| 传输 / Transport | 逐步 / Single actions | 批次 / Batch |
| --- | ---: | ---: |
| CLI 进程、握手、写入 RPC / CLI processes, handshakes, write RPCs | 16 各 / each | 1 各 / each |
| Debug p50 | 1,404.468 ms | 87.032 ms |
| Debug p95 | 1,557.930 ms | 107.559 ms |
| Debug 最小–最大 / Min–max | 1,314.754–1,557.930 ms | 73.357–107.559 ms |
| Release p50 | 749.657 ms | 43.524 ms |
| Release p95 | 815.754 ms | 63.051 ms |
| Release 最小–最大 / Min–max | 692.629–815.754 ms | 38.592–63.051 ms |

最终 Release 中位数比值为 17.22×，首次 Release 为 16.26×，Debug 为 16.14×。相对基线 `e2b147c76a`，本次涉及的 12 个生产 Rust 路径由 8,304 行增至 9,114 行（+9.8%，含这些文件内的单元测试）。共享断言校验后删除了 `verify_state.rs` 的 47 行本地校验代码。100× 性能和源码减半的愿景在本轮测量中均未达到。

The median ratio was 17.22× in the final Release run, 16.26× in the first Release run, and 16.14× in Debug. Relative to baseline `e2b147c76a`, the 12 touched production Rust paths grew from 8,304 to 9,114 lines (+9.8%, including inline tests). The shared predicate validator replaced 47 removed lines in `verify_state.rs`. This round did not reach the 100× speed or 50% source-reduction aspirations.

<details>
<summary>Release 原始样本 / Raw samples (ms)</summary>

| 轮次 / Trial | 逐步 / Single | 批次 / Batch |
| ---: | ---: | ---: |
| 1 | 724.838 | 40.292 |
| 2 | 692.629 | 46.873 |
| 3 | 754.420 | 43.369 |
| 4 | 749.540 | 45.847 |
| 5 | 794.573 | 41.385 |
| 6 | 758.494 | 63.051 |
| 7 | 704.356 | 39.342 |
| 8 | 732.035 | 38.592 |
| 9 | 749.773 | 58.500 |
| 10 | 769.077 | 43.679 |
| 11 | 815.754 | 54.603 |
| 12 | 738.435 | 41.835 |

</details>

## Windows 原生行为 / Windows native behavior

自有 Win32 两窗口夹具从后台 Edit 控件开始，执行 16 次原生 `ValuePattern.SetValue`，逐步读回确认，另外核对相邻窗口的初始值和两窗的按钮点击次数。两次观测分别耗时 788 ms 和 527 ms。两次实验首次提交前目标均在后台，第一次写入完成后目标进入前台，夹具各收到一次激活消息。每步采样的指针位置相同，相邻窗口的值和按钮计数维持初始值。配对批次复用了这条 UIA 写入路径。焦点行为由控件提供器决定。

An owned two-window Win32 fixture starts with a background Edit control, performs 16 native `ValuePattern.SetValue` calls, checks each readback, and verifies the sibling window’s initial value and both button counts. The two observations took 788 ms and 527 ms. In both, the target was in the background at the first submission boundary and in the foreground after the first write, with one activation message recorded. The cursor positions matched at every step. The sibling value and button counts retained their initial values. Paired batches reuse this UIA path. Focus behavior depends on the control provider.

## 回归验证 / Regression checks

| 范围 / Scope | 结果 / Result |
| --- | --- |
| Desktop 协议 / Desktop protocol | 2 通过 / passed |
| Release CLI | 4 轮均为 5 通过，显式性能用例另行运行 / 5 passed in each of 4 runs, plus a separate measurement run |
| Windows Desktop Debug | 69 个单元用例和 8 个交互用例通过 / 69 unit and 8 interactive cases passed |
| 受管桌面提供器 / Managed desktop provider | 编译成功，无 crate 内置用例 / compiled, with no crate tests |
| Core 桌面聚焦测试 / Focused Core desktop tests | 50 通过 / passed |
| Core 配对相关 / Core paired filter | 完整构建 18 通过，1 忽略。聚焦构建 2 通过，1 忽略 / full build 18 passed, 1 ignored. Focused build 2 passed, 1 ignored |
| Core 内置桌面工具 / Core built-in desktop tools | 290 通过 / passed |

Core 完整测试二进制的 `desktop_` 筛选包含 71 个用例。69 个通过，包括真实 Gateway 的 `desktop_cli_gateway_semantic_loop`。首次运行的新观察缓存用例缺少 Tokio runtime。将它切换为 `#[tokio::test]` 后，保留相同生产代码的聚焦构建中 50 个桌面用例全部通过，包含该缓存用例与真实配对 Gateway。既有 `desktop_ipc_pushes_admitted_events_only_after_negotiation` 在候选版本单独运行三次及本机基线二进制上均失败，均先收到 `presence.joined`，断言预期 `stream.run_accepted`。

The full Core test binary’s `desktop_` filter selected 71 cases. 69 passed, including the real Gateway’s `desktop_cli_gateway_semantic_loop`. The first run of the new observation cache test lacked a Tokio runtime. After switching it to `#[tokio::test]`, all 50 desktop cases passed in a focused build with identical production code, including the cache case and real paired Gateway test. The existing `desktop_ipc_pushes_admitted_events_only_after_negotiation` failed in three isolated candidate runs and the local baseline binary. Each received `presence.joined` where the assertion expected `stream.run_accepted`.

预提交钩子的格式检查在 16 个未修改的文件上失败。严格 Clippy 在未修改的 `shared/protocol/src/loop_wakeups.rs` 触发 `large_enum_variant`。本次修改的 Rust 文件通过目标路径格式检查，补丁通过空白检查。

The pre-commit formatter flagged 16 untouched files. Strict Clippy reported `large_enum_variant` in the untouched `shared/protocol/src/loop_wakeups.rs`. The modified Rust files passed their format check and the patch passed its whitespace check.

## 复现 / Reproduction

```bash
cargo test --locked --offline -p aleph-protocol --lib desktop_capability
cargo test --locked --offline -p aleph-desktop-windows --lib --test uia_live
cargo test --locked --offline -p aleph-desktop-windows --test uia_live -- --ignored --test-threads=1 --nocapture
cargo test --locked --offline -p aleph-cli --release --test desktop_cli
cargo test --locked --offline -p aleph-cli --release --test desktop_cli \
  paired::desktop_batch_transport_measurement -- --ignored --exact --nocapture
RUST_MIN_STACK=16777216 RUSTC_BOOTSTRAP=alephcore cargo rustc --locked --offline -j 1 \
  --config 'profile.test.package.alephcore.debug=0' \
  --config 'profile.test.package.alephcore.codegen-units=256' \
  --config 'profile.test.package.alephcore.incremental=false' \
  --profile test -p alephcore --lib --message-format=json-render-diagnostics -- \
  -Zunstable-options --jobs-backend=1 --jobs-frontend=1
```

Core 构建后，从 `compiler-artifact` 的 `executable` 字段取得测试程序，分别以 `desktop_ --test-threads=2`、`paired --test-threads=2` 和 `builtin_tools::desktop:: --test-threads=2` 运行。Windows Rust 1.99.1 的常规 Core 测试构建在 LLVM 阶段返回内存不足。上述配置只对 Core 测试目标使用串行后端。Windows UIA Release 编译还遇到 `STATUS_STACK_BUFFER_OVERRUN`，原生数据来自通过的 Debug 交互式测试。

After building Core, take the test executable from the `compiler-artifact` event’s `executable` field and run it with `desktop_ --test-threads=2`, `paired --test-threads=2`, and `builtin_tools::desktop:: --test-threads=2`. The regular Core test build on Windows Rust 1.99.1 reported an LLVM out-of-memory error. The command above uses serial code generation for the Core test target. The Windows UIA Release build also hit `STATUS_STACK_BUFFER_OVERRUN`. Native measurements come from the passing interactive Debug suite.

Windows 交互式用例需要活动桌面；其中两个既有诊断用例读取当前前台窗口。批处理原生用例只写自己创建的窗口。macOS 与 Linux 的原生运行范围留待实测。

Windows interactive cases need an active desktop. Two existing diagnostic cases read the current foreground window. The native batch fixture writes exclusively to its own windows. Native macOS and Linux behavior remains unmeasured here.
