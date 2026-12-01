# Aleph Raw and Note Markdown Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Complete the Raw SQLite-to-Markdown migration and preserve editable Wiki Notes through read, edit and rebuild. / 完成 Raw 迁移闭环，使可编辑 Wiki Note 在读写及重建时保留内容。

**Architecture** — Use the production Markdown store and correction ledger for explicit offline import. Give session migration its own artifact. Share document framing while preserving typed Raw and Note metadata, and parse Note edits before publishing through the current indexer. / 复用 Core 生产存储、纠正账本和 Note 索引器，离线迁入旧 Raw，独立发布会话索引。

**Tech Stack** — Rust, Tokio, rusqlite, `tempfile`, `yaml_serde` via `crate::yaml`, existing `pulldown-cmark`, Clap.

**Spec** — [Approved design](../specs/2026-11-30-memory-markdown-wiki-design.md) (`61ae5bcba`).

## Global Constraints / 全局约束

- Work on `refactor/memory-markdown-wiki` and its isolated child worktrees. Parent owns integration. / 在隔离分支实施，父 agent 验收与集成。
- Keep Core as the authority and use the existing runtime and Capability contracts. Migration is an offline operator command with a read-only SQLite source. / 复用现有 Core 契约，离线迁移源库只读。
- Independently verify each slice before integration. Share the existing build cache where safe and serialize full workspace Cargo checks. / 分项验收，集成后统一运行工作区构建验证。
- Use independent review where useful and true parallelism for separate write sets. / 独立写入区域并行，关键契约和集成独立审阅。

## Review Focus / 审阅重点

1. Raw retry after a conflict and subsequent processing preserves the existing record, new sequence order, and immutable source fields. Task 2.
2. Original compressed state and historical Dream watermark can disagree. Both remain observable for targets with or without activation. Task 2.
3. Explicit session index output points at an existing production database, including an alternate filename via a filesystem alias. Original bytes survive. Task 1.
4. Note full text contains CRLF, legacy EOF delimiter, BOM, fenced examples or YAML control characters. Index projections remain derived and text survives. Tasks 3 and 4.
5. A parse-invalid editor submission and a broken Raw file exercise separate failure paths. Original Note and its index survive, recall finds good Raw, and the queue still reports corruption. Tasks 2 and 4.

---

### Task 1 — Separate the session migration artifact / 隔离会话索引

**Files** — `src/bin/aleph-migrate/{main,index}.rs`, existing CLI tests there.

**Interfaces** — Preserve `run_index(sessions_dir: PathBuf, output_db: PathBuf, rebuild_fts: bool) -> anyhow::Result<()>`. Replace `default_metadata_db() -> PathBuf` with `default_session_index_db() -> PathBuf`, used by `Commands::Index` and `Commands::Verify`. Keep CLI options accepted.

- [x] Add `index_preserves_existing_output` and `index_reserves_production_basename`. Build a minimal legacy source and its transformed session fixture. Preseed and close a production Markdown store with processed Raw and a correction fence, exercise existing output directly and through an alias, and compare Raw and fence after reopening. Assert both CLI defaults resolve to `migration-session-index.db` and can index and verify the successful artifact.
- [x] Run `cargo test -p alephcore --bin aleph-migrate`. The baseline review established that the paired defaults used `metadata.db` and the staged file was renamed over the destination.
- [x] Keep the session artifact schema and switch `run_index` to a unique same-directory stage that is closed before atomically publishing without clobbering. Reserve the basename `metadata.db` case-insensitively and preserve any existing output. Remove the meaningless clear of the newly created FTS table and refresh the migration examples and help.
- [x] Rerun the CLI test command. Check tracked whitespace and commit the verified slice as `fix(migrate): protect production metadata from session indexing`.

### Task 2 — Connect historical Raw to the production store / 接通历史 Raw

**Files** — Add `src/bin/aleph-migrate/import_raw.rs`. Modify `src/memory/store/markdown/{raw_memory,raw_memory_tests}.rs`, `src/memory/store/sqlite/{dream_kv.rs,schema/session_ddl.rs}` and any required declarations. The parent wires `src/bin/aleph-migrate/main.rs` after Tasks 1 and 2 converge.

