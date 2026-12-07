# NSH Embedding 设置验收 / NSH Embedding Settings acceptance

历史 UI 参照 `4cc118298`。性能基线为 `7350e5d8f275a1a7c01301b48932a69382c8bfc0` 的 NSH Shell。两版均以相同的开发构建配置在 Apple M3 Max、macOS 27.2.1、NSH 0.8.0 (`9a8afff`) 上运行。 / Historical UI reference: `4cc118298`. The performance baseline is the NSH Shell at `7350e5d8f275a1a7c01301b48932a69382c8bfc0`. Both shells used the same development build configuration on an Apple M3 Max with macOS 27.2.1 and NSH 0.8.0 (`9a8afff`).

## 对照 / Comparison

| 项目 / Area | `4cc118298` Tauri | 基线 NSH / Baseline NSH | 本次 / Candidate |
|---|---|---|---|
| 服务商目录 / Provider directory | 内置预设原位展示，自定义分组 / Presets in place, custom group | 已配置项与预设分开 / Configured rows and presets split | 内置预设原位、显示默认与已验证徽标、共用窄窗返回 / Presets in place, default and verified badges, shared compact back |
| 表单 / Form | 详情内修改、测试、保存 / Inline edit, test, and save | 先进入编辑模式 / Separate edit mode | 内联新增与编辑、测试已保存配置与草稿、弃改确认 / Inline creation and editing, saved and draft tests, discard confirmation |
| 密钥 / Credentials | API Key 字段与环境变量提示 / Key field and environment variable hint | Vault 保存 / Vault-backed | Vault 保存、掩码输入、更新失败回滚 / Vault-backed, masked entry, rollback on failed config write |
| 运行目标 / Runtime target | 默认标记与重嵌入卡片 / Default badge and re-embedding card | 可保存的新默认值与运行中的目标分别读取 / Saved default and live target read separately | Core 核对二者和相同 ID 的配置变化，并提示重启 / Core compares both targets and detects same-ID changes, with explicit restart status |
| 重嵌入 / Re-embedding | 阶段、计数、取消、结果 / Phases, counts, cancel, result | 已有任务与进度事件 / Existing job and progress events | Core 校验目标，跨页面保留任务，呈现进度、取消、失败与终态计数 / Core validates the target, tracks the job across routes, and shows progress, cancellation, failures, and terminal counts |

