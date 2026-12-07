# NSH Generation 设置恢复验收 / NSH Generation settings restoration verification

## 架构与功能对照 / Architecture and feature comparison

| 检查项 / Area | 历史 Tauri `4cc118298` 与参考项目 / Historical Tauri and references | NSH 基线 `3a1167e894` / Baseline | 恢复版 / Restored |
| --- | --- | --- | --- |
| 目录与接入 / Directory and setup | 历史页按五类列出预设和自定义服务商。Noop 的 `app/ui/settings.tsx` 采用共享设置组和条目。 / The historical page grouped presets and custom providers by modality. Noop uses reusable settings groups and rows. | 有五类入口、平铺预设和一个通用表单。 / It offered five modality entries, a flat preset list, and a common form. | 复用共享 NSH 设置侧栏、目录和详情布局。窄窗先显示目录。预设选择、预设接入、自定义接入、已存详情和媒体各有入口。预设保留说明和密钥申请链接。 / The shared NSH Settings rail and directory/detail layout serve both hosts. Compact windows open the directory first. Preset selection, preset setup, custom setup, existing providers, and media have distinct views. Presets include setup notes and credential links. |
| 控件 / Controls | 历史页使用自动或手动超时、语音及媒体滑块。NSH Gallery 的 `demos/Controls.tsx` 提供共享 Slider 和 Select。 / The historical page used automatic or manual timeouts and sliders for speech and media. NSH Gallery supplies shared Slider and Select controls. | 文本输入及手动查询音色。 / Text fields and manual voice lookup. | 恢复自动或手动超时、滑块与精确输入、音色自动查询及手填、输出格式和适用的合成端点。已配置行保留配置颜色和状态，未配置预设使用共享模态标记。 / Restores automatic or manual timeouts, sliders with exact inputs, automatic and manual voice entry, output formats, and supported speech endpoints. Configured rows retain saved colors and status. The preset catalogue uses shared modality marks. |
| 状态与授权 / State and authorization | 历史页调用 Generation API。NSH ADR 将宿主定位为 Panel 与 Core 间的协议适配器。 / Tauri used the Generation API. The NSH ADRs give hosts a protocol-adapter role between the shared Panel and Core. | 两种通道共用管理员方法，旧式多模态服务商的详情默认打开第一个模态。 / Both transports shared administrator methods. Legacy rows opened in the provider’s first modality. | 两端复用原有 Core 方法和 Capability。草稿探测使用显式凭据，保存及已存配置的验证均确认读回。旧式服务商保留其他模态与别名，默认项校验实际适配器。 / Both surfaces reuse the existing Core methods and Capability. Draft probes use explicit credentials, and persistence and saved verification have readbacks. Legacy providers retain modalities and aliases. Core checks adapter support before assigning a legacy default. |

