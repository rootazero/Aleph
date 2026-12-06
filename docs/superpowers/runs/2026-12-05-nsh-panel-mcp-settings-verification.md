# NSH Panel MCP 设置验收 / NSH Panel MCP settings verification

## 比较范围 / Comparison scope

功能和界面的设计基线是 `4cc118298`。性能和代码量的对照基线是 `0fe5765b0aadf00feddd3a795967a1cb416dd694`。两个 Core 都在同一台 Windows 主机上使用默认功能、`cargo build --locked -p alephcore --bin aleph-server` 和 `CARGO_PROFILE_DEV_DEBUG=0` 构建。每次运行使用独立的 Core 配置目录和 loopback 端口。

The layout and interaction baseline is `4cc118298`. The performance and line-count baseline is `0fe5765b0aadf00feddd3a795967a1cb416dd694`. Both Core builds use the default features, `cargo build --locked -p alephcore --bin aleph-server`, and `CARGO_PROFILE_DEV_DEBUG=0` on the same Windows host. Each run uses an isolated Core profile and loopback port.

主机为 Windows 11 Pro build 28000、Core i9-13900H、20 GiB RAM。工具版本为 Rust `1.99.1`、NSH `0.8.0 (9a8afff)` 和 Chrome `158.0.8127.108`。 / The host runs Windows 11 Pro build 28000 on a Core i9-13900H with 20 GiB RAM. Tool versions are Rust `1.99.1`, NSH `0.8.0 (9a8afff)`, and Chrome `158.0.8127.108`.

[设计 / Design](../specs/2026-12-05-nsh-panel-mcp-settings-design.md) · [实施计划 / Plan](../plans/2026-12-05-nsh-panel-mcp-settings-implementation.md)

## 代码量 / Code size

使用 `git show` 和同一组改动文件统计物理行数。Core 生产代码计到文件末尾 `#[cfg(test)] mod tests` 的前一行。共享控件、共享 Core 支持代码、内联测试和独立测试各自计量。独立测试包括 `App.test.tsx`、`test_support.rs` 与本次修改的三个 QA 脚本。

Physical line counts use `git show` and the same set of changed files. Core production counts stop immediately before each trailing `#[cfg(test)] mod tests` module. Shared controls, shared Core support, inline tests, and standalone tests are counted separately. Standalone tests include `App.test.tsx`, `test_support.rs`, and the three modified QA scripts.

| 范围 / Scope | 基线 / Before | 恢复版 / After | 差值 / Delta |
| --- | ---: | ---: | ---: |
| MCP Panel 页面 / MCP Panel page | 208 | 336 | +128 |
| 共享 Panel 控件和路由 / Shared Panel controls and route | 384 | 412 | +28 |
| MCP RPC 与管理器 / MCP RPC and manager | 1,955 | 1,948 | −7 |
| 共享 Vault 和用量 / Shared Vault and usage | 1,160 | 1,252 | +92 |
| 生产代码合计 / Production total | 3,707 | 3,948 | +241 (+6.5%) |
| Core 内联测试 / Inline Core tests | 770 | 923 | +153 |
| 独立测试与 QA / Separate tests and QA | 7,728 | 7,994 | +266 |

同范围总行数没有达到减半的目标。独立 MCP RPC 和管理器减少 7 行。恢复中英文编辑、状态和确认流程，以及实现可回滚的持久化，增加了 Panel 与共享支持代码。 / The total production count is above the 50% reduction target. The dedicated MCP RPC and manager files lost seven lines. The bilingual editor, state and confirmation flow, and rollback-safe persistence added Panel and shared support code.

## 持久性与故障恢复 / Persistence and failure recovery

在最终 Core（SHA-256 `b5a73aaf988e67bbd00e490daaab9a2b520d9255e73b89df8d8c77d6d929171a`）上，实际 RPC 回放确认了进程重启后的参数数组、凭据遮蔽，以及编辑时留空凭据后 Vault 文件保持不变。参数夹具为 `['--value', 'two words', '']`。

