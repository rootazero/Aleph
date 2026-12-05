# NSH ACP 设置验收 / NSH ACP Settings verification

## 恢复范围 / Restored behavior

历史基点为 `4cc118298a232ae0f442c85806f3aec70f9b0106`，变更前的 NSH 基点为 `ad8d186a28`。设计对照记录了历史 ACP、Noop、NSH 示例和应用目录的取舍。 / The historical reference is `4cc118298a232ae0f442c85806f3aec70f9b0106`, and the NSH baseline is `ad8d186a28`. The design records the comparison with historical ACP, Noop, the NSH examples, and the app gallery. [设计 / Design](../specs/2026-12-06-nsh-acp-settings-design.md)

| 项目 / Area | 变更前 / Before | 验收状态 / Verified behavior |
| --- | --- | --- |
| 页面 / Layout | 单列编辑，标签以英文为主。 / Single-column editor with mostly English labels. | 复用 Settings 的 5:7 列表与详情、主题、字体和中英文设置。390 px 窄屏从目录进入详情并返回。 / Uses the shared 5:7 Settings layout, theme, typography, and English/Chinese preferences. At 390 px the directory and detail open separately with Back navigation. |
| 生命周期 / Lifecycle | 全局配置回退路径可用，v1 缺少预设元数据和单项启停，Capability 设置方法也未准入。 / The global config fallback was wired. V1 lacked preset metadata, per-harness activation, and Capability Settings methods. | 全局开关显示配置与生效状态，以及两种等待重启方向。预设可在 ACP 停止时读取。禁用的适配器在 Gateway 重启后仍可再次启用。 / The global switch shows configured and effective state, including pending restart in both directions. Presets remain readable while ACP is off. A disabled harness can be re-enabled after Gateway restart. |
| 编辑 / Editing | 基础表单和已有 CRUD。 / Basic form and existing CRUD. | 预设和自定义分组，独立启用与可用状态，逐项参数、输出格式、环境变量和工作目录，支持删除确认、拒绝保留草稿和过期草稿冲突提示。 / Preset and custom groups, separate enabled and availability states, individual arguments, output format, environment, and working directory. Deletion requires confirmation. Refusals preserve the draft, and stale drafts surface a conflict. |
| 诊断 / Diagnostics | `acp.test` 的结果放在单列编辑页。 / `acp.test` reported results in a single-column editor. | 显示 Core 返回的可用性结果和耗时。Core 通常用 CLI 版本命令检查可用性。 / Shows Core's availability result and duration. Core typically checks availability using the CLI version command. |

## 验证 / Verification

| 路径 / Path | 实测 / Result |
| --- | --- |
| Panel | `nsh test interfaces/panel --jobs 2` 293/293，`nsh check interfaces/panel` 通过，Web host 51/51。 / 293/293 Panel tests, type check passed, 51/51 Web host tests. |
| Rust | 两项聚焦测试通过，覆盖管理员准入、Query 分派、写入幂等契约和停用适配器从启动配置重新启用。 / Both focused tests passed, covering admin admission, Query routing, write idempotency, and re-enabling a disabled startup entry. |
| Desktop IPC | 在隔离 Gateway 上验证 CRUD、幂等重放、探测、保存后重读、禁用后重启与重新启用、全局关闭及开启重启状态。显式禁用信任和空参数跨保存与重启保留。 / An isolated Gateway verified CRUD, idempotent replay, availability, write readback, re-enable after restart, and the global off/on restart states. Explicit disabled trust and empty arguments survived saves and restart. |
| Web | `just panel-tsx-web` 通过。Chromium 连接真实隔离 Gateway，通过 1280×850 设置操作和 390×844 中文深色视图导航。验证全局开关回执、创建和磁盘字段、可用性、单项启停、更新、取消及确认删除。 / Packaged Web build passed. Chromium exercised Settings at 1280×850 and navigated the Chinese dark view at 390×844 against a real isolated Gateway. The test covered the global switch receipt, create and on-disk fields, availability, per-harness toggle, update, and cancel/confirm deletion. |
| macOS | `just panel-tsx-bundle` 及 `aleph-nsh-shell` 构建通过。原生窗口走 Settings 侧栏打开 ACP，通过 Desktop IPC 读取测试预设，滚动至自定义分组并选择测试适配器，两项都通过 UI 触发可用性探测。 / The NSH bundle and native Shell built. The native window opened ACP through the Settings sidebar, read the fixture preset over Desktop IPC, scrolled to the custom group, selected its fixture harness, and ran the availability check from the UI for both. |

