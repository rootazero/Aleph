use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use alephcore::memory::store::markdown::MarkdownSessionStore;
use alephcore::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};

fn migrate(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aleph-migrate"))
        .env("ALEPH_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

#[tokio::test]
async fn session_commands_publish_separately_from_production_state() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let store = MarkdownSessionStore::new(home).await.unwrap();
    let mut raw = RawMemory::new(
        "production correction".to_owned(),
        RawMemorySource::from_persisted("correction", None),
    );
    raw.agent_id = "migration-test".to_owned();
    raw.path = Some("aleph://correction/test".to_owned());
    raw.created_at = 10;
    store.insert_raw_memory(&raw).await.unwrap();
    store
        .mark_raw_as_processed(&[raw.id.clone()])
        .await
        .unwrap();
    store
        .activate_correction_feed(&raw.agent_id, Some(10))
        .await
        .unwrap();
    drop(store);

    let session = home.join("raw/sessions/smoke-session");
    fs::create_dir_all(&session).unwrap();
    fs::write(
        session.join("metadata.json"),
        serde_json::json!({
            "session_id": "smoke-session", "agent_id": "migration-test",
            "workspace_id": null, "started_at": 1, "ended_at": null,
            "message_count": 0, "tool_call_count": 0, "attachment_count": 0,
            "compression_status": "pending", "tags": [],
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        session.join("transcript.md"),
        "migration smoke transcript\n",
    )
    .unwrap();
    fs::write(session.join("tool_outputs.md"), "# Tool outputs\n").unwrap();

    let artifact = home.join("migration-session-index.db");
    assert!(!migrate(home, &["verify"]).status.success());
    assert!(!artifact.exists());
    for cmd in ["index", "verify"] {
        let output = migrate(home, &[cmd]);
        assert!(
            output.status.success(),
            "{cmd}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let artifact_bytes = fs::read(&artifact).unwrap();
    assert!(!migrate(home, &["index", "--rebuild-fts"]).status.success());
    assert_eq!(fs::read(&artifact).unwrap(), artifact_bytes);

    let production = home.join("metadata.db");
    let alias = home.join("production-alias.db");
    fs::hard_link(&production, &alias).unwrap();
    for path in [&production, &alias] {
        assert!(
            !migrate(home, &["index", "--output", path.to_str().unwrap()])
                .status
                .success()
        );
    }

    let reopened = MarkdownSessionStore::new(home).await.unwrap();
    let records = reopened
        .get_raw_by_path_prefix("aleph://correction/", &raw.agent_id, 10)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, raw.id);
    assert_eq!(records[0].content, raw.content);
    assert!(records[0].is_processed);
    assert!(reopened
        .correction_page(&raw.agent_id, 0, 10)
        .await
        .unwrap()
        .unwrap()
        .is_empty());
}