**Interfaces** — `pub async fn MarkdownSessionStore::import_legacy_raw(&self, raw: &RawMemory, legacy_distilled: Option<bool>) -> Result<bool, AlephError>` returns `true` for inserted and `false` for an equivalent target. `None` means a non-correction. `Some(false/true)` is the historical pending/distilled decision for a correction. The CLI module exposes `pub(super) fn run_import_raw(source_db: PathBuf, aleph_home: PathBuf) -> anyhow::Result<()>`. Reuse the historical Dream key and watermark reader through a narrow function accepting `&rusqlite::Connection`, consumer and partition. `raw_correction_sequence.legacy_distilled` is nullable, with `NULL` preserving ordinary live semantics. Parent adds `ImportRaw { db: Option<PathBuf>, aleph_home: Option<PathBuf> }`, `--db`, `--aleph-home` and existing path expansion.

- [x] Write `legacy_raw_import_resumes_at_first_conflict`, `legacy_raw_import_keeps_source_correction_status`, and `correction_upgrade_preserves_existing_sequence_and_fence`. Fixtures cover both historical schemas, unknown source token, nullable session, source detail and attachment text, two partitions with identical paths, duplicate and divergent IDs, index/body disagreement, and a malformed watermark. Assert order by source `created_at, rowid`, kept ID and processing state, committed prefix after failure, and a repeat run with zero added rows. Use real Raw queries for all destination assertions. Check consumed and pending correction eligibility through both correction APIs with activation before and after import. Reopen an existing sequence/fence fixture and verify live behavior.
- [x] Write `path_search_skips_damage_pending_read_reports_it`: put a broken newer candidate before a working one in the same partition, query only the older row's body, then verify a pending batch and direct read report the broken row.
- [x] Run `cargo test -p alephcore --bin aleph-migrate import_raw` and `cargo test -p alephcore --lib memory::store::markdown`. The historical schema and the original read paths were checked against the regression fixtures.
- [x] Open the old source through `open_sqlite_readonly`, validate required columns, and query the optional historical fields from a consistent read transaction. Iterate in stable order with bounded memory. Decode recognized source tokens via `RawMemorySource::from_persisted`. For correction paths, read `feedback_distill` in the source snapshot and compare `created_at <= watermark`, using `0` for absent state. Abort on the first row error and print counts/identifier without document content. Run against the resolved Aleph home while the service is stopped.
- [x] Extend the existing Raw insertion transaction to verify equivalence and record historical correction consumption in the same transaction as publication. Keep the existing live insert and ignore semantics, avoid a second write path, and validate the index's duplicated fields as well as the parsed body. Add nullable `legacy_distilled` to installed correction tables with an idempotent upgrade, and honor it in the shared pending predicate used by both feed views. Only path-based recall continues past unreadable documents, with diagnostics.
- [x] Parent wires the CLI command and runs the Task 2 tests plus `cargo test -p alephcore --bin aleph-migrate`. Verify `--help` and full CLI execution on a temporary production layout. Commit as `feat(migrate): import historical raw memories through production storage`.

### Task 3 — Share Markdown framing / 统一 Markdown 分帧

**Files** — Add `src/memory/markdown_frontmatter.rs`. Modify `src/memory/mod.rs` and the parent-owned framing hunks of `src/memory/store/markdown/raw_memory.rs`. Task 4 owns the Note caller.

**Interfaces** — `pub(super) fn split_frontmatter(document: &str) -> Result<(&str, &str), FrontmatterFenceError>` exposed in `crate::memory::markdown_frontmatter`, with `FrontmatterFenceError::{MissingOpening, MissingClosing}`. The slices are the YAML region and the exact body. Callers provide contextual errors. Rust parent/child visibility may be widened to `pub(crate)` if needed by existing module boundaries.

- [x] Write `frontmatter_delimiters_preserve_exact_body` with LF, CRLF, BOM, whitespace-only preamble, delimiter trailing spaces, embedded YAML `---`, and no end-of-file newline. Assert exact body bytes. Also test `---` followed by nonwhitespace on the opening line and an indented YAML line containing `---`.
- [x] Verify the fixtures and add the shared borrowing parser. Allow a closing whole line at EOF as an empty body. Have Raw use the shared parser after Task 2 integration. The writer continues emitting typed metadata and original body.
- [x] Run `cargo test -p alephcore --lib memory::markdown_frontmatter` and `cargo test -p alephcore --lib memory::store::markdown`. Framing was committed separately as `d8e9f7cec` so both storage lanes could share it.

### Task 4 — Preserve Wiki Note content and check edits before publication / 保留 Wiki 正文并在发布前校验

**Files** — `src/memory/notes/note/{mod,parsing,helpers,tests}.rs`, `src/memory/notes/{indexer.rs,indexer/tests.rs}`, existing gateway graph tests as needed for the normal entry point.

