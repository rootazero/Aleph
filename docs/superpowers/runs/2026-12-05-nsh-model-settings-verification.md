# NSH model settings verification / NSH 模型设置验收

## Revisions and visual reference / 版本与视觉依据

- **Performance baseline / 性能基线** `169fc17c1b989ccb9c9b8658a009836acc289eea`，本轮修改前的 NSH Panel。 / NSH Panel before this change.
- **Historical UI / 历史界面** `4cc118298a232ae0f442c85806f3aec70f9b0106`，Capability 重构前的设置页。从 `interfaces/webchat/src/platform/wide/views/settings/` 下的四个提供商目录、`components/provider_row_card.rs`、`locales/{en,zh}.json` 和 `styles/tailwind.css` 校对结构、文案、卡片、表单和颜色。 / Settings before the Capability refactor. The four provider views, row component, locales and theme CSS supplied the layout, copy and control reference.
- **Candidate / 候选版本** `64a351bde` (`fix/nsh-model-settings`)。四页共用 NSH 目录、详情、语义色与控件。窗口宽度和字体缩放决定宽屏 5:7 分栏或窄屏页内返回。视觉校对基于历史源码与候选宿主截图。 / The four pages share NSH directory and detail panes, semantic colors and controls. Available width and font scaling select a 5:7 split or compact in-page navigation. Visual comparison uses the historical source and candidate screenshots.

| Section / 页面 | Restored controls and evidence / 恢复与证据 |
|---|---|
| AI Providers / AI 提供商 | Configured and OAuth rows, catalogue and alias search, protocol/model settings and overrides, connection test, discovery and default selection. The Web fixture exercises create, probe, update and delete with the persisted key. / 已配置和 OAuth 分组、目录和别名搜索、协议及模型覆盖、连接测试、发现模型与默认项。本地 Web 用例验证新增、持久密钥探测、编辑和删除。 |
| Generation / 生成 | Five modality tabs, preset search, model and voice settings, per-modality default, and generated-media preferences. The fixture exercises an authenticated probe, typed default and the Core refusal to delete an active default. The UI surfaces a separate credential cleanup failure when Core reports one. / 五类生成、预设搜索、模型音色和分模态默认、生成媒体设置。夹具验证认证探测、设为默认和 Core 拒绝删除默认项。删除回执另行显示密钥清理失败。 |
| Reranking / 重排序 | Six presets and a vLLM-compatible custom entry. The fixture exercises a draft probe, save, and a second successful probe of the saved configuration. / 六个预设及 vLLM 兼容自定义项。夹具覆盖草稿探测、保存、保存后再次探测并验证。 |
| Embedding / 嵌入 | Configured and preset rows, masked credentials, test and activation. The Web fixture creates, probes and deletes an Ollama configuration. Panel tests cover activation readback, job progress, page switch, cancellation pending, matching terminal receipt and failed start. Activating a provider and starting re-embedding remain separate explicit actions, as in the historical page. / 已配置与预设列表、密钥掩码、测试和启用。Web 夹具新增、探测并删除 Ollama 配置。Panel 测试覆盖启用回读、进度、切页、取消确认中、任务终态和启动失败。沿用历史交互，由用户分别启用提供商和启动重嵌入。 |

Core 只为同一个已保存连接记录探测验证结果。Panel 跟踪当前授权连接返回的重嵌入任务 ID，收到对应终态后更新取消结果。启动回执丢失时，当前 Core 接口没有任务状态快照，页面保留未知状态并禁用直接重试。 / Core records verification only against the matching saved connection. Panel tracks the task ID returned by the authenticated connection and waits for its terminal event after requesting cancellation. A lost start receipt remains unknown and disables direct retry because the current Core contract exposes no job snapshot.

## Measurement / 测量

