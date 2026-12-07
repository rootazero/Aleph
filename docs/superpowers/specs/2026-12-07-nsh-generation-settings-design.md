# NSH Generation 设置恢复设计 / NSH Generation Settings Restoration

**历史设计 / Historical design** `4cc118298` · **实施与对照基线 / Implementation and measurement baseline** `3a1167e894`

## 目标 / Intent

恢复 Settings → Generation 的左侧目录和右侧工作区。五种模态共用设置导航，管理员可浏览预设、配置自定义服务商、查询音色、验证连接、设置默认服务商和编辑生成媒体配置。桌面与 Web 使用同一套 NSH 组件。 / Restore the provider directory and its detail workspace in Settings → Generation. Administrators can browse presets, configure custom providers, look up voices, test connections, select defaults, and edit generated media settings across all five modalities. Desktop and Web use the same NSH components.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **恢复分步骤的右侧页面 / Restore distinct detail pages** | 采用。历史版把选预设、添加自定义服务商、编辑现有服务商和生成媒体设置分开。复用 `ModelSettingsLayout`、设置控件与现有 V1 方法，保留有意义的交互差异。 / Chosen. Preset selection, custom setup, existing-provider editing, and generated media each retain their own interaction while sharing NSH layout, controls, and V1 methods. |
| 扩展现版单表单 / Extend the current single form | 实现改动较小，但会把预设说明、获取凭据和自定义接入的不同流程混在一起。 / Smaller implementation change with one workflow for preset instructions, credential links, and custom setup. |
| 恢复 Leptos 界面 / Restore the Leptos page | 可重用旧控件，同时要维护第二套客户端导航和宿主适配。 / Reuses the old controls while requiring a second client navigation and host integration. |

## 页面和数据 / Pages and data

- 左侧是图像、视频、音频、语音合成和转写五类入口及各自的预设和自定义目录。显示默认、已验证和禁用状态。宽窗并排显示目录和详情，窄窗从目录进入详情并可返回。 / The left directory groups configured presets and custom providers by image, video, audio, speech, or transcription and shows default, verified, and disabled states. Wide windows show both panes. Compact windows navigate between the same panes.
- 右侧独立显示预设选择、预设接入、自定义接入、现有详情和媒体设置。恢复预设说明、默认模型、端点及密钥申请链接，保留自定义端点和图像编辑端点、自动及手动超时、启用、连接测试、默认切换和确认删除。 / Distinct detail views cover preset selection and setup, custom setup, existing settings, and media settings. Restore preset notes, model, endpoint and key links, alongside custom and image-edit endpoints, automatic and manual timeout, enablement, testing, default selection, and confirmed removal.
- 语音合成显示音色目录或手动输入、语速、MP3/Opus/AAC/FLAC、音色目录地址和适用的派生端点。既有自定义值在无关编辑时保留。 / Speech shows the voice catalogue or manual entry, speed, MP3/Opus/AAC/FLAC, the catalogue URL, and a derived endpoint where applicable. Existing custom values survive unrelated edits.
- Core 继续负责 Capability、管理员准入、凭据与持久配置。五类默认服务商走 `generation_providers.setDefault`。媒体页保存和读回目录、自动粘贴阈值与后台任务阈值，这三个值目前是保留配置。音色查询复制所需配置后释放读锁，再发 HTTP 请求。 / Core owns capabilities, admin admission, credentials, and persisted settings. All five modality defaults use `generation_providers.setDefault`. The media page round-trips the folder, auto-paste threshold, and background threshold as reserved settings. Voice lookup releases the config read lock before making its HTTP request.
- 探测草稿与验证已保存配置有不同的持久化语义。切换详情、失败或断开连接时保留有效草稿，成功写入后从 Core 读回。 / Draft probes and saved-provider verification have distinct persistence semantics. Keep valid drafts when navigating, failing, or disconnecting, and read confirmed writes back from Core.

## 验收 / Acceptance

在 `.worktrees/nsh-generation-settings` 本地分支实施并提交。复跑 Panel、Web 宿主与 Core 定向检查，使用真实 Gateway 的 Web V1 和 Desktop IPC 及受控供应商验证，记录实际覆盖的平台。相同 Linux 主机交替测量两版，记录目录打开和修改保存的中位数、P95、请求次数、代码量和包体积。验收报告区分重复测量、功能验收与未覆盖项。更新 `FEATURE_LOCATOR.md` 和适用 reference 文档。 / Implement and commit on the local `.worktrees/nsh-generation-settings` branch. Run Panel, Web host, and focused Core checks. Verify against live Gateway Web V1 and Desktop IPC with a controlled provider and record the platforms exercised. Alternate builds on one Linux host and compare median and p95 directory-open and save times, RPC counts, source lines, and package bytes. The verification report records measured runs, functional acceptance, and gaps. Update `FEATURE_LOCATOR.md` and applicable reference documentation.
