# Aleph Raw 与 Note Markdown 设计 / Aleph Raw and Note Markdown Design

2026-11-30 · `refactor/memory-markdown-wiki`

## 目标与边界 / Goals and boundaries

Aleph 要能持续读写可编辑的 Markdown 记忆，也要让 SQLite 时代留下的 Raw 在升级后仍可按原身份检索和处理。生产 Raw 正文已经由 `MarkdownSessionStore` 承载。`metadata.db` 中的 `raw_memory_index` 管理正文位置、身份和处理状态，纠正序列及围栏也由此库持久化。Note 正文供人编辑，事实、Wikilink、来源标记和向量索引由现有 Core 链路派生。此次变更沿用这些权威边界。 [生产入口](../../../src/bin/aleph-server/commands/start/mod.rs) · [生产模式](../../../src/memory/store/sqlite/schema/session_ddl.rs) · [Note 写入入口](../../../src/memory/notes/indexer.rs)

The upgrade must preserve legacy Raw identity and work state, and edits must preserve the Markdown body while refreshing existing Note projections. Raw bodies live in Markdown. The production database remains authoritative for the file mapping, processing state and correction fences. The existing Core store and Note indexer own these writes.

## 方案选择及参考 / Approach and reference projects

| 方案 / Approach | 代价与适用边界 / Trade-off |
| --- | --- |
| **A · 显式离线导入 / Explicit offline import**（已选 / Selected） | 扩展 `aleph-migrate`，复用生产 Raw 写入。运维人员停服后执行一次，能独立核验输入、冲突和结果。现有用户需要一个显式升级步骤。 / An operator runs a dedicated command during downtime. Import results remain independently auditable. |
| B · 首启自动迁移 / Startup migration | 同样复用生产存储，服务负责识别旧库、协调进程互斥及恢复。升级指令更少，恢复和迁移耗时进入服务启动路径。 / Simpler operator workflow with additional startup coupling, locking and recovery. |