The live RPC replay against the final Core (SHA-256 above) verified the exact argument array after a process restart, credential redaction, and an unchanged Vault file when the credential field was left blank on edit. The fixture arguments were `['--value', 'two words', '']`.

在隔离配置目录分别注入定义写入失败和 Vault 写入失败。定义写入失败时，旧定义和用量文件保持原样，Vault 恢复旧的加密内容，失败的新增也未留下服务。一次失败的编辑产生零次定义文件提交、两次 Vault 文件提交（保存、回滚）和零次用量文件提交。Vault 写入失败时，定义也保持原样。

Separate faults blocked definition and Vault writes in isolated profiles. A failed definition write preserved the old definition and usage files and restored the previous encrypted Vault contents. A failed creation left no definition. A failed edit committed the definition file zero times, the Vault twice (save and rollback), and the usage file zero times. A blocked Vault write left the definition unchanged.

将 MCP Provider 配置为启用时，设置列表、详情、编辑和删除执行后，两版的 Provider 状态均保持 `cold`，活动版本为空。 / With the MCP Provider enabled, the settings list, detail, edit, and delete sequence left both builds `cold` with no active revision.

| 实际回放 / Live replay | 基线 / Before | 恢复版 / After |
| --- | --- | --- |
| 无效新增后的 Vault / Vault after rejected create | 创建文件 / File created | 无文件 / No file |
| 编辑后读回的累计调用 / Usage calls after edit | 0 | 3 |
| 无效新增的定义、Vault、用量提交 / Rejected create commits: definition, Vault, usage | 0 / 1 / 0 | 0 / 0 / 0 |
| 编辑的定义、Vault、用量提交 / Edit commits: definition, Vault, usage | 2 / 0 / 1 | 1 / 0 / 0 |
| 删除的定义、Vault、用量提交 / Delete commits: definition, Vault, usage | 1 / 0 / 0 | 1 / 0 / 1 |

提交次数由 Windows 文件通知统计目标文件新增及原子替换。恢复版在删除时清理仍存在的用量。基线在编辑时已经清除了该记录。 / Windows file notifications counted creation and atomic replacement of the destination files. The restored build clears the surviving usage at deletion. The baseline had already cleared it during editing.

## RPC 延迟 / RPC latency

通过真实 loopback WebSocket `/ws` 连接测量客户端往返时间。每个夹具和 RPC 预热 20 次，再采样 100 次。两版使用相同的定义、参数和用量夹具。非空夹具中，一半服务预置 3 次调用，另一半读回零次。两个构建的响应字节范围相同，1,000 条列表为 201,120–201,121 字节，详情为 262 字节。基线 Core SHA-256 为 `afc4f15d38aa1e0caa19c9bed30a187abd5160c45c021c841b0f9d6f8b73144a`。

Client round trips went through a real loopback WebSocket at `/ws`. Each fixture and RPC received 20 warmups and 100 measured calls. The builds used identical definition, argument, and usage fixtures. Half the definitions in each nonempty fixture had three calls and the rest reported zero. Both builds returned the same byte ranges, with 201,120–201,121 bytes for the 1,000-server list and 262 bytes for detail. The baseline Core SHA-256 is listed above.

| 服务数 / Servers | RPC | p50 前 / Before (ms) | p50 后 / After (ms) | p95 前 / Before (ms) | p95 后 / After (ms) |
| ---: | --- | ---: | ---: | ---: | ---: |
| 0 | `mcp_config.list` | 1.340 | 0.698 | 1.695 | 1.685 |
| 1 | `mcp_config.list` | 2.152 | 2.039 | 2.993 | 2.793 |
| 1 | `mcp_config.get` | 1.277 | 1.160 | 1.739 | 1.790 |
| 100 | `mcp_config.list` | 6.473 | 6.460 | 8.335 | 8.085 |
| 100 | `mcp_config.get` | 1.586 | 1.085 | 2.202 | 1.651 |
| 1,000 | `mcp_config.list` | 51.535 | 39.899 | 68.446 | 57.022 |
| 1,000 | `mcp_config.get` | 2.996 | 1.123 | 5.212 | 1.986 |

