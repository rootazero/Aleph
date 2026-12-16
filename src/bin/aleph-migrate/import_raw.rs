use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use alephcore::memory::store::markdown::MarkdownSessionStore;
use alephcore::memory::store::raw_memory::{is_correction_path, RawMemory, RawMemorySource};
use alephcore::memory::store::sqlite::dream_kv::read_dream_watermark;
use alephcore::utils::sqlite_open::open_sqlite_readonly;
use anyhow::{bail, Context, Result};
use rusqlite::{Connection, Row};

pub(super) fn run_import_raw(source_db: PathBuf, aleph_home: PathBuf) -> Result<()> {
    let (inserted, equivalent) = import_raw(&source_db, &aleph_home)?;
    println!("{}", progress(inserted, equivalent));
    Ok(())
}

fn import_raw(source_db: &Path, aleph_home: &Path) -> Result<(usize, usize)> {
    reject_source_alias(source_db, &aleph_home.join("metadata.db"))?;
    let mut source = open_sqlite_readonly(source_db)
        .with_context(|| format!("open legacy database {} read-only", source_db.display()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let snapshot = source.transaction()?;
    let query = source_query(&snapshot)?;
    let has_watermarks: bool = snapshot.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'compression_metadata')",
        [],
        |row| row.get(0),
    )?;
    let mut statement = snapshot.prepare(&query)?;
    let mut rows = statement.query([])?;
    let target = runtime.block_on(MarkdownSessionStore::new(aleph_home))?;
    let mut inserted = 0;
    let mut equivalent = 0;
    while let Some(row) = rows
        .next()
        .with_context(|| progress(inserted, equivalent))?
    {
        let id: String = row.get(0).with_context(|| progress(inserted, equivalent))?;
        let result = (|| {
            let raw = decode_raw(row, &id)?;
            let distilled = if raw.path.as_deref().is_some_and(is_correction_path) {
                let watermark = if has_watermarks {
                    read_dream_watermark(&snapshot, "feedback_distill", &raw.agent_id)?.unwrap_or(0)
                } else {
                    0
                };
                Some(raw.created_at <= watermark)
            } else {
                None
            };
            Ok::<_, anyhow::Error>(runtime.block_on(target.import_legacy_raw(&raw, distilled))?)
        })()
        .with_context(|| format!("legacy Raw {id:?}: {}", progress(inserted, equivalent)))?;
        if result {
            inserted += 1;
        } else {
            equivalent += 1;
        }
    }
    Ok((inserted, equivalent))
}