Apple M4 (arm64), macOS 27.2.1, Chromium 145.0.7632.6. Both versions used the same 1100 × 760 viewport, seeded Gateway configuration, and workload. Each cell has 20 samples. Ready timing starts on route selection and stops on the populated configured row or the Reranking timeout field. The baseline includes the required manual load clicks on Providers and Embedding. Save timing starts on the save action and stops at the visible confirmation. The harness subsequently verifies the value through Web re-entry or Desktop TOML readback. The edited fields were the ordered model list on Providers, Generation and Embedding, and timeout on Reranking. p95 is the nearest-rank observation. / 两版使用相同视口、同一配置种子和操作负载。各格 20 次。就绪时间从选中路由开始，到真实配置项或重排序超时字段可见为止，基线包含 Providers 与 Embedding 的手动加载。保存时间从操作开始，到可见确认结束，随后经 Web 重进页面或 Desktop TOML 核对实际写入。三页修改模型列表，重排序修改超时。p95 取最近秩。

| Host / 宿主 | Page / 页面 | Ready p50 / p95, ms before → after / 就绪 | Save p50 / p95, ms before → after / 保存 | Web page RPCs ready / save before → after / 页面请求数 |
|---|---|---:|---:|---:|
| Web | Providers | 59.7 / 64.2 → 8.9 / 27.3 | 45.2 / 52.7 → 51.9 / 79.7 | 1 → 2 / 3 → 3 |
| Web | Generation | 25.2 / 33.2 → 9.4 / 27.6 | 55.7 / 96.4 → 46.6 / 87.7 | 3 → 3 / 4 → 2 |
| Web | Reranking | 25.0 / 27.0 → 21.8 / 29.8 | 45.5 / 50.1 → 47.3 / 102.8 | 1 → 1 / 2 → 2 |
| Web | Embedding | 55.6 / 67.9 → 28.6 / 29.9 | 44.2 / 98.0 → 49.4 / 107.5 | 2 → 2 / 2 → 2 |
| macOS | Providers | 199.8 / 245.2 → 115.8 / 253.1 | 133.5 / 149.7 → 162.1 / 285.8 | — |
| macOS | Generation | 164.2 / 173.5 → 198.0 / 274.0 | 206.8 / 213.6 → 169.2 / 183.3 | — |
| macOS | Reranking | 134.4 / 146.0 → 284.5 / 295.6 | 123.6 / 130.4 → 158.1 / 174.1 | — |
| macOS | Embedding | 196.4 / 203.1 → 142.1 / 302.7 | 145.2 / 164.3 → 168.3 / 296.0 | — |

Web RPC counts show the modal count attributable to the tested page. The raw records also retain background Settings overview calls visible during the measured interval. Native measurements include accessibility polling and do not capture IPC frames. / Web 请求数为测试页方法数的众数，原始数据也保留区间内残留的概览请求。原生耗时包含无障碍轮询，探针没有记录 IPC 帧。

| Physical lines / 物理行数 | Before / 前 | After / 后 |
|---|---:|---:|
| Four model TSX files / 四页 | 1,038 | 1,710 |
| Shared layout and re-embedding observation / 共享布局和迁移观察 | 0 | 226 |
| Settings and Shell / 设置和外壳 | 1,194 | 1,215 |
| Five touched Rust files including tests / 涉及的五个 Rust 文件含测试 | 4,892 | 5,364 |

The largest median improvement was 6.7× for Web Providers opening. Web Reranking save increased from 45.5 to 47.3 ms median and from 50.1 to 102.8 ms p95, with two page calls in each version. Generation removes two save-path reads by keeping the presets and media preferences already loaded. The macOS Reranking opening median increased from 134.4 to 284.5 ms, the largest observed regression. The code volume grew with the restored controls, shared presentation, job handling and Rust regression tests. The 100× speed and 50% reduction goals were unmet. / 提升最大的是 Web Providers 打开，中位数约为原来的 1/6.7。Web 重排序保存中位数从 45.5 升到 47.3 ms，p95 从 50.1 升到 102.8 ms，两版均发出两条页面请求。生成设置保存复用已加载的预设和媒体偏好，少两次读取。macOS 重排序打开中位数从 134.4 升到 284.5 ms，是本次测量中最明显的性能回退。恢复控件、共享呈现、任务处理和 Rust 回归用例使代码增多。本轮未达到百倍提速和代码减半目标。