1,000 条时，列表 p50 下降 22.6%，详情 p50 下降 62.5%，后者约为基线的 2.67 倍速度。单条详情 p95 增加 0.051 ms。本次样本未达到 100 倍目标。临时测量脚本为工作树忽略目录 `graphify-out/verification/mcp_probe_windows.py`，原始样本记录在 `mcp-baseline-times/results.json` 和 `mcp-feature-times/results.json`。

At 1,000 servers, list p50 fell by 22.6% and detail p50 fell by 62.5%, a 2.67× speedup for detail. Single-server detail p95 increased by 0.051 ms. These samples fell short of 100×. The temporary probe lives in the worktree's ignored `graphify-out/verification/mcp_probe_windows.py`, with raw samples under `mcp-baseline-times/results.json` and `mcp-feature-times/results.json`.

## 界面回放 / UI replay

最终共享 Panel 通过 189 项 NSH 场景和 51 项 Web Host 测试。Windows Remote 实际配对回放在 `2386 × 1615` 物理像素窗口完成新增、编辑与定义回读，验证 Escape 关闭、取消与确认删除及中文空态。保存后的定义由脚本从 Core 的隔离数据目录读回。原始结果和截图位于 `graphify-out/verification/mcp-windows-dialog/`。

The final shared Panel passed 189 NSH scenarios and 51 Web Host tests. The paired Windows Remote replay at `2386 × 1615` physical pixels exercised creation, editing, persisted readback, Escape dismissal, cancellation and confirmation of removal, and the Chinese empty state. The script reads the saved definition from Core's isolated profile. Raw receipts and screenshots are under `graphify-out/verification/mcp-windows-dialog/`.

Chrome 在 `390` 和 `1100` CSS 像素宽度均通过真实配对与 TLS 回放。管理员从 MCP 书签进入后完成新增、编辑、刷新和删除。逐键输入服务名时，输入焦点和单个编辑对话框保持稳定。普通成员收到 `-32000` 管理员权限拒绝，新增按钮禁用。编辑后仍读到三次调用，删除后确认定义与用量均已清理。两种宽度的 RPC 计数一致。

Chrome passed real pairing and TLS replays at `390` and `1100` CSS pixels. The administrator used the MCP bookmark and completed creation, editing, refresh, and removal. Typing the server name one key at a time kept focus in a single editor dialog. A paired member received the `-32000` operator denial and the creation button was disabled. Three calls survived editing, and removal cleared the definition and usage. Both widths produced the same RPC counts.

| 管理员回放 RPC / Administrator replay RPC | 基线 / Before | 恢复版 / After |
| --- | ---: | ---: |
| `mcp_config.list` | 6 | 6 |
| `mcp_config.get` | 3 | 3 |
| `mcp_config.create` / `update` / `delete` | 各 1 / 1 each | 各 1 / 1 each |
| `capabilities.settings.list` | 3 | 6 |
| 合计 / Total | 15 | 18 |

每次成功写入主动刷新 Capability，配置事件也会触发订阅者读回，因此完整回放多三次 Capability 列表请求。基线 Web 包中 MCP 及设置共享源码与对照提交相同，归档构建之后的差异限于聊天模块和测试。回执位于 `graphify-out/verification/mcp-baseline-web-confirmed-{390,1100}/` 和 `mcp-web-verified-{390,1100}/`。