- OpenWiki 的结构校验和发布前核验映射到 `KnowledgeNote` 与 `NoteIndexer`。Wikilink 保留导航语义，证据继续用现有来源与关系契约表达。 / Validate structure before publication and keep navigational links distinct from existing evidence contracts. [OpenWiki](https://github.com/langchain-ai/openwiki)
- llm_wiki 的 Raw、派生 Wiki、维护流程三层映射到现有 Raw store、Note corpus 与 Dream 工作流。 / Keep source material, authored notes and maintenance workflow in their existing layers. [llm_wiki](https://github.com/nashsu/llm_wiki)
- SkillOpt 的小步修改和独立验证映射为有代表性的迁移与编辑回归用例。语义重写由现有模型与 Dream 校验流程决定。 / Gate bounded changes on independent compatibility cases, with semantic decisions still owned by the existing Dream workflow. [SkillOpt](https://github.com/microsoft/SkillOpt) · [论文 / Paper](https://arxiv.org/html/2605.23904v2)

## 一、保护会话索引命令 / Protect the session index command

`aleph-migrate index` 目前按旧会话迁移产物生成索引，默认发布到 `metadata.db`。生产同名文件同时持有 Raw 索引、纠正序列和围栏，且生产会话表的字段与 CLI 导出模式有差异。会话迁移的 `index` 与 `verify` 默认改用 Aleph home 下的独立 `migration-session-index.db`。自定义输出仍可用，任何 `metadata.db` 文件名保留给生产存储。以原子、不覆盖目标的方式发布已完成的索引，遇到已存在的文件则报错并保留原件。重复构建可以提供另一个输出位置。继续接受已有 `--rebuild-fts` 选项，删除创建空库之后清空 FTS 的冗余分支。 [当前生成逻辑](../../../src/bin/aleph-migrate/index.rs) · [CLI 默认路径](../../../src/bin/aleph-migrate/main.rs)

`index` and `verify` use a separate session-migration artifact. Reserve `metadata.db` for production, and publish completed artifacts with no-clobber semantics, also for explicit outputs. Keep the existing FTS flag accepted for CLI compatibility. The artifact verifies legacy session export and remains separate from Raw migration and the production event ledger.

## 二、逐条导入旧 Raw / Import legacy Raw records

新增 `aleph-migrate import-raw`，输入沿用旧数据库路径约定，目标沿用服务的 Aleph home 解析，二者可显式指定。以只读模式打开旧 SQLite，检查 `raw_memories` 表和必需列，再打开目标存储。支持含 `source_detail` 和早期无此列两种表形状。从一致的源快照按 `created_at`、旧插入顺序读取，内存只持有有界批次。保留 `id`、`content`、`agent_id`、可空 `session_id`、`path`、`attachment_text`、`is_processed`、`created_at`，以及旧读取器暴露的来源语义。已知来源复用 `RawMemorySource::from_persisted`，沿用历史默认值和对未建模 JSON 字段的处理。未知来源 token 按行报错。`NULL` 处理状态按未处理解释，非零整数沿用历史布尔解释。 [现有旧库导出](../../../src/bin/aleph-migrate/export.rs) · [Raw 契约](../../../src/memory/store/raw_memory.rs)

Open the legacy database read-only, recognize both table variants, and consume a consistent snapshot in bounded batches. Preserve identity, partition, nullable session and path, body, attachment text, timestamp and work state. Decode known sources with the historical Rust reader, including its defaults and treatment of extra JSON keys. Equivalence compares the decoded source. Report unknown source tokens as row failures.

逐条复用生产插入事务。按 ID 找到目标记录时，先核对 SQLite 索引与 Markdown 的重复字段，再与源记录对账。目标状态从 pending 推进为 processed 时视为已导入。旧记录已处理而目标仍 pending、相同 ID 的异文、同分区同路径的不同 ID、索引与正文不一致或正文损坏时报告冲突。跨分区同路径独立。遇到首个错误即停止，保留已提交的前缀，通过记录 ID、失败原因与计数报告进度，正文留在存储内。修复后使用同一份源快照重跑，已导入的记录保留原有序号与已消费状态，随后继续导入剩余记录。该顺序约束覆盖此导入的成功前缀及续跑，目标原有事件沿用原有顺序。 [写事务](../../../src/memory/store/markdown/raw_memory.rs) · [纠正序列](../../../src/memory/store/sqlite/schema/session_ddl.rs)

Each row commits through the production insert path. Verify agreement between duplicated SQLite and Markdown metadata before comparing the record with the source. Matching rows are idempotent, including work that has advanced to processed. The first failure stops the import with record context and progress counts. Already committed rows form a retryable prefix. Resume with the same source snapshot to preserve relative import order and destination sequences between runs.

**纠正的历史消费状态 / Historical correction consumption.** 在同一只读快照内读取旧库 `compression_metadata` 的分区级 `feedback_distill` 时间水位，复用现有 Dream 水位键和解释规则。缺失的记录或早期无元数据表时沿用历史起点 `0`，损坏的水位作为该分区纠正行的导入错误报告。按现有纠正路径前缀识别 feed 成员。`created_at <= 水位` 的纠正以历史已蒸馏状态导入，其余进入待蒸馏序列。Raw 的 `is_processed` 是压缩状态，独立保留。新建序号时与该行的历史状态一并提交，线上产生的序号继续按现有围栏处理。现有 feed 与状态列表共用同一判据，先尊重已提交的目标游标，再按导入标记或线上围栏判定。导入流程沿用目标已有围栏和游标，不改写这两项状态。 [旧水位存储](../../../src/memory/store/sqlite/dream_kv.rs) · [当前 feed 与状态列表](../../../src/memory/store/markdown/raw_memory.rs) · [Dream 激活](../../../src/memory/dreaming/stages/feedback_run.rs)

Read the historical per-partition `feedback_distill` timestamp in the same source snapshot. Use the historical starting value of `0` when it is absent and report malformed values. Capture whether each correction was already distilled atomically with its new sequence. Compression state stays independent. Selection and status use the same rule, combining the destination cursor with the history carried by an imported row or the existing fence for live rows. This preserves eligibility before and after activation without resetting the destination cursor.

## 三、统一 Markdown 边界与现有 Note 发布链路 / Share document framing and use the existing Note write pipeline

- **Raw / Note 解析。** 共用一个借用文本的 front matter 分帧实现，识别独立的 `---` 行、LF、CRLF 和文件起始 UTF-8 BOM。允许已有 Note 读取器支持的开头空白行及分隔行尾空白。关闭行可由文件末尾结束，此时正文为空。其余情况把关闭行换行符之后的字节完整交给正文。Raw 与 Note 分别保有各自的类型化字段和错误上下文。 / Share the borrowing LF/CRLF framing parser with BOM and legacy Note whitespace support. Keep typed metadata and diagnostics specific to each layer. The body starts after the closing delimiter's line ending. A closing delimiter at EOF has an empty body. [Raw 文档读取](../../../src/memory/store/markdown/raw_memory.rs) · [Note 解析](../../../src/memory/notes/note/parsing.rs)
- **Wiki 正文和 YAML。** 对已解析或显式替换的 Note 正文，序列化隔离头部与正文且保留正文原样，无结尾换行的内容仍保持原样。保留未知 YAML 字符串键及其值的语义，继续兼容现有 Wiki 字段、日期和关系。使用现有序列化能力处理容易歧义的标量，替换覆盖不到控制字符、多行和 YAML 特殊值的手写规则。原文编辑入口保留提交的完整字节。 / Typed re-rendering preserves the body and round-trips unknown string-keyed YAML values. Verbatim edits retain the full submitted document. [Note 类型与渲染](../../../src/memory/notes/note/mod.rs) · [YAML 辅助函数](../../../src/memory/notes/note/helpers.rs)
- **事实和证据。** `from_markdown` 与 `set_body` 共用一次结构遍历提取事实及其来源，沿用已支持的顶层无序列表语义和来源标记格式。代码块的示例列表留在正文中。Wikilink 的导航规则交给现有解析器。 / Derive facts and their provenance from the same Markdown structure walk, keeping existing top-level bullet and marker conventions. The existing Wikilink parser continues to define navigational links. [事实与来源提取](../../../src/memory/notes/note/parsing.rs)
- **写前校验。** 产出的 Note 与 Panel 提交的全文都在覆盖前解析，复用解析结果同步索引、反向链接和向量。持久化后的副作用或索引同步错误沿用既有处理与恢复策略。核对现有 checked、Dream 和重建入口的解析行为，保留已验证的恢复契约。 / Parse before the atomic file write and reuse the parsed note for the existing projections. Audit checked, Dream and rebuild paths against the contract and preserve their recovery semantics. [NoteIndexer](../../../src/memory/notes/indexer.rs) · [Checked 发布](../../../src/memory/notes/indexer/checked.rs)
- **Raw 搜索。** 在按路径的正文检索中，单条文件损坏须产生带 Raw ID 的诊断，搜索继续查找同一分区的有效结果。按 ID、待处理队列、仪表盘分页与计数保留显式错误语义，避免吞掉待处理工作或拆散分页契约。 / A damaged candidate in path-based recall is logged and skipped. Direct lookups, the pending queue and the dashboard retain explicit failure semantics. [Raw 查询](../../../src/memory/store/markdown/raw_memory.rs)

## 四、验收与清理 / Acceptance and cleanup

| 验收 / Acceptance | 可观察结果 / Observable result |
| --- | --- |
| 旧库迁移与安全重跑 / Historical import and retry | 带会话、无会话、处理前后、附件与来源细节、旧表变体、同路径跨分区、冲突与纠正 feed 均经生产查询验证。执行首错停止和恢复，验证前缀顺序与已提交目标不变。分别在已有围栏与未激活的目标中比对已蒸馏与待蒸馏分类，并验证压缩状态独立。 / Exercise both source schemas through production reads. Verify first-error resume, source prefix ordering and preserved destination rows. Check imported correction eligibility with and without a pre-existing fence, through both selection and status. |
| 会话索引命令 / Session index command | 正常 `index` 和 `verify` 的默认值相配。显式目标和预存文件不能覆盖生产 `metadata.db`。先录入 Raw 状态与围栏，再执行命令并重开生产存储验证。 / Run the paired CLI with a populated production store and reopen the store to prove that Raw state and fences survive. |
| Note 编辑与重建 / Note editing and rebuild | 包含 YAML 特殊字符串、未知键、CRLF、BOM、围栏示例、事实与来源的样本往返。通过 Panel 对应的写入路径验证拒绝非法编辑时原文和索引仍可读取，有效编辑后图谱可见并与重建一致。 / Round-trip historical and edited notes and verify the normal Panel write and rebuild paths. |
| 搜索与工作队列 / Search and work queue | 缺失或损坏的候选不遮住同分区的真实匹配。待处理记录的损坏依旧可见。 / Check path recall and pending reads against the same damaged fixture. |

清理两个独立的分帧实现、重复的事实与来源扫描，以及会话索引的空表清理分支。按实现结果校对 `FEATURE_LOCATOR.md`、`MEMORY_SYSTEM.md` 和 Raw、Note 专册，明确 Markdown 和 SQLite 的恢复边界。独立审阅后在工作树分支提交。跨平台文件发布和项目真实记忆 QA 的执行范围在结果中据实记录。 / Remove superseded parsing and indexing code, reconcile the reference documents with implementation, and use independent review before the branch commit. Record the validation actually run.

本设计限定在 Core 现有 Raw 与 Note 存储、现有运行时接口和离线迁移命令。生产数据库的备份应与 Raw 正文配套。更广泛的 Raw 索引重建及孤儿回收、会话事件导入和语义优化器具有各自的恢复与授权边界，适合独立设计。 / This work stays within the existing memory storage, runtime entry points and offline CLI. Back up production metadata together with Raw content. Index reconstruction, orphan reclamation, event import and semantic optimization need independent designs.