| 参考实现 / Reference | 在 Aleph 的落点 / Aleph mapping |
|---|---|
| Noop `app/ui/settings.tsx` 的分组导航 / Grouped settings navigation | 在 Panel 共享导航下使用内置与自定义目录 / Built-in and Custom groups under the shared Panel navigation |
| NSH `examples/tasks-rs/src/pages/task_detail.rs` 的开关与操作确认 / Native toggle and confirmation | 复用 NSH 控件，按 Core 保存状态和验证状态启用操作 / Shared native controls whose actions follow Core persistence and verification |
| NSH 应用与 Aleph 协议 / NSH apps and the Aleph protocol | TSX 表达界面，Gateway RPC 提交变更，任务事件更新进度 / TSX expresses the UI, Gateway RPC commits changes, and task events update progress. [NSH apps](https://nsh.dev/apps/) · [NSH Protocol v1](../../research/NSH_PROTOCOL_V1.md) |

## macOS 原生实测 / Native macOS measurements

使用同一个 Gateway、同一个本地 Ollama 夹具、1100 × 760 窗口。每版预热 5 次并采集 15 次。耗时包含 AX 查询和点击开销，输入文本和校验磁盘值均在计时区间外。保存耗时量至 NSH 收到保存回执。 / Both runs used the same Gateway, local Ollama fixture, and 1100 × 760 viewport. Each used 5 warmups and 15 samples. Timings include AX queries and clicks. Text entry and the on-disk assertion occur outside the timed ranges. Save timing ends at the NSH save receipt.

| 交互 / Interaction | 基线中位数 [最小, 最大] / Baseline median [min, max] | 候选中位数 [最小, 最大] / Candidate median [min, max] | 中位数变化 / Median change |
|---|---:|---:|---:|
| 点击嵌入设置至默认服务商可见 / Open Settings → default provider visible | 255.715 [251.593, 285.865] ms | 234.194 [224.956, 319.047] ms | −8.4% |
| 选择服务商至模型字段可编辑 / Select provider → editable model field | 420.552 [413.396, 456.766] ms | 369.689 [302.007, 396.731] ms | −12.1% |
| 点击保存至回执 / Click Save → receipt | 220.794 [215.811, 241.146] ms | 222.147 [214.392, 259.173] ms | +0.6% |

同口径的三份 NSH 源文件共 648 → 755 行。`GatewayEmbeddingProviders.tsx` 为 417 → 511，`reembedJob.ts` 为 112 → 119，`ModelSettingsLayout.tsx` 为 119 → 125。历史 Tauri 的四个嵌入专用文件共 1,319 行，其共享布局与 Core 逻辑各有不同。 / The same three NSH files grew from 648 to 755 lines, with 417 → 511 for `GatewayEmbeddingProviders.tsx`, 112 → 119 for `reembedJob.ts`, and 119 → 125 for `ModelSettingsLayout.tsx`. The four historical Embedding-specific Tauri files totaled 1,319 lines, with different shared UI and Core boundaries.

## 功能验证 / Functional acceptance

- 在 NSH 窗口新增、测试、保存、删除服务商，核对 Vault 密钥状态与 TOML。测试草稿会请求草稿模型，已保存测试才会更新验证状态。 / Created, tested, saved and deleted providers through the native window, and checked vault key state and TOML. A draft test used the draft model, while a saved test updated verification.
- 编辑当前服务商模型与设为新默认均进入待重启。重启前的拒绝新增 **0** 次嵌入 HTTP 请求。重启后 `standby` 同时为配置目标与运行目标，三个迁移尝试均使用 `fixture-standby`。 / Changing the active provider’s model and selecting a new default both required restart. Rejected pre-restart admission added **zero** embedding HTTP calls. After restart, `standby` was both saved and live, and all three migration attempts used `fixture-standby`.
- 实际操作进度、跨路由恢复、取消、HTTP 503 失败和成功重试（更新 1 条笔记），并通过 760 × 760 窄窗详情和返回检查。 / Exercised progress, return across routes, cancellation, an HTTP 503 failure and a successful retry updating one note. The detail and back controls also passed at 760 × 760.
- 通过 `settings_routes.py --models --desktop-only --samples 1` 验证全部 4 个模型设置页及 4 次持久化保存。一次未打包复跑中，macOS AX 只返回了菜单栏；使用仓库 `Info.plist` 和同一 Shell 组装临时 `.app`，随后 Embedding 专项及 4 页回归均通过。 / The four model pages opened and all four saves persisted in the Desktop settings replay. An unbundled rerun exposed only the menu bar via AX. The Embedding replay and the four-page regression both passed after staging the same shell with the repository’s `Info.plist` in a temporary `.app`.

| 构建产物 / Binary | SHA-256 |
|---|---|
| 基线 Shell / Baseline shell | `3bfd075c1b27239e950f51147e9509ec171dafd6895f63f23a66fa55933a6edf` |
| 候选 Shell / Candidate shell | `1851d687ea65c90cb5bf43fe2ef4ba6072817dff84ab95cbbc61e62f58f4c022` |
| 共用 Gateway / Shared Gateway | `f89ccc72aed4aa63e073815f2db27dbcb938f3586e691b5c60e534e8ec4c4c4a` |

## 自动验证 / Automated verification

| 命令 / Command | 结果 / Result |
|---|---|
| `cargo test --locked --lib embedding` | 52 通过 / passed |
| `cargo test --locked --lib reembed_stop_observes_migration_and_forwarder` | 1 通过 / passed |
| `cargo test --locked --bin aleph-server memory_lifecycle_tests` | 2 通过 / passed |
| `just panel-tsx-test` | 499 项 NSH 测试、类型检查、52 项 Web Host 测试通过 / 499 NSH cases, type check and 52 Web Host cases passed |
| `just check-rpc-wiring` | 通过 / Passed |

全仓 `cargo fmt --all -- --check` 在基线与候选均报告相同 37 个路径，本次改动的 Rust 文件均通过格式检查。 / The repository-wide format check reported the same 37 paths on baseline and candidate. It reported none of the changed Rust files.

Graphify 在改动后的 Embedding 相关源文件上完成刷新，共 395 个节点、898 条边。全仓刷新在完成 9,113 个文件的提取后未写出新图，已停止该进程。 / The refreshed Embedding graph has 395 nodes and 898 edges. The full-tree refresh was stopped after extracting 9,113 files without writing a new graph.

[原生回放命令 / Native replay commands](../../../qa/nsh_prefs/README.md#embedding-settings-native-replay--嵌入设置原生回放) · [设置路由 / Settings feature map](../../reference/FEATURE_LOCATOR.md) · [运行状态与接纳 / Runtime status and admission](../../reference/memory/RETRIEVAL.md#84-panel-settings-and-re-embedding--panel-设置与重嵌入)