原生 NSH 测试宿主的 `--target macos` 不支持这组测试的 `host.handlers` 注入。上述原生结果来自编译后的 Shell 和真实 IPC。完整 Panel 套件首次有一项聊天等待超时，限制并发重跑后全过。 / The NSH `--target macos` test host does not support the suite's `host.handlers` injection. The native result above used the compiled Shell and real IPC. An unrelated Chat wait timed out on the initial full Panel run, and the bounded-concurrency rerun passed.

## 实测对比 / Measurements

| 指标 / Metric | 历史 / Historical | NSH 基点 / NSH baseline | 本分支 / This branch |
| --- | ---: | ---: | ---: |
| ACP 专属生产视图行数 / ACP-specific production view lines | 1,394 | 223 | 684 |
| Web `app.*.js` 原始字节 / Raw bytes | — | 690,163 | 704,384 |
| Web `app.*.js.br` 字节 / Brotli bytes | — | 136,973 | 140,080 |
| Panel 测试通过 / Panel tests passed | — | 291/291 | 293/293 |
| 桌面 1280×850，目录条目可见中位数 / Desktop median to a visible directory row | — | 236 ms | 240 ms |
| 窄屏 390×844，目录条目可见中位数 / Narrow median to a visible directory row | — | 245 ms | 247 ms |

行数通过 `wc -l` 读取历史三个 Leptos ACP 视图与当前分支的 `GatewayAcp.tsx`、`AcpHarnessEditor.tsx`。共享组件、测试和 Rust 服务不计入专属视图行数。当前视图比历史少 50.9%，比功能较少的 NSH 基点多 461 行。两份 Web 包来自同一台 Apple M4 和 NSH 0.8.0。 / The line count uses `wc -l` on the three historical Leptos ACP views and on `GatewayAcp.tsx` and `AcpHarnessEditor.tsx` in this branch. Shared components, tests, and Rust services are outside the view count. The restored view is 50.9% smaller than the historical view and adds 461 lines over the less complete NSH baseline. Both Web packages were built on the same Apple M4 with NSH 0.8.0.

浏览器计时由 Chromium 从导航到同一个测试适配器条目可见。每种宽度先预热一对，再交替测量两个包各七次，每次使用全新浏览器上下文与本地 Gateway。桌面样本为基点 `[236,236,239,245,236,237,236]`、本分支 `[254,241,242,240,239,240,239]`。窄屏样本为基点 `[252,249,248,245,245,203,241]`、本分支 `[248,250,245,263,243,246,247]`。单位为毫秒，包含浏览器启动页面、建立连接与渲染目录的开销。 / Chromium timings run from navigation until the same fixture harness row is visible. After one warm-up pair at each width, seven runs per build alternated between builds in fresh browser contexts against local Gateways. The arrays above show raw milliseconds in run order. The metric includes loading the page, connecting, and rendering the directory.

## 约束 / Limits

适配器编辑在保存前回读 Core，并响应 ACP 配置变更事件。现有 `acp.update` 接口未提供原子的修订前置条件，回读和写入之间仍有并发窗口。全仓 Graphify 刷新长时间未产出更新，已完成 Panel shell、ACP 和 Gateway 三个目录的局部刷新。 / The editor reads back Core before saving and reacts to ACP configuration events. The existing `acp.update` contract has no atomic revision precondition, so a concurrent update can still land between read and write. The full Graphify refresh stalled before publishing an update. Scoped refreshes completed for Panel shell, ACP, and Gateway.
