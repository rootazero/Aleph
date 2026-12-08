# NSH Chat 第二轮恢复验收 / Second-pass NSH Chat verification

历史对照使用 Capability 重构前的 `4cc118298`。前后测量从 NSH 提交 `9790458dbc` 开始。两次构建和回放使用同一台 macOS 主机、NSH `0.8.0` 和隔离的 Gateway。 / Historical comparison uses `4cc118298`, before the Capability refactor. The measured baseline is NSH commit `9790458dbc`. Both builds and replays use the same macOS host, NSH `0.8.0`, and isolated Gateway.

## 对照与实现 / Comparison and implementation

| 对照 / Reference | 发现与接线 / Findings and implementation |
| --- | --- |
| Tauri Panel `4cc118298` | 侧栏可查看历史、选员建群与进入 Hub。输入框显示流光小球，可清除草稿，队列条目可取回编辑。NSH 复用 Sessions、Teams、Voice 和原生弹层。Core 补团队创建与等待队列的授权和事务边界。 / The rail opens history, roster-based team creation, and Hub. The composer has a flowing orb and draft clearing. Waiting items can return to the draft. NSH reuses Sessions, Teams, Voice, and native popovers. Core owns authorization, team writes, and waiting-only withdrawal. |
| Noop 和 NSH Gallery、Hopper / Noop, NSH Gallery, and Hopper | 复用导航行和原生弹层的触发方式。组员选择、会话列表及工作区继续使用 Panel 共用控件。 / Use shared rows and the native popover interaction. Roster selection, the session list, and the workspace use shared Panel controls. |
| NSH App Stories | Deskfolk 的会话与任务交付物用于核对右栏可达性。复用现行 Tasks、Deliverables 与工作区。 / Deskfolk's session and task deliverables inform the right-pane review. Reuse the current Tasks, Deliverables, and workspace. [Deskfolk](https://blackman99.github.io/deskfolk/en/overview) |

旧文档中的 NSH `0.7.2` 与 macOS 范围属于迁移评估。当前宿主与共享 Panel 使用 NSH `0.8.0`。上一轮表格把旧版「清除草稿」缩写成「清空」，本轮核对区分草稿和对话记录。 / NSH `0.7.2` and the earlier macOS scope describe the migration assessment. The current host and shared Panel use NSH `0.8.0`. The prior table abbreviated Clear draft as Clear. The second pass distinguishes the draft and committed history. [迁移评估 / Migration assessment](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) · [上一轮核对 / Previous audit](2026-12-07-nsh-panel-workbench-parity.md)