历史目录位于 `4cc118298` 的 `interfaces/webchat/src/platform/wide/views/settings/generation_providers/`。 / The historical source is `interfaces/webchat/src/platform/wide/views/settings/generation_providers/` at `4cc118298`. [设计 / Design](../specs/2026-12-07-nsh-generation-settings-design.md) · [NSH ADR](../../research/NSH_ADR-001~009.md) · [迁移可行性 / Migration feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) · [V1 协议 / V1 protocol](../../research/NSH_PROTOCOL_V1.md) · [NSH Gallery](https://nsh.dev/gallery/)

## 当前构建验证 / Verification of the current build

| 检查 / Check | 实测 / Result |
| --- | --- |
| Panel 与 Web 宿主 / Panel and Web host | NSH Panel 定向基线 11/11、恢复版 17/17，恢复版全量 428/428。`nsh check interfaces/panel` 退出 0，Web 宿主两版均为 52/52。 / Focused NSH Panel tests passed 11/11 on baseline and 17/17 on the restored build. The full restored suite passed 428/428, `nsh check interfaces/panel` exited 0, and both Web host suites passed 52/52. |
| 生产构建 / Production build | 两版 Web 生产包退出 0。当前 NSH 嵌入包、Linux 桌面壳、Gateway 和语音伴随进程均构建成功。 / Both production Web packages, the restored NSH embedded bundle, Linux shell, Gateway and voice companion built successfully. |
| Core / Core | Gateway 生成 25/25，生成注册表 26/26。音色锁回归在修复前失败于 `config read lock held during HTTP request`，修复后从同一 HTTP 夹具取得音色，同时允许取得配置写锁。 / Gateway generation passed 25/25 and registry tests passed 26/26. Before the fix, the voice test failed at `config read lock held during HTTP request`. Afterward the same HTTP fixture returned its voice while the configuration write lock was available. |
| Web V1 / Web V1 | 1100 和 390 px 各完成 10 个场景、41 条 Generation RPC。覆盖五类预设、接入、成功与失败探测、默认项、删除确认、动态音色、手填音色与媒体回读。成员读写均返回 `-32000`。 / Both widths passed ten scenarios and 41 Generation RPCs, covering five modality catalogues, setup, successful and failed probes, defaults, removal, dynamic and manual voices, and media readback. Member read and write returned `-32000`. |
| Desktop IPC / Desktop IPC | 真实 Unix socket 跑完五类创建、探测、设为默认、默认项删除保护、重新分配和删除。读回 41 个预设、密钥屏蔽、90 秒超时及媒体配置。动态音色返回 `qa-alto`。 / The real Unix socket exercised creation, probes, default assignment, default deletion protection, reassignment and deletion for all five modalities. It read back 41 presets, masked credentials, a 90-second timeout, media settings and dynamic voice `qa-alto`. |
| 旧式多模态 / Legacy providers | 同一 Replicate 记录可同时作为 Audio 和 Speech 默认项，改模型后保留两个默认项及 Vault 凭据。Core 拒绝未声明模态及适配器不支持的模态。 / One Replicate record held both Audio and Speech defaults and retained both and its Vault credential after a model edit. Core rejected an undeclared modality and one unsupported by its adapter. |
| Linux 原生窗口 / Linux native window | Wayland 和 AT-SPI 验证五类目录、预设表单、动态音色和媒体页。独立 Desktop IPC 读回窗口修改的模型和媒体目录。 / Wayland and AT-SPI exercised all five directories, the preset form, dynamic voices and media settings. A separate Desktop IPC connection verified the edits to the model and output directory. |

语音伴随进程在组可写的检出祖先目录下拒绝启动，Gateway 按预期回退到静态音色。正式验收把相同字节的二进制和清单放入私有临时安装目录，核对 SHA-256 后通过当前 Gateway 验证动态音色。Web 窄窗预验有一次在重开详情时读到旧音色，正式脚本等待重开后渲染出预期值并核对本次手填写入的 RPC 回执。 / The companion rejected the group-writable checkout ancestor and the Gateway fell back to static voices. The final run staged byte-identical executables and manifest in a private temporary installation, checked their SHA-256 values, and then verified dynamic voices on the current Gateway. A compact Web preflight once observed the previous value immediately after reopening. The final fixture waits for the expected rendered value and verifies the RPC acknowledgement for the manual voice write.

## 同机前后对照 / Same-host comparison

同一台 Linux x86_64 主机与同一个当前 Gateway 进程服务两个生产 Web 包。Chromium 158 的四个页面分别配对和预加载，两个变体在每种宽度交替运行，共 48 组，每个宽度和变体 12 组。脚本确认基线 `app.39d30b004d.js` 和恢复版 `app.23be240dd8.js`。目录从路由切换计时至新增入口可用且种子服务商行可见。保存从点击计时至显示读回确认。采样在 Core 编译退出后开始。P95 使用最近秩，12 个样本时等于最大值。 / One Linux x86_64 host and one current Gateway process served both production packages. Four paired and preloaded Chromium 158 pages alternated variants per width for 48 observations, 12 per width and variant. The driver verified `app.39d30b004d.js` on baseline and `app.23be240dd8.js` on the restored build. Open ran from navigation until the custom-provider action was enabled and the seeded row was visible. Save ran from click to readback confirmation. Sampling began after Core compilation. The nearest-rank P95 is the maximum at this sample size.

| 指标 / Metric | 窗口 / Width | 基线 / Baseline | 恢复版 / Restored |
| --- | ---: | ---: | ---: |
| 打开目录中位数 / Open median | 1100 px | 67.42 ms | 65.08 ms |
| 打开目录 P95 / Open P95 | 1100 px | 150.61 ms | 119.67 ms |
| 保存中位数 / Save median | 1100 px | 92.85 ms | 93.66 ms |
| 保存 P95 / Save P95 | 1100 px | 116.27 ms | 136.26 ms |
| 打开目录中位数 / Open median | 390 px | 63.18 ms | 61.01 ms |
| 打开目录 P95 / Open P95 | 390 px | 134.44 ms | 111.58 ms |
| 保存中位数 / Save median | 390 px | 95.06 ms | 102.09 ms |
| 保存 P95 / Save P95 | 390 px | 114.92 ms | 112.02 ms |
| 打开和保存 RPC / Open and save RPCs | 两种 / Both | 3、2 | 2、2 |
| Web 包文件数 / Web package files | — | 109 | 109 |
| Web 包磁盘字节 / Web package bytes on disk | — | 22,623,797 | 22,647,663 |
| Wasm 磁盘字节 / Wasm bytes on disk | — | 10,777,008 | 10,777,916 |
| Generation 页面与专用控件非空行 / Nonblank Generation UI lines | — | 376 | 661 |
| Core 注册表启动与热重载非空行 / Nonblank Core registry startup and reload lines | — | 272 | 222 |

`generation_config.get` 延至打开生成媒体页时读取，目录少发一次 RPC。两种宽度的打开中位数分别下降 3.5% 和 3.4%，保存中位数分别上升 0.9% 和 7.4%。样本数限制了对尾延迟的解释。预设接入、语音控件和草稿恢复增加了页面代码，Core 的启动与热重载共用注册表构建路径后减少 50 行。 / Deferring `generation_config.get` until the media view opens removes one directory RPC. Open medians fell 3.5% and 3.4%, and save medians rose 0.9% and 7.4%. Sample size limits interpretation of tail latency. The UI grew with preset setup, speech controls and draft recovery. Sharing the registry builder for startup and reload removed 50 Core lines.

此前存档 Gateway 的补充对照在宿主并行编译时采样，以新增入口可用作为目录完成条件。它也观察到打开中位数下降和保存中位数上升，宽窗打开 P95 方向与正式结果不同。原始数据见 `evidence/web-final-archive/summary.json`。 / An earlier supplemental run against an archived Gateway shared the host with compilation and timed opening until the custom-provider action was enabled. It also showed lower open medians and higher save medians, with wide open P95 moving in the other direction. Its results are preserved in `evidence/web-final-archive/summary.json`.

## 复现与范围 / Reproduction and scope

- 工作树下 `.superpowers/sdd/2026-12-07-nsh-generation-settings/` 保存夹具及原始证据。`live-fixture.py` 启动临时 Gateway 和本地 HTTP 服务，`benchmark.cjs` 记录脱敏 Web RPC，`native-check.py` 操作原生窗口并走 Desktop IPC 读回。 / The worktree-local directory contains the fixtures and raw evidence. `live-fixture.py` starts a temporary Gateway and local HTTP service, `benchmark.cjs` records redacted Web RPCs, and `native-check.py` drives the native window and confirms readbacks over Desktop IPC.
- `evidence/final-web/bench-samples.jsonl` 保存 48 组采样，`evidence/final-web/summary.json` 保存汇总。`evidence/live-assertions.json` 汇总两种真实通道的断言，`evidence/final-web/` 和 `evidence/final-native/` 保存截图及原始记录。Core 回归和复测见 `evidence/task-1-red-recovery.log` 与 `evidence/core-final.log`。 / The JSONL contains all 48 timing observations and the Web summary records aggregates. The live assertions file consolidates the transport checks. The Web and native directories contain screenshots and raw artifacts. The two Core logs record the regression reproduction and final suites.
- 自动粘贴阈值、后台任务阈值和生成输出目录属于预留字段，本轮验证了保存与读回。按模态分表的默认项仍按所属分表准入，运行时跳过无法注册或不支持目标模态的默认项。 / Auto-paste threshold, background threshold and output directory are reserved fields. This run verified persistence and readback. Default assignment for per-modality maps still uses the declared map, and runtime skips a default when its adapter is absent or lacks support for the modality. [Generation config](../../../src/config/types/generation/config.rs) · [Default resolution](../../../src/generation/registry.rs)
- 运行范围为 Linux Wayland、Chromium Web V1、Linux Desktop IPC、NSH Panel 全量及 Core 生成定向套件。macOS 和 Windows 原生窗口及 Core 全量套件未纳入本次验收。 / Verification covered Linux Wayland, Chromium Web V1, Linux Desktop IPC, the full NSH Panel suite and focused Core generation suites. macOS and Windows native windows and the full Core suite remain outside this run.
