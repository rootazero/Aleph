# CANVAS.md — 白板画布 (Whiteboard Canvas)

> Spec 母本：[docs/superpowers/specs/2026-08-16-panel-canvas-whiteboard-design.md](../superpowers/specs/2026-08-16-panel-canvas-whiteboard-design.md)（五节逐节批准 + 实施状态/偏差记录）· 实施计划：[docs/superpowers/plans/2026-08-16-panel-canvas-whiteboard.md](../superpowers/plans/2026-08-16-panel-canvas-whiteboard.md)。**第二轮（2026-09-12，画布入右栏 + 手绘/矢量/动画基础设施）**：spec [2026-09-12-canvas-right-pane-and-drawing-infra-design.md](../superpowers/specs/2026-09-12-canvas-right-pane-and-drawing-infra-design.md)（§0 D0–D10 决策记录 · §5 刻意不做 · §6 让什么变难了）· 计划 [2026-09-12-canvas-right-pane-and-drawing-infra.md](../superpowers/plans/2026-09-12-canvas-right-pane-and-drawing-infra.md)。本文是**实现后的运行参考**，全部内容从已提交的模块 doc 收割，不是计划的复述。
>
> 一句话：**一张画布是一份带 revision 的 JSON 文档；单稿图元编辑的唯一写入口是 `canvas.apply { base_revision, ops }`，冲突拒绝重放；人（Panel）与模型（`canvas` 工具）经同一个 store、同一个可见性谓词、同一条事件广播交替编辑，实时互见。** 画布**不是一个独立页面**：它是聊天右栏工作区的一个**体**（`WorkspaceBody::Canvas`），模型的 `canvas` 工具调用一落地就把它弹到对话旁边（spec D0：一切围绕 agent，不围绕手动操作）。
>
> ⚠️ 命名辨析（三个 "canvas"，只有第一个是本文）：① **白板画布** = `src/canvas/` + `views/canvas/` + `canvas.*` RPC + `canvas` 工具，四面一名；② **记忆星系** = `views/memory/galaxy/`（3D 轨道相机图谱，原名 `views/canvas/`，见 FEATURE_LOCATOR §6.3）；③ **Obsidian JSON Canvas 互换格式** = `aleph_protocol::json_canvas` + `alephcore::json_canvas_io`（原名 `canvas_format`/`canvas_io`，仅服务 workflow 画布互换）。

## 设计稿选区与评审边界

