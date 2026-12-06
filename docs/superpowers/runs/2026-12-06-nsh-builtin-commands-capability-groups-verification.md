# NSH 内置命令与能力组验收 / NSH built-in commands and capability groups verification

产品基线为 `41a93bd59`。历史设计参照 `4cc118298` 中的 Tauri 设置页面。新版用现有 NSH Settings 页框、卡片和 Switch 呈现两页，持久化、权限和运行时状态仍由 Rust Core 管理。

The product baseline is `41a93bd59`. The Tauri settings at `4cc118298` supplied the historical design reference. Both updated pages use the NSH Settings shell, cards and Switch. Rust Core owns persistence, authorization and runtime state.

基线的 Desktop IPC 对 `capabilities.settings.list` 返回 `-32601`。新版把既有启停 RPC 挂载到 Desktop IPC 和 Web V1，并把 `capability.group.changed` 加入 V1 事件表。方法仍使用原有操作员权限，事件仍仅对操作员可见。

Baseline Desktop IPC returned `-32601` for `capabilities.settings.list`. The candidate mounts the existing activation RPCs on Desktop IPC and Web V1 and adds `capability.group.changed` to the V1 event list. The existing operator authorization applies to the methods, and event delivery remains operator-only.

## 实现对照 / Implementation comparison

| 参照 / Reference | 沿用的设计 / Applied design | Aleph 连线 / Aleph wiring |
| --- | --- | --- |
| Tauri Settings at `4cc118298` | 页面说明、分组标题、边框卡片、空态和错误提示 / Page descriptions, section headings, bordered cards, empty and error states | 两页继承共享设置页框 / Both pages inherit the shared Settings shell |
| Noop Settings | 卡片内的紧凑行、分隔线、右侧控件 / Compact rows, separators and trailing controls | 共享 `SettingsRow` 和 `CapabilitySettingRow` / Shared `SettingsRow` and `CapabilitySettingRow` |
| NSH base controls | Switch、输入框与键盘可访问名称 / Switch, input and accessible names | 绑定当前配置值和修订号 / Bind the saved value and its revision |
| Core `GroupView` and command catalog | 成员观测复用 Core 已计算的视图 / Member observation reuses Core’s existing view | 普通行省略新字段。通过既有 RPC 返回可选说明、参数提示、命名空间和组成员 / Existing RPCs carry optional descriptions, argument hints, namespaces and group members. Other rows omit the added fields. |

## 真实 Gateway 验收 / Live Gateway acceptance

| 路径 / Path | 基线 / Baseline | 新版 / Candidate |
| --- | --- | --- |
| Desktop IPC | `capabilities.settings.list` 返回 `-32601` / `capabilities.settings.list` returned `-32601` | 203 条设置，命令保存与回读、修订冲突、恢复命令锁定、能力组启停和成员明细通过。收到 14 条能力组事件 / 203 settings. Command writes and readback, revision conflicts, recovery locks, group transitions and member detail passed. Received 14 group events. |
| 成员应用失败 / Member apply failure | loopback WebSocket 上可回读组失败 / Group failure readable over loopback WebSocket | Desktop IPC 返回 `ApplyFailed`，同时保留已保存开关与成员诊断 / Desktop IPC returned `ApplyFailed`, retained saved intent, and exposed the member diagnostic. |
| Chromium Web V1, 1100 px 和 / and 390 px | 基线以 Desktop IPC 探针确认未挂载 / Baseline mount checked via Desktop IPC | 每个视口 4 次写入，覆盖命令搜索、恢复命令锁定、两页写入与重载回读。两次运行均收到 Terminal 切换事件并在页面上回读已生效状态 / Four writes at each width. Covered search, recovery lock, saves and reload readback for both pages. Both runs received the Terminal transition and showed its applied state. |

Desktop IPC 单轮 150 次往返的 `capabilities.settings.list` 中位数为 33.970 ms，p95 为 46.588 ms。该轮与构建作业重叠，用于记录验收时的耗时。基线未挂载该方法，因此只有 loopback WebSocket 数据用于前后比较。

In the Desktop IPC acceptance run, 150 `capabilities.settings.list` round trips had a median of 33.970 ms and p95 of 46.588 ms while build jobs were active. The baseline lacks the method on Desktop IPC, so the before/after comparison uses loopback WebSocket.

## 性能 / Performance

| 指标 / Metric | 基线 / Baseline | 新版 / Candidate | 变化 / Change |
| --- | ---: | ---: | ---: |
| 内置命令布局刷新 / Commands layout refresh | 5.180 ms (4.869–5.881) | 5.522 ms (4.679–5.942) | +6.6% |
| 能力组布局刷新 / Groups layout refresh | 3.120 ms (2.689–3.448) | 1.964 ms (1.803–2.180) | −37.1% |
| 列表 RPC 中位数，第一批 / List RPC median, first batch | 13.718 ms | 22.181 ms | +61.7% |
| 列表 RPC p95，第一批 / List RPC p95, first batch | 19.247 ms | 30.541 ms | +58.7% |
| 列表 RPC 中位数，复测 / List RPC median, repeat | 21.722 ms | 22.535 ms | +3.7% |
| 列表 RPC p95，复测 / List RPC p95, repeat | 33.600 ms | 45.543 ms | +35.5% |
| 203 条设置的紧凑 JSON / Compact JSON for 203 settings | 64,950 B | 166,046 B | +155.7% |