fn reject_source_alias(source_db: &Path, target_db: &Path) -> Result<()> {
    match fs::metadata(target_db) {
        Ok(_) => {
            let same = same_file::is_same_file(source_db, target_db).with_context(|| {
                format!("compare legacy source and target {}", target_db.display())
            })?;
            if same {
                bail!(
                    "legacy database is the same file as the target {}",
                    target_db.display()
                );
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // A dangling alias can become valid when SQLite creates the database.
            if fs::symlink_metadata(target_db).is_ok() {
                bail!(
                    "target database path is a dangling link: {}",
                    target_db.display()
                );
            }
        }
        Err(error) => return Err(error).context("inspect target metadata database"),
    }
    Ok(())
}

fn progress(inserted: usize, equivalent: usize) -> String {
    format!("Raw import: {inserted} inserted, {equivalent} already present")
}

fn source_query(source: &Connection) -> Result<String> {
    let mut statement = source.prepare("PRAGMA table_info(raw_memories)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    for required in [
        "id",
        "content",
        "source",
        "agent_id",
        "session_id",
        "path",
        "attachment_text",
        "is_processed",
        "created_at",
    ] {
        if !columns.contains(required) {
            bail!("legacy raw_memories is missing required column {required}");
        }
    }
    let detail = if columns.contains("source_detail") {
        "source_detail"
    } else {
        "NULL"
    };
    Ok(format!(
        "SELECT id, content, source, agent_id, session_id, path, attachment_text, is_processed, created_at, {detail}
         FROM raw_memories ORDER BY created_at, rowid"
    ))
}

fn decode_raw(row: &Row<'_>, id: &str) -> Result<RawMemory> {
    let token: String = row.get(2)?;
    let detail: Option<String> = row.get(9)?;
    let source = RawMemorySource::from_persisted(&token, detail.as_deref());
    if source.as_str() != token {
        bail!("unknown legacy Raw source token {token:?}");
    }
    Ok(RawMemory {
        id: id.to_owned(),
        content: row.get(1)?,
        source,
        agent_id: row.get(3)?,
        session_id: row.get(4)?,
        path: row.get(5)?,
        attachment_text: row.get(6)?,
        source_keys: Vec::new(),
        source_spans: Vec::new(),
        is_processed: row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
        created_at: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alephcore::memory::store::raw_memory::{CorrectionStatusCursor, RawMemoryStore};

    fn fixture(path: &std::path::Path, include_detail: bool) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE raw_memories (
                id TEXT, content TEXT, source TEXT, agent_id TEXT, session_id TEXT,
                path TEXT, attachment_text TEXT, is_processed INTEGER, created_at INTEGER
            );",
        )
        .unwrap();
        if include_detail {
            db.execute_batch("ALTER TABLE raw_memories ADD COLUMN source_detail TEXT")
                .unwrap();
        }
        db
    }

    #[test]
    fn legacy_raw_rejects_destination_aliases_before_creating_layout() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        let target = home.join("metadata.db");
        let db = fixture(&target, false);
        db.execute_batch("PRAGMA journal_mode=WAL").unwrap();

        let hard_link = dir.path().join("hard-link.db");
        fs::hard_link(&target, &hard_link).unwrap();
        let mut sources = vec![target, hard_link];
        #[cfg(unix)]
        {
            let symlink = dir.path().join("symlink.db");
            std::os::unix::fs::symlink(&sources[0], &symlink).unwrap();
            sources.push(symlink);
        }
        for source in sources {
            let error = run_import_raw(source, home.clone()).unwrap_err();
            assert!(format!("{error:#}").contains("same file as the target"));
        }
        assert!(!home.join("raw").exists());
        let tables: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 1);
    }

    #[test]
    fn legacy_raw_import_resumes_at_first_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.db");
        let home = dir.path().join("home");
        let db = fixture(&source, true);
        db.execute_batch(r#"
            INSERT INTO raw_memories VALUES
                ('last','last body','transcript','main','s','last',NULL,0,3,NULL),
                ('z-first','original','delegation','main',NULL,'shared','attachment',NULL,1,'{"child_agent_id":"child","extra":true}'),
                ('a-second','other','transcript','other','s','shared',NULL,-2,1,NULL),
                ('z-first','original','delegation','main',NULL,'shared','attachment',0,1,'{"child_agent_id":"child"}'),
                ('z-first','divergent','delegation','main',NULL,'shared','attachment',0,2,'{"child_agent_id":"child"}'),
                ('path-conflict','conflict','transcript','main',NULL,'shared',NULL,0,2,NULL),
                ('unknown','private body','unknown-token','main',NULL,NULL,NULL,0,2,NULL);
        "#).unwrap();
        let run = || run_import_raw(source.clone(), home.clone());
        let error = format!("{:#}", run().unwrap_err());
        assert!(
            error.contains("z-first") && error.contains("2 inserted, 1 already present"),
            "{error}"
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let target = runtime.block_on(MarkdownSessionStore::new(&home)).unwrap();
        runtime.block_on(async {
            let first = target
                .find_by_path("shared", "main")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(first.id, "z-first");
            assert_eq!(first.content, "original");
            assert_eq!(first.session_id, None);
            assert_eq!(first.attachment_text.as_deref(), Some("attachment"));
            assert_eq!(
                first.source,
                RawMemorySource::Delegation {
                    child_agent_id: "child".into()
                }
            );
            assert!(!first.is_processed);
            assert!(
                target
                    .find_by_path("shared", "other")
                    .await
                    .unwrap()
                    .unwrap()
                    .is_processed
            );
            assert!(target.find_by_path("last", "main").await.unwrap().is_none());
            target.mark_raw_as_processed(&[first.id]).await.unwrap();
        });
        db.execute("DELETE FROM raw_memories WHERE content = 'divergent'", [])
            .unwrap();
        assert!(format!("{:#}", run().unwrap_err()).contains("path-conflict"));
        db.execute("DELETE FROM raw_memories WHERE id = 'path-conflict'", [])
            .unwrap();
        let error = format!("{:#}", run().unwrap_err());
        assert!(
            error.contains("unknown-token") && !error.contains("private body"),
            "{error}"
        );
        db.execute("DELETE FROM raw_memories WHERE id = 'unknown'", [])
            .unwrap();
        run().unwrap();
        assert_eq!(import_raw(&source, &home).unwrap(), (0, 4));
        runtime.block_on(async {
            assert!(
                target
                    .find_by_path("shared", "main")
                    .await
                    .unwrap()
                    .unwrap()
                    .is_processed
            );
            let pending = target
                .get_unprocessed_raw_memories("main", 10)
                .await
                .unwrap();
            assert_eq!(
                pending
                    .iter()
                    .map(|raw| raw.id.as_str())
                    .collect::<Vec<_>>(),
                ["last"]
            );
        });
        let index = Connection::open(home.join("metadata.db")).unwrap();
        index
            .execute(
                "UPDATE raw_memory_index SET session_id = 'wrong' WHERE id = 'z-first'",
                [],
            )
            .unwrap();
        assert!(
            format!("{:#}", run().unwrap_err()).contains("index and document metadata disagree")
        );
    }

    #[test]
    fn legacy_raw_import_keeps_source_correction_status() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.db");
        let home = dir.path().join("home");
        let db = fixture(&source, false);
        db.execute_batch("
            CREATE TABLE compression_metadata (key TEXT PRIMARY KEY, value TEXT);
            INSERT INTO compression_metadata VALUES
                ('dream_watermark__feedback_distill__early', '10'),
                ('dream_watermark__feedback_distill__late', '10'),
                ('dream_watermark__feedback_distill__broken', 'invalid');
            INSERT INTO raw_memories VALUES
                ('early-pending-z','pending','correction','early',NULL,'aleph://correction/z',NULL,1,11),
                ('early-pending-a','pending','correction','early',NULL,'aleph://correction/a',NULL,0,11),
                ('early-consumed','consumed','correction','early',NULL,'aleph://correction/consumed',NULL,0,10),
                ('late-consumed','consumed','correction','late',NULL,'aleph://correction/consumed',NULL,0,10),
                ('late-pending','pending','correction','late',NULL,'aleph://correction/z',NULL,0,12),
                ('default-consumed','consumed','correction','default',NULL,'aleph://correction/consumed',NULL,0,0),
                ('malformed','malformed','correction','broken',NULL,'aleph://correction/malformed',NULL,0,13);
        ").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let target = runtime.block_on(MarkdownSessionStore::new(&home)).unwrap();
        runtime
            .block_on(target.activate_correction_feed("early", Some(999)))
            .unwrap();
        let run = || run_import_raw(source.clone(), home.clone());
        let error = format!("{:#}", run().unwrap_err());
        assert!(
            error.contains("6 inserted")
                && error.contains("malformed")
                && error.contains("get_dream_watermark parse"),
            "{error}"
        );
        db.execute(
            "UPDATE compression_metadata SET value = '13' WHERE key LIKE '%broken'",
            [],
        )
        .unwrap();
        run().unwrap();
        assert_eq!(import_raw(&source, &home).unwrap(), (0, 7));
        db.execute(
            "UPDATE compression_metadata SET value = '11' WHERE key = 'dream_watermark__feedback_distill__early'",
            [],
        ).unwrap();
        let mismatch = format!("{:#}", run().unwrap_err());
        assert!(mismatch.contains("early-pending-z"), "{mismatch}");
        assert!(
            mismatch.contains("different historical correction state"),
            "{mismatch}"
        );
        runtime.block_on(async {
            assert!(target
                .correction_page("late", 0, 10)
                .await
                .unwrap()
                .is_none());
            let status = target
                .corrections_with_status(
                    "late",
                    CorrectionStatusCursor::Legacy(Some(999)),
                    true,
                    10,
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                status
                    .iter()
                    .map(|(raw, distilled)| (raw.id.as_str(), *distilled))
                    .collect::<Vec<_>>(),
                [("late-pending", false), ("late-consumed", true)]
            );
            target
                .activate_correction_feed("late", Some(999))
                .await
                .unwrap();
            for (agent, expected) in [
                ("early", vec!["early-pending-z", "early-pending-a"]),
                ("late", vec!["late-pending"]),
            ] {
                let page = target.correction_page(agent, 0, 10).await.unwrap().unwrap();
                assert_eq!(
                    page.iter()
                        .map(|entry| entry.raw.id.as_str())
                        .collect::<Vec<_>>(),
                    expected
                );
                let status = target
                    .corrections_with_status(agent, CorrectionStatusCursor::Committed(0), true, 10)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(status.iter().filter(|(_, distilled)| *distilled).count(), 1);
                let committed = page.last().unwrap().seq;
                assert!(target
                    .correction_page(agent, committed, 10)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_empty());
                assert!(target
                    .corrections_with_status(
                        agent,
                        CorrectionStatusCursor::Committed(committed),
                        false,
                        10
                    )
                    .await
                    .unwrap()
                    .unwrap()
                    .is_empty());
            }
            let pending = target
                .find_by_path("aleph://correction/z", "early")
                .await
                .unwrap()
                .unwrap();
            assert!(pending.is_processed);
            for agent in ["default", "broken"] {
                let status = target
                    .corrections_with_status(agent, CorrectionStatusCursor::Legacy(None), true, 10)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(status.len(), 1);
                assert!(status[0].1);
            }
        });
    }
}
