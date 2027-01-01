use super::*;
use crate::research::state::{Action, Report, State, Study};
use serde_json::json;

fn fetch(s: &mut Study, id: &str, url: &str, content: &str) {
    s.reserve(id, "web_fetch", &json!({"url": url})).unwrap();
    s.finish_call(
        s.generation,
        id,
        "web_fetch",
        Some(&json!({"title":"Sales","url":url,"content":content})),
    );
}

fn running_with_sources() -> Study {
    let mut s = Study::new("room", "run", "secret brief", "", false);
    s.owner = "owner".into();
    fetch(&mut s, "first", "https://example.org/a", "sibling");
    fetch(&mut s, "second", "https://example.org/b", " 四月 8 ");
    s
}

fn captured() -> Study {
    let mut s = running_with_sources();
    s.state = State::Complete;
    s.reports.push(Report {
        id: "report".into(),
        title: "Sales".into(),
        content: "secret report".into(),
        private: false,
        stale: false,
    });
    s
}

fn selection(s: &Study) -> EvidenceSelection<'_> {
    EvidenceSelection {
        owner: "owner",
        session_key: "room",
        study_id: &s.study_id,
        run_id: "run",
        revision: "1",
        source_id: &s.sources[1].id,
        digest: &s.sources[1].digest,
    }
}

fn save(path: &Path, s: &Study) -> Store {
    let db = Store::open(path).unwrap();
    assert!(db.create("room", "run", &s.study_id, s).unwrap().changed);
    db
}

#[test]
fn only_selected_capture_fits_exact_byte_budget_and_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("research.sqlite");
    let s = captured();
    let db = save(&path, &s);
    db.create("room", "other", "unrelated", &json!({"private":false}))
        .unwrap();
    db.create("other", "run", &s.study_id, &json!({"private":true}))
        .unwrap();
    let key = selection(&s);
    let len = " 四月 8 ".len();
    assert_eq!(key.read_at(&path, len).as_deref(), Some(" 四月 8 "));
    assert_eq!(key.read_at(&path, len - 1), None);
    for wrong in [
        EvidenceSelection {
            owner: "other",
            ..key
        },
        EvidenceSelection {
            session_key: "other",
            ..key
        },
        EvidenceSelection {
            study_id: "unrelated",
            ..key
        },
        EvidenceSelection {
            run_id: "other",
            ..key
        },
        EvidenceSelection {
            revision: "01",
            ..key
        },
        EvidenceSelection {
            digest: &s.sources[0].digest,
            ..key
        },
        EvidenceSelection {
            source_id: &s.sources[0].id,
            ..key
        },
    ] {
        assert_eq!(wrong.read_at(&path, len), None);
    }
    db.create("room", "private", "private", &json!({"private":true}))
        .unwrap();
    assert_eq!(key.read_at(&path, len), None);
}

#[test]
fn captured_digest_covers_full_body_and_replacement_invalidates_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut s = running_with_sources();
    let prefix = "a".repeat(1024);
    fetch(
        &mut s,
        "next",
        "https://example.org/b",
        &format!("{prefix}tail"),
    );
    s.state = State::Complete;
    let mut db = save(&path, &s);
    let old = selection(&s);
    assert_eq!(old.read_at(&path, 1024), None);
    let current = EvidenceSelection {
        source_id: &s.sources[2].id,
        digest: &s.sources[2].digest,
        ..old
    };
    assert_eq!(current.read_at(&path, 1024), Some(prefix));
    db.change::<Study>("room", &s.study_id, None, |_| Ok(()))
        .unwrap();
    assert_eq!(current.read_at(&path, 1024), None);
    let updated = EvidenceSelection {
        revision: "2",
        ..current
    };
    assert!(updated.read_at(&path, 1024).is_some());
    db.purge("room").unwrap();
    assert_eq!(updated.read_at(&path, 1024), None);
}

#[test]
fn rejects_unavailable_ambiguous_or_inconsistent_stored_evidence_without_recovery() {
    let cases: &[fn(&mut Study)] = &[
        |s| s.private = true,
        |s| s.sources[1].private = true,
        |s| s.sources[1].lead_only = true,
        |s| s.sources[1].excluded = true,
        |s| s.sources[1].observed_ms = None,
        |s| s.sources[1].call_id.clear(),
        |s| s.calls.clear(),
        |s| {
            assert!(s.calls.remove(&s.sources[1].call_id));
            assert!(s.calls.contains(&s.sources[0].call_id));
        },
        |s| s.sources[1].call_id.push(' '),
        |s| s.sources[1].excerpt = " \t".into(),
        |s| s.sources[1].excerpt = "a".repeat(1025),
        |s| s.sources[1].locator = "file:///tmp/x".into(),
        |s| s.sources[0].id = s.sources[1].id.clone(),
        |s| {
            s.sources[0].locator = s.sources[1].locator.clone();
            s.sources[0].excluded = true;
        },
        |s| {
            s.control(Action::SetScope {
                local_only: false,
                domains: vec!["elsewhere.org".into()],
            })
            .unwrap()
        },
        |s| {
            s.control(Action::SetScope {
                local_only: true,
                domains: vec![],
            })
            .unwrap()
        },
        |s| {
            s.control(Action::ExcludeSource {
                id: s.sources[1].id.clone(),
            })
            .unwrap()
        },
        |s| s.session_key = "other".into(),
        |s| s.run_id = "other".into(),
        |s| {
            s.state = State::Running;
            s.process = "old".into();
        },
        |s| s.sources.clear(),
    ];
    for (index, mutate) in cases.iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut s = captured();
        let original: Study = serde_json::from_value(json!(s)).unwrap();
        mutate(&mut s);
        let db = save(&path, &s);
        assert_eq!(
            selection(&original).read_at(&path, 2048),
            None,
            "case {index}"
        );
        assert_eq!(
            db.get::<serde_json::Value>("room", &s.study_id).unwrap(),
            json!(s)
        );
    }
}

#[test]
fn sqlite_failure_never_creates_or_repairs_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let s = captured();
    let key = selection(&s);
    assert_eq!(key.read_at(&path, 1024), None);
    assert!(!path.exists());
    std::fs::write(&path, b"invalid").unwrap();
    assert_eq!(key.read_at(&path, 1024), None);
    assert_eq!(std::fs::read(&path).unwrap(), b"invalid");
}

#[test]
fn privacy_query_failure_blocks_otherwise_readable_capture() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let s = captured();
    let db = save(&path, &s);
    let key = selection(&s);
    assert!(key.read_at(&path, 1024).is_some());
    // The partial index would reject malformed JSON before it reached the privacy guard.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP INDEX dispatching_study;
         INSERT INTO research_studies VALUES ('room', 'other', 'other', 'broken');",
        )
        .unwrap();
    assert!(db.private("room").is_err());
    assert!(db.get::<Study>("room", &s.study_id).is_ok());
    assert_eq!(key.read_at(&path, 1024), None);
}
