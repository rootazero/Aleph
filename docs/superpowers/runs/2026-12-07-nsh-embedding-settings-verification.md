# NSH Embedding Settings verification / NSH 嵌入设置验收

## Scope / 范围

Historical UI reference `4cc118298`. Runnable NSH baseline `3a1167e8940c`. Product commits on `restore/nsh-embedding-settings` are `83d0bb632` (migration state), `3bccea2d2` (provider verification), `add667f88` (Panel), `39b2ce270` (native directory and migration controls), and `80896ade2` (provider reload guidance). This run covers Settings → Embedding. / 历史 UI 参考 `4cc118298`，可执行 NSH 基线 `3a1167e8940c`。隔离分支的产品提交依次负责迁移状态、服务商验证、Panel 页面、原生目录和迁移控件及服务商加载提示。本次验收范围为设置 → 嵌入。

The historical wide and compact pages, Aleph Panel, `noop`, and NSH examples were indexed before implementation. The public NSH examples page returned HTTP 200 during final review. The local mirror had already supplied `website/src/pages/apps.astro`, along with runnable form and navigation examples. / 实施前为历史宽窄布局、Aleph Panel、`noop` 与 NSH 示例刷新了图谱。终验阶段访问 NSH 公开示例页返回 HTTP 200，此前已核对本地镜像的 `website/src/pages/apps.astro`、表单与导航示例。 [NSH apps](https://nsh.dev/apps/)

| Area / 项目 | Baseline / 基线 | Candidate / 新版 |
| --- | --- | --- |
| Provider directory / 服务商目录 | Configured rows and available presets were separate. / 已配置记录和可添加预设分开显示。 | Preset groups retain every configured instance and an Add action. Custom and other records remain reachable. / 同预设实例与添加入口同组，自定义和其他记录均可达。 |
| Detail / 详情 | Read-only summary opened a separate edit form. / 先显示摘要，再打开编辑表单。 | Shared wide and compact navigation opens inline configuration with masked key, ordered models, dimensions, enabled switch, test, save, activation, and confirmed removal. / 宽窄布局共用导航与内联配置，含密钥遮蔽、模型顺序、维度、启用、测试、保存、设为当前及删除确认。 |
| Migration / 迁移 | The Panel tracked notifications after start. A missed terminal notification left the job stale. / 启动后依赖事件，漏掉终态会一直显示状态过期。 | Rust Core retains one running and one terminal receipt. The authorized connection can read by ID and cancellation targets the selected task. / Rust Core 保留一个运行中任务和最近一个终态，授权连接可按 ID 回读，取消针对所选任务。 |
| Credentials and retries / 凭据和重试 | A draft could reuse its saved key by ID, and a partial migration could mark the vector space current. / 草稿可按 ID 复用密钥，部分迁移可能被标记为整库已更新。 | The draft must also match the saved origin. Verification is persisted before being reported. Interrupted provider switches keep the signature incomplete until a successful run. / 草稿还须匹配已保存来源，验证先持久化再反馈，模型切换中断后维持未完成签名直到完整迁移。 |

## Measurement method / 测量方法

For Web, use Chromium with two isolated real Gateway processes serving the baseline and candidate assets on TLS loopback. Both use the same candidate server binary and deterministic HTTP provider, with the same data seeded into each. Use three warmups and twelve recorded navigations per build and viewport, alternating order within each pair. Directory time starts at route navigation and ends when the configured provider appears. Detail time starts when that row is available and ends when the connection test control appears after clicking the row. Require an OK provider directory RPC for every recorded navigation. / Web 使用 Chromium，通过 TLS 环回分别访问服务基线和新版资源的两个隔离 Gateway。两组使用同一个新版 Gateway 可执行文件、确定性 HTTP 服务商及相同的导入数据。每版每个视口预热三次并记录十二次导航，逐对交替先后顺序。目录计时从打开路由到出现已配置服务商，详情计时从目录可用到点击后出现连接测试控件。每次样本都必须观察到目录 RPC 成功。

Render, browser navigation and RPC are included in the measurements. These timings cannot isolate Rust computation or establish server throughput. The preflight served the exact same baseline package in both arms and recorded 12 pairs per viewport. Its median differences were 39.2 ms (directory) and 17.0 ms (detail) at 1100 px, and 9.4 ms and 7.6 ms at 390 px. Compilation was active on the host, so this preflight shows that small deltas are unstable under contention. / 测量包含渲染、浏览器导航和 RPC，不能单独估计 Rust 计算耗时或服务器吞吐。预飞两组使用同一基线包，每个视口记录 12 对样本。1100 px 的目录与详情中位数分别相差 39.2 ms 和 17.0 ms，390 px 分别相差 9.4 ms 和 7.6 ms。当时宿主仍有编译任务，因此小幅差别无法视为可靠变化。

| Browser measurement / 浏览器测量 | Baseline median [min, max] / 基线中位数［最小，最大］ | Candidate median [min, max] / 新版中位数［最小，最大］ |
| --- | ---: | ---: |
| 1100 px directory / 目录 | 1048.6 [734.2, 1231.4] ms | 1024.9 [581.1, 1980.4] ms |
| 1100 px detail / 详情 | 67.1 [45.8, 111.9] ms | 69.0 [48.2, 145.6] ms |
| 390 px directory / 目录 | 1060.6 [938.2, 1173.5] ms | 1062.1 [953.7, 1351.8] ms |
| 390 px detail / 详情 | 100.3 [57.6, 130.5] ms | 125.2 [91.3, 203.7] ms |

The table uses the standard final Gateway and raw results in `web-final-ab/web-results.json`. Both directory measurements changed direction compared with the first run in `web-verified/`, which used the earlier Gateway and the same Web packages. Compact detail was slower in both runs, by 5.6 ms and 24.9 ms at the median. All four final median deltas were smaller than the observed within-arm spreads. Compilation and swap activity overlapped the measurements. These data establish neither a repeatable speedup nor the size of a stable slowdown. / 表格使用标准构建的最终 Gateway，原始数据见 `web-final-ab/web-results.json`。与 `web-verified/` 首轮使用较早 Gateway 和相同 Web 包的结果相比，两种宽度的目录变化方向均翻转。窄屏详情两轮都更慢，中位数分别增加 5.6 和 24.9 ms。最终四项中位数差异均小于各组内部波动，测量期间有编译与交换空间活动。本组数据无法证明可重复的提速，也无法确定稳定减速的幅度。

| Size metric / 体积指标 | Baseline / 基线 | Candidate / 新版 |
| --- | ---: | ---: |
| Web package, including precompressed variants / Web 包，含预压缩文件 | 22,623,797 B | 22,704,062 B |
| Uncompressed Web package / 未压缩 Web 包 | 13,440,254 B | 13,445,444 B |
| Main WebAssembly / 主 WebAssembly | 9,313,649 B | 9,314,626 B |
| Lines in the five Panel workspace, layout and observer files / 五个 Panel 工作区、布局及观察器文件行数 | 1,921 | 2,114 |
| Lines in the ten touched Core and Gateway files, including inline tests / 十个 Core 及 Gateway 文件行数，含内联测试 | 10,103 | 10,231 |

## Evidence / 证据

| Boundary / 边界 | Verified behavior / 已验证行为 |
| --- | --- |
| Preset browsing and editing / 浏览预设与编辑 | Browsing a preset writes nothing. Multiple saved instances of the same preset remain visible. Cancel brings back the saved settings. / 浏览预设无写入，同一预设的多条记录保持可见，取消后回到保存的配置。 |
| Verification and activation / 验证与启用 | A successful saved-provider probe is confirmed by read-back. Failed persistence rolls back verification. Saved activation takes effect in the runtime after restart. / 已保存服务商的验证用回读确认，持久化失败会还原验证状态，保存的当前服务商在重启后载入运行时。 |
| Connection loss / 连接中断 | A terminal event deliberately withheld by the fixture is recovered by task ID through the real connection. / 夹具故意丢弃真实终态事件，Panel 重连后按原任务 ID 找回终态。 |
| Cancellation ownership / 取消范围 | A stale task ID cannot cancel a later job. The Linux operator action sends the running job ID, while member access is denied. / 过期任务 ID 无法取消后续任务，Linux 运维操作发送当前任务 ID，普通成员的访问被拒绝。 |
| Partial writes and retry / 部分写入与重试 | Switching back after a partial write rebuilds both note vectors and completes the correct signature. / 部分写入后切回原服务商会重新写入两条笔记的向量并保存正确签名。 |

Local run files and screenshots are under `.superpowers/sdd/2026-12-07-nsh-embedding-settings/` in the feature worktree. The baseline suite log is `graphify-out/embedding-baseline-tests.log`. / 运行日志与截图保存在功能工作树的 `.superpowers/sdd/2026-12-07-nsh-embedding-settings/`，基线测试日志为 `graphify-out/embedding-baseline-tests.log`。

The baseline runner completed 422 Panel tests and 52 Web host tests. The focused Panel reconnect regression reproduced the missing terminal on the baseline and passed with the observer. The provider UI worker timed out before delivering an implementation, and the main session completed the provider UI locally. The first Rust test build was killed under host memory pressure. The subsequent Rust test binary passed all six re-embedding tests and seven embedding provider handler tests, including the partial switch and rollback regression. / 基线通过 422 项 Panel 和 52 项 Web 宿主测试。Panel 重连定向用例在基线复现终态缺失，接入观察器后通过。服务商 UI 子任务超时且未交付实现，主会话完成该页。首次 Rust 测试构建因主机内存压力被终止。随后完成的 Rust 测试二进制通过全部六项重嵌入与七项服务商处理器测试，覆盖部分迁移后切回原服务商的回归。

The final Panel suite passed 424 of 424 tests with two workers and the Web host passed 52 of 52. An earlier concurrent run timed out in an Extensions navigation test. Its three related checks passed when run alone. Core passed all 17 role classification tests. The Core method census had four failing assertions. Running those source-scan assertions against the baseline and candidate produced identical messages for Browser Workspace, Design Preview and stale census or role entries. / Panel 最终以两个测试进程全量通过 424 项，Web 宿主通过 52 项。此前一次并行运行中，Extensions 导航用例超时，相关三项单独运行均通过。Core 通过全部 17 项角色分类测试。Core 方法清单有四项断言失败。用相同的扫描断言对照基线和新版，均报告相同的 Browser Workspace、Design Preview 注册项和过期的方法清单或角色条目。

The repository’s documentation wiring audit produced the same report on the baseline and candidate, with 708 failures, 24 advisories and 34 known stale paths across 86 canonical documents. The Embedding references use current repository paths and link to the design for historical files. / 仓库文档连线审计在基线和新版输出相同，86 份基准文档共报 708 项失败、24 项提示和 34 个已知过期路径。嵌入设置使用现行仓库路径，历史文件见设计文档。

Chromium at 1100 and 390 px passed seven workflow steps per viewport using the final Web package and Gateway binary. After dropping the real terminal event on each run, the test reconnected through the Shell and observed a `finished` read for the same task ID. The two workflow receipts are in `web-exact/web-results.json`. / Chromium 使用最终 Web 包与 Gateway，在 1100 与 390 px 两个视口各通过七步。两次均丢弃真实终态事件，再从外壳触发重连，观察到同一任务 ID 的 `finished` 回读。两组流程回执见 `web-exact/web-results.json`。

The standard Linux Wayland host built by Cargo contained the exact 1,826,961-byte Panel bundle. AT-SPI and real Desktop IPC confirmed compact directory → inline form → masked credential → Back. A member received `-32000`. An administrator started a 34-note run and cancelled it by task ID. The terminal receipt reported 32 updates and cancellation with the same ID. A second run received two fixture HTTP 503 errors and displayed the terminal result and both error details. Build and bundle digests are recorded in `exact-artifacts.json`, with the IPC results and screenshot under `native-standard/`. / Cargo 标准构建的 Linux Wayland 宿主嵌入了完全一致的 1,826,961 字节 Panel 包。AT-SPI 与真实 Desktop IPC 验证了窄屏目录、内联表单、密钥遮蔽及返回。普通成员收到 `-32000`。管理员启动 34 条笔记的任务，按 ID 取消后，同一 ID 的终态记录已更新 32 条。第二次迁移收到夹具注入的两次 HTTP 503，并显示终态和两条错误明细。产物摘要见 `exact-artifacts.json`，IPC 结果及截图见 `native-standard/`。

The changed-origin draft sent one request to the other test endpoint without the saved authorization header. With the saved provider switched and the Gateway still running, migration skipped all twelve notes. After a Gateway restart, the new provider received one batch and all twelve notes were rebuilt. The old task ID returned `not_found`. / 两服务商 Unix Desktop IPC 夹具观察到，跨来源草稿未把已保存凭据发送到新地址的认证头。切换已保存服务商后，未重启的 Gateway 跳过全部十二条笔记。重启后新服务商收到一批请求，十二条全部重建。旧任务 ID 返回 `not_found`。

Platform coverage is Chromium Web and Linux Wayland with real Desktop IPC. Native interactions on macOS and Windows and the full Core test suite remain unverified in this run. / 平台验证覆盖 Chromium Web 及 Linux Wayland 的真实 Desktop IPC。本次未运行 macOS 与 Windows 原生交互，也未运行 Core 全量测试。