布局测量使用 1100 × 780 的 NSH 无头宿主，夹具包含 48 条内置命令和 2 个能力组。每个页面预热 20 次，采集 9 段，每段 120 次。中位数、最小值和最大值取各段中位数。每批 RPC 测量在同一 loopback WebSocket 上交替运行两个构建产物，每版 3 轮，每轮 150 个样本，合并后取中位数与最近秩 p95。共享构建主机的负载波动，延迟增幅在两批间不同。两批的 p95 均增加。JSON 体积为结果对象的紧凑 UTF-8 序列化，省略传输包头。100 倍提速目标未达到。

Layout timing uses the 1100 × 780 NSH headless host with fixture data for 48 commands and 2 capability groups. Each page warms up for 20 iterations and collects 9 blocks of 120 iterations. The median, minimum and maximum summarize the block medians. Each RPC batch alternates the two binaries over the same loopback WebSocket transport. The median and nearest-rank p95 use all 450 samples per revision per batch. Load on the shared build host varied, and the measured regression differed between batches. In both batches, p95 rose. JSON size is the compact UTF-8 result object, excluding the transport envelope. The target of a 100× speedup was unmet.

## 代码与产物 / Source and bundle

| 指标 / Metric | 基线 / Baseline | 新版 / Candidate | 变化 / Change |
| --- | ---: | ---: | ---: |
| Panel 生产源码 / Panel production source | 541 行 / lines | 839 行 / lines | +298 (+55.08%) |
| Core 与协议生产源码 / Core and protocol production source | 3,952 行 / lines | 4,057 行 / lines | +105 (+2.66%) |
| `bundle.js` | 1,395,087 B | 1,411,973 B | +16,886 B (+1.21%) |
| `bundle.nshc` | 7,446,355 B | 7,519,364 B | +73,009 B (+0.98%) |

源码统计取本次变更的生产文件路径并集，排除测试、空行和纯注释行。两版均在 Linux x86-64 上用 NSH `0.8.0 (9a8afff)` 执行 `nsh build interfaces/panel -o <output>`。新增功能增加了生产源码与产物体积，代码减半目标未达成。

Source counts cover the union of changed production paths and exclude tests, blank lines and comment-only lines. Both bundles used `nsh build interfaces/panel -o <output>` with NSH `0.8.0 (9a8afff)` on Linux x86-64. The new behavior increased production source and bundle size. The target of halving source size was unmet.

## 自动化检查 / Automated checks

- Core 定向测试 106 项通过。设置投影 4 项、能力组成员 3 项、工具元数据 86 项、命令处理 11 项、V1 方法挂载 1 项和事件角色隔离 1 项。 / All 106 targeted Core tests passed, covering settings projection (4), group members (3), tool metadata (86), command handlers (11), V1 method mounting (1) and event role isolation (1).
- `nsh test interfaces/panel` 最终复测通过 307 项 / All 307 tests passed on the final run.
- `nsh check interfaces/panel` 通过 / passed.
- `node --test interfaces/panel/web/host.test.mjs` 通过 51 项 / 51 passed.
- 改动涉及的 Rust 文件格式检查、Python 夹具语法检查和 `git diff --check` 均通过 / Formatting of the changed Rust files, Python fixture syntax and `git diff --check` passed.

## 复现 / Reproduction

将同一份布局基准夹具复制到两版的 `interfaces/panel/CapabilitySettingsBench.test.tsx`。在两个独立检出中分别执行 `nsh test interfaces/panel --filter 'measure capability settings layout'`。测试结束后删除临时夹具。每轮测量从收到配置变更事件开始，等新条目出现后读取布局。数据包含 NSH 测试宿主的事件和渲染开销，Gateway RPC 使用模拟数据。

Copy the same layout fixture into `interfaces/panel/CapabilitySettingsBench.test.tsx` in both checkouts. Run `nsh test interfaces/panel --filter 'measure capability settings layout'` in each checkout and remove the temporary copy afterward. Each timing starts with a configuration event and ends after the new row appears and the test reads its layout. The timing includes the NSH test host’s event and rendering overhead. Gateway RPC uses fixture data.

对两版分别构建 `cargo build --locked -p alephcore --bin aleph-server`，再用同一脚本在隔离数据目录中跑同传输对比。脚本只在夹具中调高 RPC 限额。每轮预热 20 次，采集 150 次往返。`--legacy` 选择两版都支持的 loopback WebSocket，只有新版需要 `--detail` 来断言新增字段。新版另跑一轮 Desktop IPC，省略 `--legacy`。

Build each revision with `cargo build --locked -p alephcore --bin aleph-server`, then use the same script and isolated data directories for the transport-matched runs. The script raises the RPC rate limit inside the fixture. Each run warms up for 20 calls and samples 150 round trips. Use `--legacy` to select loopback WebSocket offered by both revisions. Pass `--detail` for the candidate to require the new response fields. Run the candidate over Desktop IPC separately by leaving out `--legacy`.

```sh
python3 qa/nsh_prefs/capability_settings_rpc.py --server <candidate> --out <new-ipc-dir> --detail
uv run --with websockets python qa/nsh_prefs/capability_settings_rpc.py --server <baseline> --out <new-baseline-dir> --legacy
uv run --with websockets python qa/nsh_prefs/capability_settings_rpc.py --server <candidate> --out <new-candidate-dir> --legacy --detail
```

[设计 / Design](../specs/2026-12-06-nsh-builtin-commands-capability-groups-design.md) · [计划 / Plan](../plans/2026-12-06-nsh-builtin-commands-capability-groups.md) · [布局夹具 / Layout fixture](../../../qa/nsh_prefs/capability_settings_layout.test.tsx) · [Gateway 夹具 / Gateway fixture](../../../qa/nsh_prefs/capability_settings_rpc.py)