要比较多份已保存的设计稿，在“设计稿”点“比较方案”，从“已有评审”回看或按顺序选稿并创建。[多稿评审](INTELLIGENT_UI_WORKSPACE.md#三稿评审)中的取舍、元素批注和合成只更新评审版本，源画布保持不变。

[评审面板](../../interfaces/panel/modules/chat/DesignReview.tsx)指定 `presentation=design_review`，用 `workbench.create` 创建评审，`workbench.apply` 按评审版本提交修改，`workbench.get` 读取当前或指定版本。[Core](../../src/workbench/store/design_review.rs) 将每版快照独立写入 `design_reviews` 表。历史版本只读，修改前须切回最新版。遇到版本冲突，先刷新核对，再重新确认。

旧画布文本回退适用于只需给聊天附上单个图元说明、或当前连接不提供评审的情况。在会话的“设计稿”中切换关联画布，选中已保存的单个图元，填写说明后加入对话草稿。加入和发送前均核对设计稿实例、修订与图元 ID。若有未提交修改，先核对并保存，来源变化后重新选择。

跨版实测由桌面 IPC 建稿，Web 依次切换 Search → Layout → Interaction → Search。1320 英文移除引用后保留正文，未发送。390 中文（`m3/design/panel-vixfu7u5`）对 Search 第 2 版的 `banner` 发送一次，聊天气泡露出内部 JSON。三稿均未改动。旧画布文本不能证明模型取得结构化选区，也未覆盖 [M4 多方案评审](INTELLIGENT_UI_WORKSPACE.md#三稿评审)。

## 当前 NSH 入口 / Current NSH entry points

在已有会话中选择已保存的图元，填写说明，选择“返回选区到聊天”。[画布库](../../interfaces/panel/modules/chat/CanvasLibrary.tsx)按画布 ID、修订和图元 ID 核对选区，保留原草稿并追加说明。用户可以编辑说明、移除引用或主动发送。发送前再次校验，过期时保留文字并提示重选。无会话画布、图片生成和标注沿用原入口。

[工作台](../../interfaces/panel/modules/chat/Workbench.tsx)分别提供画布库和会话设计稿。打开“设计稿”后选择关联画布，保存图元时仍用 `canvas.apply` 校验画布版本。`workbench.create` 指定 `presentation=design_draft` 时建立会话关联。普通网页反馈不会创建该关联。见[设计稿和网页的边界](DESIGN_WORKFLOW.md)。

在同一 Panel 进程中，切换模块或断线会保留未提交的形状文字、图片提示词和在途批次。重新打开时先核对会话实例、画布关联和当前原稿。若版本变化，先对照内容再操作。保存文字时会核对原形状的标识和类型。重连时若目标已删除、被替换或不再支持文字，可复制草稿或明确放弃后重新加载。若提交结果未明，工作台会比对最新原稿，无法确认时可复制或放弃草稿。更换账号、切换端点或撤销权限后不能沿用原缓存。退出进程后只能从 Core 恢复已提交内容。

NSH Chat 的 `CanvasEditor.tsx` 读取和修改当前画布，`Chat.tsx` 将它与会话和草稿关联。`canvas.apply` 与模型的 `canvas` 工具共用 Core 的 CanvasStore 和版本校验。单稿选区说明加入聊天草稿，由用户决定是否发送。多稿评审通过工作台接口独立保存。 / NSH Chat uses `CanvasEditor.tsx` to read and edit the current canvas. `Chat.tsx` connects it to the conversation and draft. The `canvas.apply` RPC and model-facing `canvas` tool share Core’s CanvasStore and revision checks. Single-canvas selection notes go into the chat draft for the user to send. Multi-draft decisions, annotations and compositions are stored separately in `design_reviews` via `workbench.create` and `workbench.apply` with `presentation=design_review`. Use `workbench.get` for read-only history. After a conflict, refresh and confirm again. [Editor](../../interfaces/panel/modules/chat/CanvasEditor.tsx) · [Chat](../../interfaces/panel/modules/Chat.tsx) · [Store](../../src/canvas/store.rs) · [Design workflow](DESIGN_WORKFLOW.md)

宽屏与紧凑对话可打开同一编辑器。版组顺序和演示视口由画布修订管理，手绘轮廓使用 Rust 的确定性种子。选中的图元可导出 PNG 或 SVG。SVG 保留支持的显现动画，桌面经系统保存框写入，Web 由浏览器下载。 / Wide and compact Chat open the same editor. Canvas revisions carry deck order and presentation framing. The sketch outline uses a deterministic Rust seed. Selection export supports PNG and SVG, and SVG preserves supported reveal animations. Desktop uses the system save dialog and Web uses the browser download. [Decks](../../interfaces/panel/modules/chat/CanvasDecks.tsx) · [Sketch kernel](../../shared/ui_logic/src/canvas_sketch.rs) · [SVG export](../../interfaces/panel/modules/chat/canvasExport.ts)

下文保留数据模型和 Core 协议细节。涉及 `interfaces/webchat` 的客户端实现记录对应迁移前版本。 / The sections below retain the data model and Core protocol details. References to `interfaces/webchat` describe the client before migration.

## 1. 四层架构

依赖单向 Interface → Core → Domain（R1/R4/R6），wire 契约单一源：

```
NSH Panel             interfaces/panel/modules/chat/CanvasEditor.tsx   共享 Canvas 编辑与浏览器 HTML 入口
Panel SDK             interfaces/panel/shell/sdk.ts                     Canvas RPC 与连接代际检查
   ↕ Desktop IPC / Remote WS / Web v1
Gateway RPC 面        src/gateway/handlers/canvas.rs                        canvas.* 八方法族
Gateway 事件面        GatewayEventFrame::CanvasUpdated                      topic "canvas.updated"，ByCanvasScope 可见性分类
Gateway 字节面        src/gateway/server/canvas_asset_route.rs              GET /canvas-asset/{cap}/{canvas_id}/{asset_id}
   ↕
Core 领域层           src/canvas/                                           store + 每画布锁 + revision + 素材 + 选区
模型工具面            src/builtin_tools/canvas.rs                           单工具多 action（R8）
Wire 契约单一源       shared/protocol/src/canvas.rs                         双侧共用类型（服务端从它构造，Panel 用它解析）
```

### 代码地图

| 组件 | 位置 | 说明 |
|---|---|---|
| Wire 契约 | `shared/protocol/src/canvas.rs` | `FracIndex` / `Shape`(**10** 变体) / `CanvasDoc` / `CanvasOp`(5 词) / `Deck` / 全部 RPC DTO / `CanvasUpdated` 事件载荷 / 上限常量；**绘图基础设施**（2026-09-12）：`GeoForm`(6) · `StrokeKind` · `ArrowHead` · `Shape::Path` + `parse_path_d`/`PathCmd`/`cmds_to_d` · `Reveal`/`Ease`/`RevealMode` · `Timeline` · `PALETTE_SLOTS`/`check_color`/`is_hex_color`（见 §2）。serde 纪律照 `workspace.rs`：请求可选字段 skip-if-none；响应集合字段**无** default（缺键=协议错误）；`CanvasDoc.decks`/`owner_user_id`/`project_id` **有** default（旧文档前向兼容，`a_doc_without_decks_key_parses_as_empty_decks`） |
| Store 门面 | `src/canvas/store.rs` | `CanvasStore`：`create`/`get`/`list`/`list_entries`/`apply`/`delete` + 素材 API。一画布一目录 `<data_dir>/canvas/<id>/{doc.json, assets/}` |
| 锁纪律 | `src/canvas/doc_io.rs` | `MetaGuard` 模式（镜像 `src/gateway/session_store/file_backend/meta.rs`）：`write` 私有，唯一写入口 `DocGuard` 只能由「先取每画布 mutex 再读」的 `DocLocks::lock` 产出。**与孪生的刻意差异**：`commit(&mut self)` 写盘后**留锁**，事件在临界区内发布（见 §3） |
| 校验 | `src/canvas/validate.rs` | `ops_shape`（锁前纯形状闸：批量 ≤`MAX_OPS_PER_APPLY`、id 字符集 `[A-Za-z0-9_-]{1,64}`、ink ≤10 000 点；`shape_is_well_formed` 只**调用**契约里的 `check_color` / `parse_path_d` / `Reveal::check`，`SetDocMeta.timeline` 走 `Timeline::check`——闸住在契约，Panel 调同一个函数）+ `apply_ops`（锁内就地应用 + `MAX_SHAPES` 后态闸；任何错误 guard 直接 drop，**拒绝的批次从不半落盘**，`every_drawing_gate_refuses_and_lands_nothing`） |
| 素材 | `src/canvas/assets.rs` | sha256 内容寻址 `assets/<sha256>.<ext>`，ext 来自 mime 白名单表**从不接受调用方文件名**（零穿越面）；孤儿回收带 `ORPHAN_GRACE`=1h 宽限（put→apply 竞速窗口），dedupe 命中 re-touch mtime 重新武装宽限 |
| 选区 | `src/canvas/selection.rs` | 进程内表（`OnceLock<Mutex<_>>`，`MAX_LIVE`=4096 满则淘汰最旧，`artifact_caps` 形状）；语义=该画布**最近一次推送**的选区，多客户端后写胜出。**刻意不欠 sidecar**：空选区是合法当前值，不是「重启后撒谎」那类（§4.13b 的反例） |
| RPC 族 | `src/gateway/handlers/canvas.rs` | 八方法；三条纪律见 §4/§7。boot 接线 `src/bin/aleph-server/commands/start/builder/handlers/canvas.rs`（store 构建于 `src/bin/aleph-server/commands/start/mod.rs`，与工具面共享同一枚 `Arc`） |
| 错误咽喉 | `src/gateway/handlers/canvas_error.rs` | 三分类 + `REVISION_CONFLICT`（见 §3）；源码守卫 `no_canvas_handler_writes_an_internal_error_code_of_its_own` |
| 能力表 | `src/gateway/security/canvas_caps.rs` | `CanvasCapabilities`：256-bit CSPRNG、常数时间比较、`CANVAS_CAP_TTL`=10min、**独立于** `artifact_caps` 的表（两类 cap 键空间不同，共表=互为候选密钥的混淆） |
| 字节路由 | `src/gateway/server/canvas_asset_route.rs` | 第二 ingress（明文远程拒绝 426 / Origin 403 / 自有限流桶 429 / cap 即授权）；XSS 边界见 §7 |
| 事件帧 | `src/gateway/events/frame.rs::CanvasUpdated` | 载荷 `{canvas_id, revision, ops, actor?, owner_user_id?, project_id?}`——**帧自报归属**（§4.8 地雷 H：解析句柄的安装条件不得比帧的生产条件窄），分类臂 `SessionIdentity::ByCanvasScope` 直接从帧上取 owner/project |
| 工具面 | `src/builtin_tools/canvas.rs` | 7 action：`list/create/get/apply/insert_image/insert_html/read_asset`（见 §5） |
| Panel API | `interfaces/webchat/src/api/canvas.rs` | 协议类型直用，零 `json!` 字面量零本地镜像 struct；源码守卫 `canvas_rpc_is_issued_from_api_canvas_alone`（`canvas.*` wire 串每侧一个拼写点） |
| Panel 状态 | `interfaces/webchat/src/state/canvas.rs` | `CanvasState`（Copy + 全 `RwSignal`，`app.rs::AppContent` 提供一次）；文档就是服务端的 `CanvasDoc`，**刻意不建第二份文档模型**。`rows_loaded` 是「`canvas.list` 答过没有」——空 `rows` 同时是「你没有画布」和「还没人问过」，两个消费者（picker 列表、空态——同一个 `CanvasList`）都必须分得开 |
| Panel 右栏宿主 | `interfaces/webchat/src/state/layout.rs` + `interfaces/webchat/src/components/workspace_panel.rs` | `WorkspaceBody { Artifacts, Deliverables, Tasks, Canvas }` + `available(is_team)` / `coerce_body` / `clamp_width` / `auto_reveal_decision` 纯函数；`WorkspaceState.{body, width_px, auto_reveal_muted_run}` + `reveal` / `collapse_by_user` / `showing_now`；面板 = 体 tab 条 + 左缘 resizer + 三个按需挂载体 + **一个 `style:display` 切换、永不卸载的 Canvas 体**。见 §6 |
| Panel 画廊 | `interfaces/webchat/src/platform/wide/views/canvas/library.rs` | 头部 strip 的 `CanvasPicker` 弹层 + `CanvasList`（与空态 `WelcomePane` **共用同一个组件**）＋ 库动作单一源（`open_canvas` `pub(crate)` / create / delete / rename）＋ 纯函数 `filter_rows` / `pick_known_state` / `decide_title_edit`。见 §6 |
| Panel 编辑器 | `interfaces/webchat/src/platform/wide/views/canvas/` | 22 文件，见 §6。本轮新增 5 个纯函数模块：`geo_path.rs`（六种 `GeoForm` 的 `PathCmd` 表，渲染 / 导出 / 手绘 / 箭头求交**唯一**几何源）· `sketch.rs`（`StrokeKind::Sketch` 手绘合成）· `arrow_geom.rs`（弯曲箭杆 + 轮廓求交 + 头标记）· `reveal.rs`（reveal → CSS 动画 + 播放状态）· `snap.rs`（Move 拖动吸附 + 参考线） |
| 聊天侧接线 | `views/chat/events.rs::{reveal_canvas, canvas_auto_reveal}` + `interfaces/webchat/src/components/tool_card.rs` | `canvas` 工具结果 → 自动弹开右栏 Canvas 体（只在**前台 run 的实时 `agent_trace`** 臂上；决策表 `auto_reveal_decision`）；transcript 工具卡「在画布中打开」走**同一条** `reveal_canvas`。工具名单一拼写点 `views/canvas/mod.rs::CANVAS_TOOL`，id 提取 `canvas_id_from_tool_result`（认得 harness 的 JSON 字符串形与对象形两种 wire 形状） |
| 集成测试 | `tests/canvas_wire.rs` | 全链 wire 对拍（**逐形状键集相等**，期望集从解析回来的契约类型序列化派生，含 `reveal`/`stroke`/`bend`/双 head/`timeline`）+ AI 模板工具名求解（读 `CANVAS_TOOL` 常量的字面量）+ 事件三角色端到端（`--features test-helpers`） |
| 真机 QA | `qa/canvas/` | 见 §9 |

## 2. 数据模型

- **一张画布 = 一个无限单页文档**（无 Cowart pages 子层；库列表即页列表）。`CanvasDoc { id: "cv-<uuid-simple>", title, owner_user_id?, project_id?, revision: u64, shapes, decks, created_at_ms, updated_at_ms }`——时间戳一律毫秒 `_ms` 后缀（`MessageRecord.timestamp` 单位歧义教训）。
- **`Shape` tagged enum，10 变体**：`Geo { form: GeoForm(rect/ellipse/diamond/triangle/hexagon/pill), text }` · `Ink`(点序列 `[x,y,pressure]` f32 三元组，shape-local 坐标) · `Text` · `Note` · `Image { asset_id, natural_w/h }` · `Frame`(容器，可 aspect_locked) · `Html { asset_id }` · `Arrow { start/end: ArrowEnd（可 bind 形状 id，x/y 为解绑回退）, bend, head_start, head_end }` · **`Path { d, closed }`**（2026-09-12）· `AiImageFrame { prompt, reference_asset_ids, status: Draft|Pending|Done|Failed }`。公共字段经 `#[serde(flatten)]` 摊平（`a_shape_round_trips_with_type_tag_and_flattened_common`）；未知 type 解析**失败而非静默丢弃**。`Shape::asset_ids()` 是孤儿 GC 走的引用清单；`Shape::style()` 是「哪些变体带 `ShapeStyle`」的唯一答案（Geo/Ink/Text/Note/Arrow/Path 有，Image/Frame/Html/AiImageFrame 无）。
- **绘图基础设施扩展（2026-09-12，spec §2；服务端零新 RPC、零新 action）**——全部 `serde(default)` 向前兼容旧文档，**不建第二份文档模型**（D7）：
  - `ShapeStyle.stroke: StrokeKind { Solid(默认) | Sketch | Dashed | Dotted }`；`ShapeStyle.color` 从「任意字符串」收成 **7 个命名槽位 `PALETTE_SLOTS` 或 `#rrggbb`**（`is_hex_color` 是唯一的 hex 谓词，闸与 Panel 的画笔共用）。
  - `Arrow.bend: f64`（弧中点相对直弦的带符号垂直位移，世界单位，0 = 直线）· `head_start: ArrowHead`（默认 `None`）· `head_end`（默认 **`Arrow`**——没要头的箭头仍是箭头，`ArrowHead::arrow` 是那个 serde default fn）· `ArrowHead { None, Arrow, Triangle, Dot, Bar }`。
  - `Path.d` ⊂ SVG path：`M L H V Q C Z`（绝对 / 相对；相对与 `H`/`V` 在解析时就地解成绝对 `PathCmd`，消费者从不追踪当前点），坐标相对 `x,y`（`Ink` 约定），上限 `MAX_PATH_D_BYTES` = 64 KiB；`parse_path_d` 是**唯一解析器**（服务端闸、Panel 渲染、导出、手绘合成全经它），`cmds_to_d` 是逆向；**刻意无 `A` 弧命令**，弯曲箭头以三次曲线链表达（§6）。
  - `ShapeCommon.reveal: Option<Reveal { start_ms, duration_ms, ease: Linear|EaseOut(默认)|EaseInOut, mode: Draw(默认)|Fade|Wipe }>` 与 `CanvasDoc.timeline: Option<Timeline { total_ms?, hold_ms }>`（经 `SetDocMeta.timeline: Option<Timeline>` 写：`None` 不动、`Some(t)` 替换、**`Some(Timeline::default())` 清空**——applier 从不存空 timeline，`Timeline::is_empty`）。reveal 是**播放时的 draw-on**（Play 按钮 / 动画 SVG 导出），不是共享画面上的实时动画。`MAX_REVEAL_MS` = 600 000（10 min）。
  - **闸全在契约里，只拒不改写**（`check_title` 纪律）：`check_color` · `parse_path_d`（空 / 首命令非 `M` / 子集外命令 / 参数数错 / 非有限数 / 超上限）· `Reveal::check`（`duration_ms ≥ 1`，`start_ms + duration_ms ≤ MAX_REVEAL_MS`，**checked_add**——`u32::MAX + 1` 必须拒不能回绕成早期时刻）· `Timeline::check` · `bend.is_finite()`（JSON 载不了 NaN，这一臂只守进程内构造点）。守卫：`check_color_admits_the_slots_and_six_digit_hex_only` · `parse_path_d_accepts_every_command_and_resolves_relative_forms` · `parse_path_d_refuses_what_is_outside_the_subset` · `the_path_cap_is_flush_and_measured_in_bytes` · `cmds_to_d_round_trips_through_the_parser` · `reveal_and_timeline_bounds_are_gated` · `new_enum_variants_spell_snake_case_on_the_wire`。
  - **两条 wire 裁定**（`an_old_document_parses_and_new_option_fields_stay_off_the_wire` 同时钉住两条）：① `stroke` / `bend` / `head_start` / `head_end` 是**普通 default 字段，重序列化时出现在 wire 上**（`"solid"` / `0.0` / `"none"` / `"arrow"`）——本 build 写出的形状**总带这些键**，别把它们的出现读成漂移；② `reveal` / `timeline` 是 `Option` + `skip_serializing_if`，**未设时不在 wire 上也不在盘上**，无动画的文档序列化得与它们存在之前逐字节相同。
  - **`check_color` 接受 `""`，且这不是漏洞**：`ShapeStyle::default()` 铸的就是 `""`，闸之前写盘的每个形状存的也是 `""`；Panel 拖一下就是把形状**原样**再 upsert 一遍，拒 `""` 等于让所有存量形状不可移动。每个渲染器把 `""` 读成 `default` 槽位（`toolbar.rs::slot_selected` 同款）。**一道闸不许拒掉默认构造函数铸出来的值**——FEATURE_LOCATOR 附录 D.7.33。
- **z 序 = `FracIndex`**：`0-9A-Za-z` 62 进制字典序分数索引（ASCII 序即 rank 序，裸字符串比较就是 z 序），`between()` 缝隙收窄时**加长不重排**（重排会重写兄弟行）；从不铸出以最小位 `0` 结尾的索引（其下方任何长度都无空间）。守卫：`frac_index_between_is_strictly_ordered` / `frac_index_repeated_inserts_stay_bounded_and_ordered`（1000 次头插长度亚线性）/ `between_above_the_greatest_digit_still_finds_room`。
- **Slides = `Deck { id, title, frame_ids }`** 引用画布上的 `Frame` 形状；`frame_ids` 本身就是页序（**刻意不用分数索引**——列表小，整表重写）；播放不复制内容。
- **写入协议 ops-based**：`CanvasOp = UpsertShape | DeleteShape | SetDocMeta { title, timeline? } | UpsertDeck | DeleteDeck`，唯一写入口 `canvas.apply`。
- **上限常量**（全在契约模块，量纲按字节——CWE-400 教训）：`MAX_ASSET_BYTES` 10 MiB · `MAX_HTML_ASSET_BYTES` 2 MiB · `MAX_SHAPES` 5000 · `MAX_OPS_PER_APPLY` 500 · `MAX_TITLE_BYTES` 200 · `MAX_PATH_D_BYTES` 64 KiB · `MAX_REVEAL_MS` 600 000 ms · `MAX_INK_POINTS` 10 000（validate.rs）。
- **标题闸 `check_title`（2026-08-17 补）**：`title` 有且只有两个写者——`canvas.create` 的可选 title 与 `SetDocMeta`——而在此之前**两个都不校验**：形状数/批量 ops/墨点/素材字节全有上限，唯一一个给人看的字符串一个都没有。闸住空白、控制字符（换行会撑破它现在赖以导航的单行行，也是在模型读回的文本里伪造结构的形状）与超 200 B。三条纪律：① 闸**住在契约里**，Panel 调的是同一个函数、按同样的理由拒同样的字符串；② 闸**只拒不改写**（`apply_ops` 存的就是收到的，规范化的闸会让盘上的值不等于调用方发的值；trim 归输入端）；③ 闸在**写**上，不在读上——盘上早于闸的长标题照常 list / get（读侧闸会让存量画布同时从每个面消失，正是 `list` 出声跳过所要避免的）。守卫：`create_refuses_an_inadmissible_title_instead_of_defaulting` · `a_set_doc_meta_over_the_title_cap_lands_nothing_from_its_batch`（含批内兄弟 op 也不落盘、不烧 revision）· `a_stored_title_that_predates_the_cap_still_lists_and_opens` · 契约侧 `the_title_cap_is_measured_in_the_unit_it_is_named_for`。**刻意不进工具 `DESCRIPTION`**：拒绝语自陈其因，模型下一轮自愈（A2），不值那几十字节。
- **持久化**：`atomic_write_file`（temp + fsync + rename）；读-改-写按构造是一个临界区（doc_io 模块边界）；创建路径**同属**读-改-写（id 先铸好走同一 `lock`）。坏 doc.json：`list` 点名 warn 跳过（跳过必须出声），`get` 报 `Internal`——「解析失败」和「没有」是两个答案（`a_corrupt_doc_json_is_skipped_loudly_by_list_but_errors_on_get`）。

## 3. 并发协议（乐观锁 + 实时广播）

**服务端**：`apply(id, base_revision, ops)` 在每画布锁内比对 `doc.revision != base_revision` → `CanvasError::Conflict { current_revision }`；通过则就地应用、`revision += 1`、原子落盘、**在同一临界区内发布事件**——`DocGuard::commit(&mut self)` 刻意与孪生 `meta.rs` 不同（那边 `commit(self)` 消费 guard 释放锁）：变更+落盘+发布同一锁作用域（roster 先例），**事件序按构造等于提交序**。守卫：`events_publish_in_revision_order_under_contention`（并发 20 次 apply 断言 revision 序列严格递增）、`concurrent_applies_serialize_one_wins_one_conflicts`、`a_dropped_guard_writes_nothing`。

**错误码**：`aleph_protocol::jsonrpc::REVISION_CONFLICT = -32031`（实现定义区间；2026-08-17 从 `src/gateway/protocol.rs` 上移到共享 crate——真源必须在被依赖的一侧，gateway 侧 re-export 保住既有 import 路径），映射唯一发生在 `canvas_error::respond`。冲突既非调用方之错也非我方失败，是三分类外的第四臂——码与它的消费者同批出生。

**Panel 按码分支（2026-08-17 还清的债）**——`DashboardState` 的消息循环曾把 pending RPC 错误解析成 `error.message` 单独一个字符串，Panel 只能按 message 文本 `contains("revision conflict")` 分支。现在消息循环保留完整错误对象（`context.rs::RpcFailure { code, message }`，纯函数 `parse_rpc_error` 单测钉住），`rpc_call` 在**唯一一处**投影回 message（150+ 处 String 消费者与 `admin_refusal` 分类器收到的字节逐字不变），带码面 `rpc_call_with_code` 供需要码的调用方使用。`api/canvas.rs::CanvasApplyError` 在 API 边界分类（`Conflict` / `Other(message)`），editor 按 enum 分支；短语匹配器 `ops.rs::is_revision_conflict` 与其源码对账测试已删。守卫：`a_revision_conflict_is_classified_by_its_wire_code`（两侧读同一个共享常量，改号即编译错）＋ `the_conflict_phrase_without_the_code_is_not_a_conflict`（负半边：文本恰好含冲突措辞的传输错误**不**触发重放——短语匹配时代做不到的断言）。本地铸造的失败（未连上/超时/通道关闭）`code` 恒 `None`，按构造不可能冒充服务端裁决。服务端消息形状照旧钉着（`the_conflict_message_names_the_current_revision`）——但那句话现在只服务人与模型，不再是协议面。

**Panel 冲突恢复**（`interfaces/webchat/src/platform/wide/views/canvas/ops.rs`）：乐观应用（`apply_local` 与服务端 `validate::apply_ops` 同语义，`apply_local_matches_the_server_apply_ops_loop_verbatim` 对拍）→ 单飞发送（一次一批在途，新 ops 进队列合并，`the_queue_is_single_flight_and_acks_promote_queued_ops_in_order`）→ 冲突时 `recover` 整拉 + 队列按序重放重发（`recover_collapses_the_refused_batch_and_the_queue_in_order`）。undo/redo：ops 可逆（`invert`：upsert→前值 upsert/无前值 delete；性质测试 `apply_then_apply_inverse_round_trips_random_op_sequences`），栈上限 200。

**实时对账**（`interfaces/webchat/src/platform/wide/views/canvas/reconcile.rs`，纯决策表）：收 `canvas.updated` 帧 → `revision == local+1` 增量应用；**自己的回声**按 `inflight.base_revision + 1` **且 ops 逐字节相等**识别后丢弃（revision 单独会误吞赢得同一 revision 竞速的**外来**批次；`actor` 刻意不是判据——同一用户两个标签页共享 actor，B 必须应用 A 画的）；`revision <= local` 陈旧不动；跳号整拉 `CanvasApi::get`（增量应用会静默跳过缺失 ops）。守卫：`a_foreign_batch_at_the_echo_revision_is_not_mistaken_for_the_echo` / `our_own_inflight_echo_is_dropped_by_revision_and_ops_match` / `a_revision_gap_refetches_the_whole_document`。

## 4. 可见性（一个谓词三张脸）

判据：owner 或（`project_id` 关联 且 `roster::is_member`）；`actor == None`（cron/tests）不设限——与 partition 孪生同约定。单一源 `src/gateway/visibility.rs::canvas_visible_to(owner, project, actor)`，body 只 delegate `roster::is_member` + `owner_or_legacy`，不复刻成员判断。

| 面 | 解析器 | actor 来源 |
|---|---|---|
| RPC | `canvas_visible` | `visible_owner_filter()` |
| 工具 | `ambient_canvas_visible` | `ambient_actor()`（`CALLER_USER` 在 spawn 出的 run 里恒 `None`，接 RPC 孪生=静默恒真，§5.22 round 2 ⑤） |
| 事件 | `SessionIdentity::ByCanvasScope { owner, project }` | 连接身份；臂 body 只许调 `canvas_visible_to` |

- **no-oracle**：不可见的画布与不存在的画布逐字节同形（`projects::project_not_found` 先例）；stranger 探测 `canvas.apply` 拿到的是 not-found **绝不是** conflict（revision 会成为存在性 oracle）——`apply_by_a_stranger_is_refused_as_not_found_never_conflict`。`gate_canvas` 对 store 错误也 fail-closed。
- **owner 盖章**：RPC 面 `scope::ambient_owner()`（gateway dispatch 里 `CALLER_USER` 活着）；工具面同样盖 owner——两处都登记在 `visibility.rs` 的 `AMBIENT_OWNER_CENSUS`（who-owns 问，与 who-asks 分开）。
- **`canvas.delete` 是唯一 owner-only 动词**：可见性放行 roster 成员后，owner 闸以 `PERMISSION_DENIED` 拒绝（他看得见，没有存在性可藏——诚实的拒绝自报其名）。**刻意无 org-admin override**：handlers 不携 `SecurityStore`，admin 收割去 store 根目录操作。
- `method_visibility.rs`：`canvas.list` = `ListFiltered`，其余六个 addressed 方法 = `KeyChecked`；`canvas.create` 是创建面刻意不登记（`projects.create` 同裁定，其 project 关联写入经 `project_visible` 闸——`create_with_a_foreign_project_link_is_refused_as_not_found`）。
- lane：读方法后缀恰是 `get`/`list`，Query 启发式已覆盖，`lane.rs` 零改动；`every_canvas_read_lands_in_query_lane` 钉住防未来改名漏 lane。
- 三角色端到端：`canvas_updated_admits_owner_and_roster_member_and_refuses_stranger`（event_visibility 全链）+ `tests/canvas_wire.rs::a_real_apply_broadcasts_a_frame_the_visibility_plane_scopes_correctly`。

## 5. 模型工具面（`canvas` 单工具多 action）

R8 孪生：`list / create / get(detail: summary|full) / apply(ops) / insert_image / insert_html / read_asset`。纯 I/O 翻译（R4/R7）——每个判决（可见性/冲突/素材闸/mime）都是 `CanvasStore` 的，**与 RPC 同一枚 Arc**（事件总线所在那枚，`workspace_manage` doc 教训）。

- **`apply` 不收 `base_revision`**：模型只会回声一个它上一口气读到的数。工具内部自读 revision → apply → 冲突按冲突点名的 revision 重试**一次** → 二次冲突压成紧凑错误交模型自愈（A2：让模型看见并自愈，不在 harness 里做重试矩阵）。`apply_retries_once_on_conflict`。
- **刻意无 `delete` action**：整画布删除是 RPC 面的 owner-only 动词；`apply` 的 `delete_shape` 覆盖一切编辑需要，模型侧的不可逆整文档动词只买来一个确认门问题。
- **`insert_image` 的 `location` 三形态**：`data:` URL 直接解码；本地路径只允许 `get_data_dir()` 树内或 `std::env::temp_dir()` 树内（**两边都 canonicalize 后再比**——§5.22 存储/展示形态判据；`insert_image_rejects_paths_outside_data_and_temp_roots`）；`https://` 经 reqwest 10s 超时 + Content-Type 必须 image/* + 字节上限。`frame_id` 给出 → 读框 bbox 放置 + 删除该 AiImageFrame（`insert_image_replaces_a_frame_in_place`）。
- **`insert_html`**：正文过 `MAX_HTML_ASSET_BYTES` → `put_asset(text/html)` → 16:9 Frame + Html 子形状（`parent_id`=frame），或 `frame_id` 替换模式。
- **`get(summary)`**：形状清单 + bbox + ≤80 字符文本摘录，省 token；`full` 整 doc；选区随 get 返回不设独立 action。**`marks` 字段（2026-09-12）**：每行只在非默认时出现——`~<stroke>`（描边非 solid，词取 wire 拼写）与 `@<start>+<duration>ms`（带 reveal），两者都有时空格相接，平凡行**不增一个字节**（`summary_marks_name_non_default_stroke_and_reveal_compactly`）。
- **DESCRIPTION 的运行时事实段（2026-09-12）**：一段话列出 10 种形状与绘图字段一览、`path.d` 的命令子集 / 64 KiB / shape-local 坐标、颜色槽位与 hex、「sketch 抖动由 Panel 按形状 id 播种所以处处一致」、「reveal 是 Play 时的 draw-on 不是实时动画」。三问答案与理由在 `definitions.rs` 常量 doc 的日期化注记里；手绘风格画廊**刻意不进**（D10：prompt 知识归 skill）。
- **登记**：`definitions.rs`（描述指常量）、`create_tool_boxed` 臂、`groups.rs` `content_gen` 类、constructor 构造段+schema 段、dispatch 臂、`CHAT_DEFER_FAMILIES += "canvas"`（work/code 可见 chat 不进，`_` 词界连带覆盖未来 `canvas_export`）、`BuiltinToolConfig.canvas_store`（`Option<Arc<CanvasStore>>`，未接=工具不注册）。**不上 `READ_ONLY_TOOLS`**——一名多路复用读写，声明幂等等于告诉 exec tier 写是读（`file_ops` 同款裁定）。
- **棘轮账（2026-08-17，见 definitions.rs 常量 doc 的日期化注记）**：`CATALOG_DESCRIPTION_CEILING_BYTES` 102 000 → **102 955 B**（钉实测，刻意不留 slack）——基线自测 101 872 B（此前 +3 139 slack 已被兄弟轮消耗到 +128，均非本分支），canvas 自身份额 **+1 083 B** 即整份 DESCRIPTION，三问已答（运行时事实：Panel 实时联动/两个准入根/内部 revision 处理/框替换语义；强模型猜不出部署准入根；无别的工具说过）。`REGISTRY_SCHEMA_CEILING_BYTES` 92 746 → **92 798 B**（+52 B **全部**是 origin/main 语音重构合并 `5ae1814ad` 带来的无主漂移，canvas 按构造贡献零——注册门控在 `canvas_store` 上，无条件 map 够不到它）。`tools_without_an_unconditional_schema_are_pinned` 129 → **130**（+1 canvas，与 generation 工具同类）。**2026-09-12 再抬一次**：`CATALOG_DESCRIPTION_CEILING_BYTES` 按 Linux 实测重钉，增量**全部**是上面那段运行时事实（唯一红的是这一条棘轮测试，红的名单就是预期那份）；新数字与三问答案**只写在 `definitions.rs` 常量 doc 的日期化注记里**，本文不抄第二份。`REGISTRY_SCHEMA_CEILING_BYTES` 本轮零改动——canvas 的 schema 仍按 `canvas_store` 条件注册，无条件 map 够不到它。

## 6. Panel 右栏体与编辑器（`views/canvas/`，22 文件）

本节记录 Tauri 版的实现。当前 NSH 从 Chat 的画布库打开共享右栏，切换视图后按资源恢复编辑状态。宽屏与会话并排，窄屏可以在会话和画布之间返回。Web 支持当前 `/canvas/<id>` 深链接。 / This section records the Tauri implementation. Current NSH opens Canvas Library in the shared Chat workspace and restores editing state by resource when switching views. It opens beside the transcript on wide screens and provides Back on compact screens. Web supports the current `/canvas/<id>` link. [CanvasLibrary](../../interfaces/panel/modules/chat/CanvasLibrary.tsx) · [Canvas QA](../../qa/nsh_s2_shell/canvas_loopback.py)

纪律：逻辑模块全部**无 DOM 纯函数** + native 单测（交互状态机 `interaction.rs`、ops 求逆 `ops.rs`、对账 `reconcile.rs`、视口数学 `viewport.rs`、freehand 轮廓 `freehand.rs`、deck ops `decks.rs`、素材摄取 `asset_ingest.rs`、导出序列化 `export.rs`、**几何表 `geo_path.rs`、手绘 `sketch.rs`、箭头 `arrow_geom.rs`、播放 `reveal.rs`、吸附 `snap.rs`**）；组件只做接线（`editor.rs`/`mod.rs`/`toolbar.rs`/`text_edit.rs`/`present.rs`/`ai.rs`/`library.rs` 的 view 半）。

- **画布是右栏工作区的一个体（2026-09-12，spec D1–D5）**：`state/layout.rs::WorkspaceBody { Artifacts, Deliverables, Tasks, Canvas }`，`available(is_team)` 答「这个会话提供哪几个体」（单 agent `[Artifacts, Canvas]`，team `[Deliverables, Tasks, Canvas]`——白板不是团队产物，两边都有），`coerce_body` 把存下的体投影到该列表（不在列表里回落第一项，**不回写**信号，所以从 team 切到单 agent 再切回来 `Tasks` 还在）。`interfaces/webchat/src/components/workspace_panel.rs` 的头部是这个切片上的 tab 条（普通 map 不是 `<For>`：两三个静态变体，只随 team-ness 变），浏览器直播视图按 spec 只加一个变体 + 一条渲染臂（D2：别给画布造私有开关，那是 browser 的第二个真源）。**旧形态是独立 tab `PanelMode::Canvas` + `/canvas` 路由 + 左栏 旧侧栏 + phone 只读列表，四样全删**（`/canvas` 经 `from_path` 回落 `Chat`，`the_retired_canvas_route_falls_back_to_chat`）。理由是 D0：agent 在对话里画图，画布必须在对话旁边，而不是在一个要用户离开对话才能到的分区里。
- **Canvas 体 keep-alive，其余三体按需挂卸**：`WorkspacePanel` 里 Canvas 体挂在一个 `style:display` 切换的容器下，**永不 `<Show>` 卸载**；Artifacts / Deliverables / Tasks 是 fetch-on-mount 列表，没什么可丢，沿用挂卸。硬约束来自 `CanvasView` 里的东西：三条 liveness 线、相机、undo 栈、在途批次——卸载一次就是重拉库 + 订阅抖动 + 丢掉正在画的板子。编辑器的窗口级键盘手柄据此改闸：`editor.rs::canvas_body_visible` = 聊天路由 **且** Split **且** 选中 Canvas 体（`WorkspaceState::showing_now`，untracked 读；`None` 读作**不可见**——答不出「在不在显示」不是编辑许可），少任一条 Delete / Space / 粘贴都会打到一块没人看见的板子上。→ FEATURE_LOCATOR 附录 D.7.30
- **自动弹开（spec D5，镜像浏览器 L2）**：`views/chat/events.rs::canvas_auto_reveal` 只挂在 `subscribe_run_events` 的**实时 `agent_trace` 臂**上、`is_foreground` 门内——**不在 `apply_trace_event` 里**，因为那个投影与 `replay_run` 共用，重放旧会话会把几天前的画布弹出来；后台 run 永不弹到用户正在读的对话上。规则整份是纯函数 `auto_reveal_decision(mode, muted_run, this_run, canvas_id)`：无 `canvas_id` 不动（`list` / 拒绝 / 错误都不带）；`muted_run == this_run` 不动（用户本 run 手动收起过——`LayoutToggle` 收起走 `collapse_by_user(active_run_id)`，闲时收起**清空**静音而不是留一个陈旧 id）；已 Split 只切体 **不重跑 `set_layout`**（那会重写 `localStorage`、清掉一个用户已经看着的徽标）；其余开面板。`reveal_canvas` 是每个「给我看这张画布」入口的唯一路径（自动弹开、工具卡「在画布中打开」——后者传 `switch_to_split=true`，点击本身就是开面板的请求；体 tab 只 `body.set`，面板已经开着）：**已经开着的画布不重开**——`open_canvas` 先清 `doc` 再拉，等于每次工具调用把编辑器拆一遍，而模型画一张图要调很多次；开着的文档由 `canvas.updated` 对账保持最新，那正是那几条线的用途。`reset()`（换会话）清静音、**保留** mode / body / width——那三样是用户对窗口的常设选择，不是会话状态。守卫：`a_result_without_a_canvas_id_reveals_nothing` · `collapsing_during_a_run_mutes_that_run_and_no_other` · `an_open_pane_is_only_switched_to_the_canvas_body` · `reveal_selects_the_body_and_opens_the_pane` · `collapse_by_user_records_the_run_and_an_idle_collapse_clears_it` · `reset_clears_the_mute_and_keeps_the_pane_preferences` · `the_canvas_id_is_read_out_of_the_json_encoded_string_the_harness_emits`（生产 wire 形：harness 把工具输出 JSON 编码成 `Success.output` 里的**字符串**，只认对象形的读者在生产上永久哑掉）。→ 附录 D.7.31
- **左缘 resizer（spec D6）**：`WorkspacePanel` 是 `--aleph-workspace-w` 的**单一写者**，写在**文档根元素**（`<html>` 的 inline style）而不是 spec 说的 `ChatView` 根上——那个 token 有**三个**读者：面板自己的 `w-[var(--aleph-workspace-w)]`、`views/chat/view.rs` 的 `pr-[…]`、`app.rs::ChatBandChrome` 的 `right-[calc(… + 8px)]`（LayoutToggle 贴在面板前缘），而 band chrome **不在 `ChatView` 子树里**，能覆盖三者的作用域只有根。`None` 是**移除**属性让 `:root` 的 40% 默认接管，不是把 40% 再写一份。拖动中只写 `width_px` 信号，指针抬起才 `set_width` 持久化到 `localStorage aleph.panel.workspace_w`；双击复位；clamp 纯函数 `clamp_width(px, viewport_w)` = `[280px, 80% 视口]`，视口窄于 280 时下限赢（`u32::clamp` 在 min > max 时 panic）。每设备 UI 偏好归 Panel 本地（相机状态同理）。→ 附录 D.7.32
- **画廊改宿主为 picker（D4）**：`library.rs::CanvasPicker` 是头部 strip 上的触发按钮（标签 = 开着的画布标题或「库」）+ 弹层（**外点关闭走 window `pointerdown` 监听 + `root_ref.contains(target)` 判内外**，不是 `theme_toggle.rs` 那种 `fixed inset-0` 点击捕获层——弹层住在右栏 `aside` 里，而 aside 的 `glass` backdrop-filter 让它成为 `position:fixed` 后代的**包含块**，捕获层只盖得住右栏，点聊天列弹层不关（真机 2026-09-13，附录 D.7.34；目录 census `no_canvas_popover_dismisses_through_a_fixed_catcher`）。代价：`pointerdown` 早于 `blur` 到达，关闭先卸掉 `CanvasList`，行内改名输入框随后的 blur 打在已释放的信号与 `Callback` 上——行输入只 `commit_rename.try_run`、`end_rename` 全部 `try_` 读，释放读作「没有在编辑」（`a_blur_after_the_edit_is_disposed_commits_nothing_and_does_not_panic`，附录 D.7.19 第三张脸）；弹层里与 `WelcomePane` 内嵌的是**同一个 `CanvasList`**，「库里有什么」只有一种渲染。旧的四条纪律一条不变：
  1. **三条 liveness 线留在 `CanvasView`**（keep-alive，全程挂载一次），`CanvasList` 随弹层开合挂/卸。装在列表里＝每次打开都重拉 + 订阅抖动，且是「库里有什么」的第二个答案；列表是 `rows` 的纯消费者 + `open_canvas` 的写者，写动作后的 refetch 是另一个理由。
  2. **`<Show>` 包 `<For>`，不是一个读 `rows` 的闭包包 `<For>`**——后者每帧重建它返回的东西，而它返回的正是 `For`，键控就成了装饰。
  3. **`For` 只按 id 键控，行自己用 memo 读数据**。把 `revision` 折进 key（旧库列表的做法）＝正在画的那张画布的行每批 ops 重挂一次；而 memo 读在**叶子**上（没有闭包包住整行），因为包住整行的闭包会重建它返回的子树，而子树里有重命名输入框。
  4. **三态不是两态**：`rows_loaded` 区分「还在问」/「你没有画布」/「没有匹配」——phone 端本来就有这个判据，宽端没有，于是冷加载期间对着一个还没问过的库说「还没有画布」。
  弹层里的过滤词 / 已武装的删除 / 打开的重命名全是**组件局部**状态：都是这一次造访的交互态，弹层关掉就丢是安全方向（一个活过造访的武装删除会在另一个上下文的点击上开火）。
- **重命名 = `SetDocMeta` 的第一个人类生产者（2026-08-17 接线）**：op、服务端 applier、模型工具面随子系统一起出厂，缺的只是人够得到的入口，所以人建的每一张画布永远叫 `Untitled`。列表化导航之后这不再是缺憾而是前提。两个面（列表行内 / 头部 strip 标题）走**同一个函数** `library::submit_title` → `rename_canvas`：同一道契约闸、同一个 no-op 跳过（改成同名也会烧一个 revision 并向每个客户端广播一帧）、同一份基准 revision 优先级（`pick_known_state`：开着的 doc 压过列表行——doc 每帧对账，rows 等一次独立的 list 往返）、**冲突重试一次**（镜像工具面纪律；重命名没有可 rebase 的东西，照原样重放就是对的）。重试读 canvas 但**刻意不 adopt 信封**——只取那一个整数，替换掉 doc 会丢掉用户正在拖的形状；新标题经 `canvas.updated` + `reconcile.rs` 到达开着的文档，与任何别的客户端的编辑同路。两条终局分岔是有意的：Enter 是「我说了算」，被拒就把红字留在输入框里；blur 是「我要走了」，把人困在一个他已经离开的红框里比丢掉一个闸本来就不会收的标题更糟。**终局本身也是共享的（2026-09-13）**：`library::end_rename(editing, draft, error, keep_open, submit)`，闸在**编辑态**（正在改名的画布 id，两面同形 `Option<String>`）而不在「有画布开着」——结束编辑会把聚焦中的输入框卸掉，浏览器补一次 `blur`，闸在编辑态那第二次调用是 no-op，闸在别处它就是第二个 `set_doc_meta`：头部 strip 自带的那份拷贝正是这样，真机抓到 Escape 提交草稿、Enter 一次改名烧两个 revision（`a_rename_ends_once_and_a_second_commit_after_it_sends_nothing` · `the_header_title_ends_its_rename_through_the_shared_gate`）。
- **搜索是客户端纯函数**（`filter_rows`，标题 + id 双匹配——id 是模型在聊天里报回来的东西）。R4：没有服务端画布搜索，加一个就是「什么匹配」的第二个答案。
- **三层同变换**：外层捕获 pointer/wheel → `Camera{x,y,zoom}` 单 CSS transform；中层单 `<svg>`（`<For>` 按 shape id 键控，z 排序按 `FracIndex` 字典序）；上层 HTML overlay（文本编辑/iframe/AI 面板/选择手柄）。`the_svg_and_css_transforms_agree`。
- **三条 liveness 线**（`mod.rs`，keep-alive 容器所以全挂 mount）：`is_connected` 门控的加载/重连 Effect（`WorkspacesView` 惯用形）；`subscribe_topic(canvas::TOPIC)` 每 mount（ledger 重连重放，**不进 `BASE_TOPICS`**）；帧消费 → 刷库行 + `reconcile.rs` 对账。
- **toolbar.rs**（计划外新增，见 spec 偏差记录）：浮动工具切换器，`CanvasState::tool` 除编辑器建形后回落 Select 外的唯一写者——计划漏了它，没有它每个创建工具都是「无写者的信号」（capability wired ≠ delivered）。**样式面板（2026-09-12）是同一形状的第二次**：渲染器早就画得出 7 色 / 填充 / 三档 / 四种描边，而人建的每个形状都生于 `ShapeStyle::default()`——没有写者。现在 toolbar 是 **`CanvasState::style` 的唯一写者**（`PALETTE_SLOTS` 色块用形状同一个主题 token 上色、hex 输入经契约 `check_color` 闸——面板永远铸不出服务端会拒的颜色、size 三档、fill、stroke 四种），编辑器在每个创建手势**开始时读一次**并穿过整段拖动（`creation_gestures_honor_a_non_default_style_in_preview_and_commit`）；模板 / deck / present 里非建形的 `ShapeStyle::default()` 保留。四种新 form 各有一个工具按钮（`every_geo_form_has_a_tool_button`）。
- **几何只有一份（`geo_path.rs`）**：`geo_cmds(form, w, h)` 是六种 `GeoForm` 的 `PathCmd` 表（rect 与 ellipse 也在内——渲染器里**不再有原生 `<rect>`/`<ellipse>`**，全是 `<path d>`；ellipse / pill 是 κ 三次曲线链；diamond / triangle / hexagon 多边形）。`shape_view.rs` 与 `export.rs` 都经 `shape_view::outline_d(cmds, stroke, seed)` 出 `d`，谁都不再各持一份 rect/ellipse 字面量；箭头求交与手绘也从它取轮廓。⚠️ 顺带的可见变化：Geo rect 原来带 `rx=4` 圆角，走多边形后是直角。
- **手绘描边（`sketch.rs`，D9）**：tldraw `PathBuilder.toDrawD` 的移植，**不引 rough.js、不引任何 JS 依赖**——顶点抖动 ≤ 描边宽 / 3、直角处二次曲线圆角（钳到较短邻边一半，短边不反折）、两遍叠画；曲线命令带着控制点一起动。**种子 = 形状 id**（FNV-1a → xorshift128），坐标 shape-local、两位小数取整，所以 `d` 串跨客户端、跨实时视图 / 导出**逐字节相同**，移动形状不重掷抖动——这正是 DESCRIPTION 里对模型许的那句「处处一致」。输出是契约 path data，`parse_path_d` 读得回（`output_is_valid_path_data_with_two_passes`）。Dashed / Dotted 仍是 `stroke-dasharray`（`stroke_kinds_map_to_dash_arrays_and_sketch_lives_in_the_path_data`）。
- **箭头（`arrow_geom.rs`）**：绑定端点回退到目标**轮廓**交点——rect / ellipse 解析、其余 form 对 `geo_cmds` 拍平后的多边形求交、非 geo 形状按 bbox（`clip_lands_on_the_correct_rect_edge_in_all_four_quadrants` · `clip_follows_the_ellipse_and_the_polygon_outlines`）；射线沿**直弦**不沿弧（已知简化）。`bend` → 过两端点与位移中点的三点定圆 → **三次曲线链**而非 SVG `A`（契约 `PathCmd` 无 `A`，spec §5；三次链是手绘合成与解析器本来就认得的东西，弯曲 + 手绘不额外花钱）；`|bend| < 8` 视作直线（`a_bend_below_the_threshold_is_the_straight_chord` · `positive_and_negative_bends_mirror_across_the_chord` · `a_large_bend_splits_into_more_cubics`）。头标记按 `ArrowHead` 五种计算成元素（`arrow_head_marks_cover_every_kind_and_vanish_when_degenerate`），**仍不用 `<marker>`**——退化（零长）箭头返回空串，同一函数被导出共用（`a_bent_arrow_exports_as_the_shared_arc`）。
- **播放（`reveal.rs`，D8：reveal v1，无 tween）**：带 `Reveal` 的形状包在 `<g class="rv-…">` 里，轮廓元素带 `rv-outline`（Draw 模式加 `pathLength="1"`），其余内容带 `rv-body`；`reveal_css` 把一个 reveal 变成 `@keyframes` + 规则，**只在根带 `rv-play` 类时生效**——不播放的文档渲染得与从前逐字相同，无 reveal 的形状就是可见的。Draw = 轮廓 `stroke-dashoffset` 1→0 占前 **2/3** 时长、填充与正文后 **1/3** 淡入（srt-whiteboard 的两阶段）；Fade = 组 opacity；Wipe = `clip-path inset`。每个动画 delay `start_ms`、`fill-mode: both`；`rv-paused` 冻结——**经自定义属性，不是后代规则**（2026-09-13）：每个动画块末尾写长手 `animation-play-state:var(--rv-play-state,running)`（`play_state_decl()` 一处生成），暂停根只设 `.rv-play.rv-paused{--rv-play-state:paused}`。原因：`animation` 简写会把 play-state 重置为 `running`，且每形状 (0,3,0) 的简写规则压过 `.rv-play.rv-paused *` 的 (0,2,0)——写成后代规则只冻得住 (0,2,0) 的 fade / wipe 组，draw-on 轮廓照跑（真机抓到；`every_animated_rule_reads_its_play_state_from_the_paused_root` 钉「每个 `animation:` 块以那句长手结尾、根设变量」）。动画 SVG 导出带同一份 CSS。**重启靠 play epoch**：keyframe 名带 epoch，bump 一次就重写 `<style>`，每个形状从 t=0 重来而不碰 DOM 节点（`draw_reveal_is_two_phase_and_keyed_by_epoch` · `playback_state_restarts_with_a_fresh_epoch_and_pauses_in_place`）。`timeline_total_ms` = 最晚 reveal 结束或 `total_ms` 覆盖，加 `hold_ms`；Play 按钮**只在有东西可播时出现**，到时自动落回静态。两个面共用 `PlaybackStyle` / `PlaybackButton`：编辑器表面，与 `present.rs`（按帧播放——换页即停，舞台裁到帧所以只见该帧的形状在动）。已知：Dashed / Dotted 轮廓在 `rv-play` 期间按实线 draw-on，播完恢复。
- **哪些字段人手够不到（按 D0 是设计，不是漏做）**：`CanvasTool` 只有 Select / Pan / Draw / Geo(六形) / Note / Text / Frame / Arrow——**没有 Path 工具**；编辑器里也没有 `bend` / `head_start` / `head_end` / `reveal` / `timeline` 的任何输入面（spec §3 的 Panel 表里本来就没列这些入口）。这五样只有 **`canvas` 工具与裸 JSON-RPC** 写得出，Panel 只负责把它们**渲染对**；人建的箭头恒 `bend: 0.0` + 默认头，人建的形状恒 `reveal: None`。真机验证这几样必须从 wire 侧灌（`qa/canvas/README.md` Item 10 的第二条 WebSocket 配方）。
- **吸附（`snap.rs`，Task 4）**：只有 **Move** 拖动吸附——创建拖动 / resize 手柄 / ink / 箭头不吸（spec §5）。每个 bbox 出 4 角 + 中心，每轴坍成三个候选，两轴**独立**取最小 |Δ|，阈内则 nudge 并出一条参考线（可同时一竖一横）。阈值是**世界单位** = 8 屏幕 px ÷ zoom（tldraw 常量，任何 zoom 下屏幕上都是 8 px）；**按住 Alt/Option 传 `None` 绕过**。预览与提交走**同一个** `snapped_translation`（所见即所落，`a_move_snaps_its_preview_and_its_commit_and_clears_the_guides_on_release`）；多选按并集 bbox 当一个箱子吸（`a_multi_selection_snaps_its_union_bbox_as_one`）；选中成员由 **`interaction.rs` 按 id 剔出邻居**——`snap.rs` 自己不剔，把自己列进 `others` 会吸到原地并画两条穿过自身的线（`a_box_listed_among_others_snaps_to_itself` 钉住这个责任边界）。参考线在世界变换内画 `<line vector-effect="non-scaling-stroke" pointer-events="none">`，随拖动结束消失。不做间隙链 / 旋转 / 距离标签。
- **导出**（`export.rs`）：纯字符串 SVG 序列化（镜像 `shape_view.rs` 逐臂——**但几何从不在这里重推**：每个 geo form / path / 箭杆 / 手绘 / 头标记都经实时视图同一批 `geo_path` / `arrow_geom` / `outline_d` 函数，`new_forms_paths_heads_and_strokes_export_through_the_shared_geometry` · `every_geo_form_is_a_path_from_the_shared_table_and_sketch_is_seeded`）→ Blob → `HtmlImageElement::decode` → Canvas2D → PNG。两处刻意差异：image href 内联 data: URL（能力 URL 对别人 401，外部 href 会污染 rasterizing canvas 让 `to_data_url` 抛）；**颜色写死 hex**——主题 token 规则管的是 themed UI，导出是脱离 DOM 的独立文档，`var(--color-*)` 解析不到只会涂黑；hex 是 `palette_var` 同槽位的 light-theme 读数，如印刷定墨（模块 doc「Why this file spells hex colors」）。**动画 SVG（`ExportKind::AnimatedSvg`，2026-09-12）**：同一份序列化 + 每个形状的 reveal hook + 内嵌 `<style>`（epoch 0、根带 `rv-play`），**跳过栅格化**直接下载，打开即播放；无 reveal 时与不带动画的导出**逐字节相同**（`an_un_animated_export_is_byte_identical_with_or_without_animation` · `an_animated_export_embeds_the_reveal_stylesheet_and_hooks`）。PNG 仍忽略 reveal（位图只有一个瞬间）。
- **Decks**（`decks.rs`/`present.rs`）：deck 是文档数据不是 UI 状态，经同一 ops 漏斗（可 undo、广播、revision 检查）。「组成 Slides」的帧序是**阅读序启发式**：center-x 升序、center-y 破平、id 兜底——**刻意不用选区序**（marquee 报文档序=创建序，不是用户看到的），抽屉拖拽重排是启发式误读的纠正路径。播放 `present_camera_for_frame` 纯数学 fit（信箱对称、竖帧横视口 fit 高度）。**舞台 = 编辑器表面，不是窗口（2026-09-13）**：`PresentOverlay` 是表面（`relative`）上的 `absolute inset-0`，`ResizeObserver` 量舞台自己的盒子喂 `viewport_size`，纯函数 `stage_viewport(measured, current)` 决定「量到的盒子赢、退化测量（0×0 / NaN——keep-alive 体 `display:none` 时就是）保留现值、窗口尺寸只是布局前的种子且永不覆盖已量出的舞台」；observer 存 `StoredValue`，cleanup 里 `disconnect`。拖 resizer、改窗口都在演示中实时重 fit。此前是 `fixed inset-0` + `window.innerWidth/Height`——受同一个包含块意外它其实只盖右栏、看着盖对了，而 fit 与 `clip_inset` 按窗口算，1600×1000 下幻灯片会溢出右栏 601 px（`a_measured_stage_wins_over_the_window_seed_unless_degenerate`，附录 D.7.34）。
- **AI 三流程**（`ai.rs`，Panel 零业务逻辑）：① AI 图片框——选框输 prompt 点生成，**发送前**先把框 upsert 成 Pending+参考 asset ids（每个客户端实时看到徽标翻转），参考图经 `canvas.asset.get` 拉 base64 作附件（能力字节路由是给 `<image href>` 的，不作回读通道）；② 标注重生成——合成标注 PNG（复用 export 管线）→ `asset.put` → 原图+标注图两附件，指示放 `x+w+40` 原图右侧；③ 消息模板点名 `canvas`/`image_generate` 两个真实注册名——**散文里的工具名是第二份拷贝**（§4.11 round-12），单测钉拼写、`tests/canvas_wire.rs::every_tool_the_panel_canvas_templates_name_resolves_in_the_real_tool_table` 对真工具表求解。发送走 `session_dials_for_send` 共享规则（voice 路径的教训：传 `None` 的 send 点静默忽略会话的 agent/model/tier 选择）。
- **AI 框创建入口**：编辑器 `insert_ai_frame` 回调（视口中心铸 Draft 框，`ai::insert_frame_ops` + undo）——同样是「没有它整条流程只有模型够得到」的接线。

## 7. 安全边界

1. **iframe 沙箱**：`Html` 形状经 `<iframe sandbox="allow-scripts" srcdoc=…>` 渲染，**不给 `allow-same-origin`**——模型 HTML 跑在 opaque origin，够不到 Panel 的 RPC/storage/cookie。srcdoc 经 `canvas.asset.get` 拉文本并按 asset_id 缓存；iframe 指针事件默认穿透（`pointer-events:none`），选中后才 `auto`。**源码级 census**：`the_iframe_is_sandboxed_with_scripts_only_and_never_same_origin` + `no_iframe_exists_outside_the_censused_one`（shape_view.rs）。
2. **素材闸**（全在 store，两张脸共用）：字节上限按 mime 分档（`the_asset_byte_cap_is_keyed_by_mime`）；mime 白名单单表 `ASSET_MIME_TABLE`（png/jpeg/webp/gif/svg+xml/html，大小写/空白归一化）；asset_id 解析器＝穿越闸（恰 64 hex + 白名单 ext，`parse_asset_id` 只认 `put_asset` 铸得出的，`a_path_traversal_id_is_rejected_before_touching_disk`）。
3. **能力 URL**（第二 ingress，逐条重申 `/ws` 的守卫而非继承）：cap 由已过可见性闸的 `canvas.get` 铸（TTL 10min——画布可见性是活状态，roster 一改即撤，TTL 就是容忍的判决陈旧度；素材字节反正 content-addressed `max-age=3600` 浏览器缓存）；cap 是 bearer secret 所以是**路径段永不是查询参数**（`?cap=` 会活进 access log）；URL 里的 `canvas_id` 不被信任为 scope——服务端从 cap 解析画布，URL 段必须 MATCH，不匹配=plain not-found。
4. **text/plain 裁定**：`text/html` 素材经能力 URL 必须以 `Content-Type: text/plain` 返回（裁定不是回退）——HTML 只在 sandboxed iframe srcdoc 里渲染，直开能力 URL 不能变成同源 HTML 页（那页够得到 gateway origin 的 storage 与 RPC）。`html_asset_is_served_as_plain_text`。
5. **SVG CSP**：`image/svg+xml` 保留类型（`<image href>` 渲染不了 text/plain）但携 `ARTIFACT_DOCUMENT_CSP`（`default-src 'none'` + `sandbox`）——直开时强制 opaque origin 禁脚本，子资源（图片）用法不受影响（CSP 作用于作为 document 的响应）。`an_svg_asset_keeps_its_type_but_is_sandboxed`。
6. **错误纪律**：`CanvasError` 无 `From<String>`（`?` 能自动转换的那刻，下一个调用方错误默认变回 internal）；handler 自写 `INTERNAL_ERROR` 被源码守卫拒。
7. **键集相等**：响应从契约类型**构造**（超发=编译错误），`the_canvas_responses_carry_the_contract_and_nothing_else` 的期望集从契约类型序列化派生，非字面量清单。

## 8. 刻意不做清单（YAGNI 记录，防重提）

Spec §6 原批 + 实施中新增裁定：

- **CRDT / OT 实时协同**——乐观锁 + 广播已覆盖「人+模型交替写」的实际场景。
- **Cowart pages 子层**——库即页列表。
- **跨设备相机同步**——每设备 UI 偏好归 Panel 本地（多设备判据反向适用：这个值对第二台设备**不**成立）。
- **每形状旋转、画布缩略图、HTML 对外导出、phone 画布、独立 CLI/TUI 客户端面**。⚠️ 本行 2026-09-12 订正：此前写「HTML/SVG 对外导出」不做，而**动画 SVG 导出已随 reveal 一起交付**（§6）——留下的是 HTML；此前写「phone 编辑」不做，现在连 phone 的只读列表也删了（D3，与浏览器 spec 同口径）。
- **tldraw 嵌入**——商业许可（无 key 强制水印）+ 首个 JS/React 依赖 + 双状态源，已否决。
- **工具面 `delete` action**——见 §5。
- **`canvas.delete` 的 org-admin override**——见 §4。
- **选区 sidecar**——见 §1 代码地图。
- **deck `frame_ids` 的分数索引**——小列表整写。
- **与 `artifact_caps` 共表**——见 §1。
- **SVG `<marker>` 箭头**——计算 polygon 与导出共用同一数学，见 §6。
- **`reconcile` 用 `actor` 判回声**——同用户两标签页共享 actor，见 §3。
- **`/canvas/:id` 深链路由**——「我在看哪张画布」是每设备 UI 偏好（与相机同步同一条判据），picker 常驻之后换画布是一次点击；加一条路由要给 `open_canvas` 找第二个真源。2026-09-12 起画布**根本没有路由**（`/canvas` 回落 `Chat`），这条从「不加」变成「不复活」。
- **服务端画布搜索**——库是几十行量级，客户端纯函数过滤够用，服务端一份就是「什么匹配」的第二个答案。
- **标题闸进工具 `DESCRIPTION`**——见 §2。
- **全面类型化 `rpc_call` 的错误**——冲突分支已按码（§3，2026-08-17），但把 150+ 处 `String` 消费者整体迁到 `RpcFailure` 不做：投影面（`message` 单点派生）已保证字节不漂，整体迁移的收益只剩类型美观，代价是 `admin_refusal` 分类器全链重扫。

**2026-09-12 轮新增（spec §5，防重提）**：

- **tween 动画**（位移 / 旋转 / 缩放）——reveal 两阶段已覆盖「白板手绘动画」；GSAP 词汇留 v2。届时须进闸的不变量：**一个属性只有一个驱动者**，`Reveal` 与 tween 互斥。
- **rough.js / 任何 JS 依赖**——手绘是纯算法移植（`sketch.rs`），tldraw 嵌入已否决在先。
- **间隙吸附链、旋转吸附、距离标签**——点对点对齐 v1。
- **服务端布局引擎**（archify 的 workflow 求解器）与 **相对锚定放置 action**——布局是模型的推理，不是 core 的确定性代码（R7）。
- **`Path` 的 `A`（椭圆弧）命令**——弯曲箭头以三次链表达，解析器子集 `M L H V Q C Z` 有列举测试 + 未知命令拒绝。
- **手绘风格画廊进契约 / DESCRIPTION**（D10）——prompt 知识归 skill。
- **独立 tab / `PanelMode::Canvas` / phone 画布 / `/canvas` 路由**——已删，理由 D0/D3。
- **全屏独立编辑器**——D0「以后再解决」；resizer 最宽 80vw。⚠️ 2026-09-13 订正：此前写「`present.rs` 的全屏播放仍在」——入右栏之后它从没全屏过（`fixed` 被右栏的 backdrop-filter 收成 pane 大小，而 fit 还按窗口算），现在舞台明写为编辑器表面并自己测量（§6）。全屏**播放**与全屏编辑器一样留在「以后」。

**本轮让什么变难了（spec §6，记账不粉饰）**：画布只能在 Chat 路由下打开、没有全屏编辑器**也没有全屏播放**（舞台是右栏体，2026-09-13 起如实测量而不是假装盖住窗口）；手机端失去画布；`Shape` 的新字段对**旧版纯壳 Panel** 是**硬解析失败**而非降级（`serde(default)` 只保证新代码读旧文档，旧代码遇到 `"type":"path"` 是未知 tag ⇒ 解析错误——同 tag 发版可接受，LAN 纯壳需同步升级）；Geo rect 失去 `rx=4` 圆角（几何单源化的代价）。

## 9. QA 入口

- **单测**：契约 `cargo test -p aleph-protocol`（新枚举 wire 拼写 / `parse_path_d` 正负例 / 上限 / 旧文档等价）；core `cargo test -p alephcore --lib canvas`（store/assets/selection/validate + handlers + tool + caps + route）；Panel `cargo test -p aleph-panel --lib canvas`（纯函数全家 + 源码 census）+ `--lib layout`（右栏体 / 自动弹开决策表 / clamp）。
- **集成**：`cargo test -p alephcore --features test-helpers --test canvas_wire`——三条：全链 wire 键集对拍（`the_wire_chain_round_trips_every_canvas_response_through_the_contract`，2026-09-12 起**逐形状**键集相等，一次真 apply 把 path / 弯曲双头箭头 / reveal / timeline 全送上 wire）、AI 模板工具名对真工具表求解（**读 `views/canvas/mod.rs::CANVAS_TOOL` 的字面量**——改 Panel 那个常量或模板而不跑这条，它在 `--lib` 里是看不见的，见 FEATURE_LOCATOR 附录 D.10.25）、事件可见性三角色端到端。
- **真机**：`./qa/canvas/run.sh`——隔离 `HOME`+`ALEPH_HOME`、mock provider（api_key 内联 config 不碰 vault，**request_log oracle 无条件接线**到 `$QA_ROOT/request_log.jsonl`）、boot-and-wait 形态（驱动手是浏览器 + chrome-devtools-mcp，或 Playwright 驱动无头系统 Chrome——配方在 README 顶部，脚本不在仓库），打印十项清单（持久化/双标签页广播/冲突恢复/工具面+事件面/AI 图片框/标注重生成/Slides/member 可见性/PNG 导出/**右栏体 + picker + 自动弹开 + resizer + 绘图基础设施**），**每条带效果断言**（1–9 于 2026-08-17 全部真机 PASS；第 10 项的**左栏画廊形态**同日真机 PASS——那批断言里「行不重挂 / 搜索 / 两面重命名 / 冷加载三态」对 picker 形态仍成立，宿主换了断言没换）；items 4–6 的 mock 驱动配方（`tool_spec` 固定工具调用 + 两阶段拿 id）在 `qa/canvas/README.md`。前置：`just wasm`（debug server 从磁盘读 dist，空 dist 每项都为错误的理由「失败」，脚本拒绝启动）。
- ✅ **2026-09-12 轮的真机边界，2026-09-13 关闭**：浏览器半边当日在 Linux 开发机首次跑通（wasm32 target + wasm-bindgen 0.2.122 + binaryen 130 + `just wasm`；Playwright 驱动无头系统 Chrome 151，三个隔离的 `run.sh` 夹具，每个脚本新建浏览器上下文、零 page error）——README「Item 10」29 条断言：首轮 **27 PASS / 2 FAIL** + 清单外 2 处缺陷，四处当日修复并对 `cmp` 逐字节相同的重建 dist 重验全 PASS：① 头部标题改名 Escape 提交 / Enter 双发（`end_rename` 共享终局闸，§6）；② 暂停冻不住 draw-on 轮廓（`--rv-play-state` 长手，§6）；③ picker 点击捕获层只盖右栏（window `pointerdown`；重验又抓到关闭先于 blur 释放信号的整页 panic，`try_run` / `try_get_untracked`，§6）；④ 演示舞台 `fixed` 却按窗口 fit（`absolute` + `ResizeObserver`，§6）。此前列的「单测够不到」五样全部有了真机答案：pointer capture 让拖动活过手柄（含指针出窗到 x=-50）；`pathLength="1"` draw-on 按预期归一化（dashoffset 1→0 与两阶段时序相符）；参考线任意 zoom 下 `stroke-width="1"` + `vector-effect`；`<input type="color">` 的每个 `input` 值过闸上 wire；两个 wasm 实例的手绘 `d` 逐字节 `===`（移动后仍相同）。全文 FEATURE_LOCATOR §6.10「2026-09-13」块 + 附录 D.7.34。
- ⚠️ **已知未修（2026-09-13 真机留下的 follow-up）**：resizer 手柄上一次无位移的点击也写一次宽度（`workspace_panel.rs` pointer-up 无条件 `set_width`，dblclick 复位前先写两次）；存下的宽度只在拖动产生时经 `clamp_width`——重载按原值发布（`layout.rs::read_persisted_workspace_width` 的注释说「发布者会对着实时视口 clamp」，而发布 Effect 只是原样 `set_property`，源码级读到的另一句谎）、窗口缩小也不重 clamp（1280 px 存值在 1200 px 窗口上 `aside x=-80`）；`WorkspaceBody` 不持久化（每次重载落在 Artifacts）；重载不恢复上一会话，「Replay never reveals」的重载路径只能以重载后重选会话驱动；mock 在会话首条消息上的 turn 1 被服务端的规划旁路调用吃掉（`mock_anthropic.py` 模块 doc 已改口）；`Playback::Idle.restarted()` 恒出 epoch 1，UI 的「再播一次」实际靠播完落回 Idle 时移除 `<style>` + 根类实现，§6「重启靠 epoch」描述的是没有 UI 调用者的 `Playing→restarted` 臂（效果断言成立，机制描述待订）。
- **真冲突窗仪器**：`qa/canvas/latency_proxy.py`——上行 +N ms、下行直通的 TCP 代理；MCP 串行时序在 loopback 上永远输不掉乐观锁竞速（<100ms 帧传播），代理把窗口造在真 wire 上，并在 `-32031` 拒绝帧过下行时打印 `CONFLICT FRAME SEEN` 作正向 oracle。配两侧页内绝对时钟编排（跨 tab 的 MCP 往返延迟不可控，实测一次 21s——定时自拖是唯一可靠编排）。下行直通同时钉住「in-flight batch 不被 send 之后到达的广播 rebase」。
- **标题闸 wire 探针**：`qa/canvas/title_gate_probe.py`——浏览器**够不到**控制字符那条臂：`<input type="text">` 的 DOM 值净化算法直接剥掉 CR/LF，所以人在重命名框里永远提交不出换行（真机第一轮正是这么"失败"的：它把画布改名成了 `onetwo`）。那条臂是为另外两个写者（`canvas` 工具 / 任意裸 JSON-RPC 客户端）存在的，探针在真 wire 上对两个写者各跑一遍，并钉住「被拒的批次连 revision 都不烧」。12 条断言，2026-08-17 全 PASS。
- **member 场景播种器**：`qa/canvas/member_seed.py`——loopback 一发建齐 member 用户/房间名册/私有+房间双画布/bootstrap ticket 并打印 LAN member URL；浏览器半边照 README item 8 断言（含 no-oracle 同形断言）。⚠️ loopback 出示 member ticket 仍回 `operator`（信任模型），member 半边必须从 LAN IP 连。