Chat 输入框移除了记忆菜单。**设置 → 记忆 → 记忆与 Nebula**继续通过 Capability 保存网关默认值。Core 读取已有的会话覆盖，并为跟随默认值的会话解析当前网关配置。 / The Chat composer omits the memory menu. **Settings → Memory → Memory and Nebula** saves the Gateway default through the Capability route. Core still reads existing conversation overrides and resolves the live Gateway setting for conversations that inherit it. [记忆设置 / Memory settings](../../reference/MEMORY_SYSTEM.md#panel-记忆设置--panel-memory-settings)

## 同条件测量 / Matched measurements

`qa/nsh_s3_chat/run.py --native-composer baseline|restored` 从点击工作目录触发器开始，到 AX 树首次显示「使用现有目录」为止。每组七次，p95 使用最近秩。该时间包含夹具调用和 AX 读取。构建字节由 `just panel-tsx-bundle panel-tsx-web` 的产物文件计数。 / The native composer fixture measures from activation of the working-directory trigger to the first AX read that contains Use an existing folder. Each build has seven observations. The p95 uses nearest rank. The observation includes fixture calls and AX reads. Artifact sizes are file byte counts from `just panel-tsx-bundle panel-tsx-web`.

| 指标 / Metric | `9790458dbc` | 第二轮 / Second pass | 变化 / Change |
| --- | ---: | ---: | ---: |
| 工作目录菜单 p50 / Directory menu p50 | 262.17 ms | 206.95 ms | −21.1% |
| 工作目录菜单 p95 / Directory menu p95 | 536.99 ms | 232.02 ms | −56.8% |
| 输入框的目录与项目入口数 / Composer triggers for directory and projects | 2 | 1 | −1 |
| NSH `bundle.js` | 2,074,297 B | 2,102,220 B | +27,923 B |
| NSH `bundle.nshc` | 10,932,618 B | 11,049,768 B | +117,150 B |
| Web `app.*.js.br` | 235,014 B | 238,116 B | +3,102 B |
| Web 输出目录 / Web output directory | 22,970,511 B | 22,984,311 B | +13,800 B |
| Panel 源码行增删 / Panel source lines added and removed | 对照基点 / Baseline | +951 / −182 | +769 行 / lines |
| Core 源码行增删 / Core source lines added and removed | 对照基点 / Baseline | +1,496 / −34 | +1,462 行 / lines |
| 取回一条纯文本排队草稿的 RPC / RPCs to recover one text-only queued draft | 无入口 / Unavailable | 3 | 撤回、读一段、确认 / Withdraw, read one chunk, acknowledge |

样本按采集顺序为 `[230.33, 215.48, 223.14, 262.17, 536.99, 346.45, 331.40]` 与 `[232.02, 206.01, 210.16, 202.76, 208.25, 206.95, 201.84]` ms。这组测量仅覆盖菜单出现的时间。源码计数使用 `git diff --numstat 9790458dbc -- interfaces/panel src shared/protocol`，包括相应测试。 / The samples in capture order are `[230.33, 215.48, 223.14, 262.17, 536.99, 346.45, 331.40]` and `[232.02, 206.01, 210.16, 202.76, 208.25, 206.95, 201.84]` ms. This measures menu appearance. The source counts use `git diff --numstat 9790458dbc -- interfaces/panel src shared/protocol` and include the associated tests.

## 自动回归 / Automated regression

| 检查 / Check | `9790458dbc` | 第二轮 / Second pass |
| --- | ---: | ---: |
| Gateway connection | 114 通过、3 失败、1 忽略 / 114 passed, 3 failed, 1 ignored | 117 通过、3 失败、1 忽略 / 117 passed, 3 failed, 1 ignored |
| Gateway method census | 1 通过、4 失败 / 1 passed, 4 failed | 1 通过、4 失败 / 1 passed, 4 failed |
| Core busy queue | — | 68 通过 / passed |
| Core roster creation | — | 7 通过 / passed |
| Core method visibility | — | 24 通过 / passed |
| 团队交付物投影 / Team deliverable projection | — | 3 通过 / passed |
| 团队 V1 方法范围 / Team v1 method allowlist | — | 1 通过 / passed |
| Core 会话记忆 / Core conversation memory | — | 5 通过 / passed |
| Panel NSH | 570 通过 / passed | 578 通过 / passed (`just panel-tsx-test`, 8m 35s) |
| Web host | 53 通过 / passed | 53 通过 / passed |

Gateway 两组失败用例在对照检出和第二轮检出中逐一相同。Connection 的三项分别是事件顺序、`skills.refresh` 的 lane，以及 `panel_raw_delete_requires_bound_visible_owner`。方法普查的四项涉及静态扫描和方法表。队列回归包括领取分段、幂等重放和准入竞态。 / The Gateway runs reproduced the same named failures at both checkouts. The three connection failures cover event ordering, the lane for `skills.refresh`, and `panel_raw_delete_requires_bound_visible_owner`. The four census failures concern the static scanner and method tables. Queue regression covers chunking, idempotent replay, and the admission race.

待机小球在 Canvas 中绘制圆形渐变，由 NSH 渲染层做旋转。相同附件容量用例使用原测试时钟，逐帧 JavaScript 重绘版在 30.4 秒超时，NSH 渲染层版本在 16.9 秒通过。减少动态效果时显示静态小球。 / Canvas draws the orb's circular gradient. The NSH renderer rotates it. With the same attachment-capacity test and its original clock, per-frame JavaScript drawing timed out at 30.4 seconds. The NSH renderer version passed in 16.9 seconds. Reduced motion shows the static orb.

## 运行路径 / Replay paths

输入框、恢复和连续性回放使用 `1445938808` 的同一批产物。Gateway SHA-256 为 `acf189a13c3740ebe5c032d297dd6cd92ee293baeb5e77316818dea8dd220d25`，NSH Shell 为 `183f0819f14b5dcb38d9c2315ff8413bb7b4e5739ecff0e64f168e0fa48d600e`，Web `index.html` 为 `a4320559c60ec2eeaec140a069417b3fc6107b42af0e502455e0e5646265bb7d`。产物大小按调整记忆入口后的 `70ba99c304` 统计。 / The composer, restoration, and continuity runs used the same artifacts from `1445938808`. Their SHA-256 values are `acf189a13c3740ebe5c032d297dd6cd92ee293baeb5e77316818dea8dd220d25` for Gateway, `183f0819f14b5dcb38d9c2315ff8413bb7b4e5739ecff0e64f168e0fa48d600e` for NSH Shell, and `a4320559c60ec2eeaec140a069417b3fc6107b42af0e502455e0e5646265bb7d` for Web `index.html`. Artifact sizes use `70ba99c304`, after the memory menu change.

- macOS 原生 NSH 和真实 Desktop IPC 完成会话打开、消息发送、工作目录菜单和清除草稿回放。三张原生窗口截图显示约 20 pt 的待机图标在同一位置旋转，输入框只有一个目录触发器。 / Native NSH and real Desktop IPC opened Chat, sent a message, opened the directory menu, and exercised Clear draft. Three native window captures show the roughly 20 pt idle orb rotating in place and one directory trigger in the composer. [原生回放 / Native replay](../../../qa/nsh_s3_chat/README.md)
- Chromium 和真实 Web v1 完成配对、读取原生发送的历史、IME 组合期间按 Return 保持草稿、流式回复，以及 Gateway 重启后重新配对并恢复历史。Core 采用该夹具的模拟模型路径。 / Chromium and real Web v1 paired, read the native message, kept the draft when Return was pressed during IME composition, streamed a reply, and restored history after a Gateway restart and re-pair. This fixture uses Core's simulated model path. [Web 回放 / Web replay](../../../qa/nsh_s3_chat/web-chat.cjs)
- `--rich --continuity` 通过原生设置返回、原生和 Chromium 历史翻页，以及 Chromium 断线复配恢复同一会话。插入 205 条早期消息后，原生视口锚点保持在 210.71 pt，Chromium 锚点保持在 188.75 CSS px。真实 Core Write/Edit 的持久化卡片可展开，退出全屏还原键盘焦点。脚本模型仍在输出时，Chromium 验证正文、工具卡和后续正文的显示顺序。 / The `--rich --continuity` run verified native Settings return, older-message paging on both clients, and restoration of the same conversation after browser reconnect and re-pair. After prepending 205 rows, the native anchor stayed at 210.71 pt and the Chromium anchor stayed at 188.75 CSS px. Persisted Core Write/Edit cards expanded, and Escape restored keyboard focus after fullscreen. Chromium verified text, tool card, and text order while the scripted model was still streaming. [历史回放 / Continuity replay](../../../qa/nsh_s3_chat/README.md)
- `--restoration` 使用隔离的真实 Gateway 和回环脚本模型。原生壳通过 Desktop IPC 自由选员建群，加载团队交付物并往返 Aleph Hub。Chromium 从原生会话读取历史，验证系统剪贴板，在 Web v1 创建群聊，并把排队跟进取回输入框。总计一个撤回、一个读块和一个确认 RPC。双端回放仅在夹具配置里将 `rpc_default` 配额设为 1,000，以容纳紧接的原生和 Web 流程。 / The `--restoration` replay uses an isolated live Gateway and a loopback scripted model. The native shell creates a roster-based team over Desktop IPC, loads team deliverables, and visits Aleph Hub and returns. Chromium reads the native history, verifies the system clipboard, creates a team over Web v1, and recovers the queued follow-up into the composer. Recovery uses one withdrawal, one chunk read, and one acknowledgement. The fixture sets `rpc_default` to 1,000 to accommodate the consecutive desktop and Web flows. [恢复回放 / Restoration replay](../../../qa/nsh_s3_chat/README.md)
- `70ba99c304` 的 390 px Chromium 记忆设置回放通过。Core 读回并持久化启用状态和压缩阈值，普通成员的管理员配置读取被拒绝，获准的诊断仍可调用。该构建的原生复测停在锁屏时的前台窗口检查。 / The 390 px Chromium Memory settings replay passed on `70ba99c304`. Core read back and persisted the activation state and compression threshold. It denied a member's requests for administrator settings, while scoped diagnostics remained available. The native rerun for this build stopped at the foreground window check while macOS was locked. [记忆设置回放 / Memory settings replay](../../../qa/nsh_s2_shell/README.md#memory-nebula-fixtures--记忆星云夹具)
- Windows、Linux 和真人语音的采集、识别与扬声器输出尚无本轮实机记录。浏览器合成语音夹具在两个检出点都完成配对和模拟采集，均未完成 STT、对话与播放闭环，脚本 STT 供应商在两次运行中都未收到请求。 / This pass does not have device results for Windows, Linux, or live speech capture, recognition, and audible playback. The synthetic browser fixture paired and captured test audio on both checkouts. Both runs stopped before the STT, Chat, and playback sequence completed, and neither run reached the scripted STT provider. [语音实机验收 / Native voice QA](../../../qa/nsh_voice/README.md)