## Test coverage and reproduction / 验证与复现

- The final `just panel-tsx-test` run passed 279 NSH tests, type checking and 51 Web host tests. The NSH runner took 1m 41s. The targeted Rust runs passed 8 protocol, 41 Providers and 7 Reranking tests. / 最终版 Panel 检查通过 279 项 NSH 测试、类型检查和 51 项 Web 宿主测试，NSH 测试运行 1 分 41 秒。Rust 定点通过协议 8 项、Providers 41 项和重排序 7 项。
- The live test uses a temporary Gateway home and a locally paired browser. It hits `/v1/chat/completions`, `/v1/models`, `/v1/embeddings` and `/v1/rerank` on a loopback service. This confirms the real Gateway write and protocol path using test credentials. Vendor OAuth completion and paid service responses require real vendor accounts and are outside this run. / 真机测试使用临时 Gateway 与浏览器配对，对本地协议服务发送四类请求。夹具密钥验证真实网关写入与协议路径。供应商 OAuth 完成与计费服务响应需要真实账户，本轮未覆盖。
- Chinese dark-mode capture covers all four pages on each host and the compact Reranking detail. The separate macOS preference run confirms that the Settings switcher and Glass and Liquid settings work across relaunch. / 两端均截取四页中文深色界面和窄屏重排序详情。独立的 macOS 偏好测试验证设置切换入口，以及 Glass 与 Liquid 的重启持久化。
- Both packaged hosts opened and selected a protocol in the restored picker. The real Web settings run confirmed history, reload, credential redaction, a Providers default switch, and Embedding activation against Core. The bundled Core also passed the 71-route TLS bookmark inventory with no legacy UI asset requests. Its direct Generation and Reranking bookmarks verified persisted edits, credential redaction and deletion for Generation, and two loopback probes for Reranking. / 两种打包宿主都验证协议菜单打开与选择。真实 Web 设置用例验证浏览器历史、刷新、凭据脱敏、Providers 默认项切换，以及 Core 回读的 Embedding 启用。内嵌 Panel 的 Core 通过 71 条旧 TLS 书签验收，期间未请求旧 UI 资源。生成与重排序的直达书签分别验证持久化编辑、生成密钥脱敏与删除，以及两次重排序本地协议探测。
- In this checkout, captures and raw measurements are under `graphify-out/model-compare-before`, `graphify-out/model-verified-after`, `graphify-out/model-verified-effects`, `graphify-out/model-verified-bookmarks-2`, `graphify-out/model-bundled-bookmarks`, `graphify-out/model-bundled-final-generation-settings`, `graphify-out/model-bundled-final-reranking-settings`, `graphify-out/model-delivery-appearance` and `graphify-out/model-delivery-desktop-effects`. / 此工作区的截图及原始数据位于上述目录。

Build both revisions and the Swift window/accessibility helpers as in the [preferences QA guide](../../../qa/nsh_prefs/README.md). Use separate target and output directories. From this checkout, point the QA entry at the binaries and Web app of each revision. / 按偏好设置 QA 指南分别构建两版和 Swift 探针，使用独立构建与输出路径。在本工作区运行验收入口，传入对应版本的二进制和 Web 产物。

```sh
python3 qa/nsh_prefs/settings_routes.py --models --samples 20 \
  --server "$server" --shell "$shell" --web "$web_app" \
  --winlist "$winlist" --ax "$ax" --node-modules "$node_modules" --out "$run_dir"
```

Pass `--model-baseline` with the before-version artifacts. Run `--effects` and `--desktop-effects` in separate output directories for live Web mutation and macOS preference effects. / 对旧版产物加 `--model-baseline`。用独立输出目录运行 `--effects`、`--desktop-effects`，分别核对 Web 真实写入和 macOS 偏好行为。