Each successful write refreshes Capability state directly, and configuration events also trigger subscriber readback. The complete replay added three Capability list requests. The baseline Web package matches the baseline commit's MCP and shared settings sources. Later changes after that package was built were confined to chat code and tests. Receipts are under `graphify-out/verification/mcp-baseline-web-confirmed-{390,1100}/` and `mcp-web-verified-{390,1100}/`.

## 验证范围 / Verification coverage

Windows 上构建完整 Core 单元测试二进制时，Rust 编译器耗尽内存。Core 的写入、持久性、凭据与用量结论来自当前构建的服务进程和实测故障注入。全仓 `cargo fmt --all --check` 在基线与恢复版报告相同的 84 条差异记录，涉及 82 处位置。变更的 Rust 文件通过单独格式检查。Aleph Panel、MCP 管理器、Noop 与 NSH 示例的语义图谱已刷新并查询，全仓图谱聚类未完成。

The Rust compiler ran out of memory building the full Core unit-test binary on Windows. Core write, persistence, credential, and usage results come from live Gateway processes and injected failures. The repository-wide `cargo fmt --all --check` reports the same 84 differences across 82 locations on both revisions. The changed Rust files passed a targeted formatting check. The Aleph Panel, MCP manager, Noop, and NSH examples graphs were refreshed and queried. Whole-repository graph clustering remained incomplete.

## 运行方法 / Replay commands

`nsh test interfaces/panel/App.test.tsx` 运行共享 Panel 场景，`nsh check interfaces/panel` 校验类型。打包后，`tls_query_handoff.py` 通过实际配对、TLS 和 Gateway `/v1/ws` 重放浏览器入口。Windows Remote 从同一份 Panel bundle 编译，使用实际配对和 UI Automation 运行。

`nsh test interfaces/panel/App.test.tsx` runs the shared Panel scenarios. `nsh check interfaces/panel` checks types. After packaging, `tls_query_handoff.py` exercises browser entrypoints with real pairing, TLS, and the Gateway's `/v1/ws`. Windows Remote builds from the same Panel bundle and uses real pairing and UI Automation.

```sh
nsh test interfaces/panel/App.test.tsx
node --test interfaces/panel/web/host.test.mjs
python graphify-out/verification/mcp_probe_windows.py "$BASELINE_SERVER" "$BASELINE_SAMPLES" --counts 0 1 100 1000
python graphify-out/verification/mcp_probe_windows.py "$SERVER" "$FEATURE_SAMPLES" --counts 0 1 100 1000
just panel-tsx-web
just panel-tsx-bundle
cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel
python qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" "$WEB_PACKAGE" "$WEB_NARROW_OUT" native 390 --mcp-settings --external-assets
python qa/nsh_s2_shell/tls_query_handoff.py "$SERVER" "$WEB_PACKAGE" "$WEB_WIDE_OUT" native 1100 --mcp-settings --external-assets
uv run --no-project --python 3.14 --with pywinauto==0.6.9 --with pillow python qa/nsh_prefs/windows-settings.py --server "$SERVER" --shell "$WINDOWS_REMOTE" --out "$WINDOWS_OUT" --mcp-settings
```

Windows Web 打包由 Zig 0.15.2 提供的 `zig cc` 编译 Wasm C 依赖。浏览器脚本使用 `NODE_PATH` 指向已安装 Playwright 的目录。当前 `shared/client/src/local_ipc.rs` 将本地 Desktop IPC 可用性限制在 Unix，Windows Remote 用真实配对验证桌面设置入口。

On Windows, Zig 0.15.2 supplies `zig cc` for Wasm C dependencies. The browser replay uses `NODE_PATH` to locate the Playwright installation. The current `shared/client/src/local_ipc.rs` limits local Desktop IPC to Unix. Windows Remote verifies the desktop settings entrypoint through real pairing.

[Web replay](../../../qa/nsh_s2_shell/tls_query_handoff.py) · [Windows replay](../../../qa/nsh_prefs/windows-settings.py) · [Desktop IPC availability](../../../shared/client/src/local_ipc.rs)