**Interfaces** — Use Task 3's `crate::memory::markdown_frontmatter::split_frontmatter` inside the existing typed Note parser. Introduce `extract_facts_and_provenance(body: &str) -> (Vec<String>, Vec<FactProvenance>)`. Keep public `KnowledgeNote::from_markdown`, `KnowledgeNote::to_markdown`, `KnowledgeNote::set_body`, and `NoteIndexer::{write_note, write_note_raw}` signatures. The post-write helper receives the parsed `KnowledgeNote` plus the existing byte input for side effects.

- [x] Add `markdown_roundtrip_preserves_verbatim_body_and_yaml_values`, `fenced_examples_do_not_add_facts_or_provenance`, and `invalid_full_edit_preserves_existing_note_and_index`. Assert exact body with blank lines, trailing whitespace and EOF; semantic YAML round-trip for quote/control/multiline values and unknown keys; existing facts and provenance association; then assert invalid Panel submission preserves indexed facts and original bytes, valid submission changes index/graph, and rebuild agrees. Check code fences nested near supported top-level bullets and preserve explicit append behavior.
- [x] Run `cargo test -p alephcore --lib memory::notes` and focused `cargo test -p alephcore --lib gateway::handlers::graph`. Baseline source review identified lossy framing and write-before-parse behavior.
- [x] Use the shared framer and existing YAML/JSON escaping facilities to preserve Wiki scalar semantics. Keep exact authored body on typed re-render and raw writes. Reuse a single Markdown list/provenance extraction in `from_markdown` and `set_body`. Preserve existing Wikilink rules. Parse and prepare supersession before publishing full writes, then sync through the existing indexer and side effects. Review checked, Dream and rebuild entry points and retain the existing fault recovery contract. Delete obsolete helpers and stale comments.
- [x] Rerun Note and graph tests, check formatting, and commit Note changes as `fix(memory): preserve wiki Markdown and validate edits before publication` (`6c3445313`).

### Task 5 — Reconcile reference docs, verify and review / 校对文档、整体验收

**Files** — `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/MEMORY_SYSTEM.md`, `docs/reference/memory/{RAW_MEMORY,NOTES}.md`.

- [x] Describe the actual paths and authority split, operator CLI and retry contract, source and destination backups, shared file framing and Note write behavior. Verify the source links and document both the legacy session artifact and the production Raw import.
- [x] Run `cargo fmt --all -- --check`, `cargo test -p alephcore --bin aleph-migrate`, `cargo test -p alephcore --lib memory::`, `cargo test -p alephcore --lib gateway::handlers::graph`, `cargo clippy -p alephcore --lib --bin aleph-migrate -- -D warnings` and `git diff --check 2dc7e1428`. Run the project memory QA with an isolated home if the live rig's prerequisites are available, and record what was exercised.
- [x] Obtain independent reviews of the migration and Note paths. Resolve findings and rerun the relevant checks. Verify branch status and commit the reference changes as `docs(memory): reconcile raw migration and wiki contracts`.

#### Verification / 验证记录

- Final integration passed 1,626 memory tests, 31 Graph tests, eight migration unit tests, and one migration subprocess test. Five memory tests were ignored by the suite. / 最终集成通过 1,626 项记忆测试、31 项 Graph 测试、8 项迁移单测和 1 项 CLI 进程测试。记忆套件有 5 项标记为忽略。
- A real `aleph-migrate import-raw` run imported three historical rows and found all three on rerun. The source database bytes, CRLF body, processing state and historical correction state were verified. / 实际 CLI 首次导入 3 条旧记录，重跑确认 3 条已存在，校验了源库字节、CRLF 正文、处理状态及历史纠正状态。
- Isolated macOS Gateway QA seeded 1,040 Notes and verified list and stats results, correction and curated reads, and Note creation and append. An invalid append preserved the file. Consecutive link appends merged the real footer and preserved the authored `Related:` paragraph. / 在隔离的 macOS Gateway 通过样例数据验证列表、计数、纠正与精选读取，以及 Note 创建和追加。无效追加保留原文件，连续追加链接合并独立页脚并保留原文段落。
- All 23 changed Rust files passed targeted rustfmt, and the branch passed `git diff --check`. Workspace rustfmt reported existing formatting differences. Standard Clippy passed with 28 existing warnings, which block the strict zero-warning gate. / 23 个改动的 Rust 文件通过定向格式检查，分支通过 `git diff --check`。工作区格式检查报告既有差异。普通 Clippy 通过，28 条既有警告仍会触发严格门禁。
