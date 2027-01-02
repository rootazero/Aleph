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
        revision: "1".into(),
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
            ..selection(&s)
        },
        EvidenceSelection {
            session_key: "other",
            ..selection(&s)
        },
        EvidenceSelection {
            study_id: "unrelated",
            ..selection(&s)
        },
        EvidenceSelection {
            run_id: "other",
            ..selection(&s)
        },
        EvidenceSelection {
            revision: "01".into(),
            ..selection(&s)
        },
        EvidenceSelection {
            digest: &s.sources[0].digest,
            ..selection(&s)
        },
        EvidenceSelection {
            source_id: &s.sources[0].id,
            ..selection(&s)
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
        revision: "2".into(),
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
    let mut db = db;
    let projected = crate::research::control::handle_with_selection(
        &mut db,
        "owner",
        "research.get",
        json!({"session_key":"room","study_id":s.study_id}),
        true,
    )
    .unwrap();
    assert_eq!(projected["selection_source_ids"], json!([]));
    assert_eq!(projected["sources"], s.snapshot()["sources"]);
    assert!(db.get::<Study>("room", &s.study_id).is_ok());
    assert_eq!(key.read_at(&path, 1024), None);
}

#[test]
fn page_checks_only_requested_studies_and_each_source_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("research.sqlite");
    let s = captured();
    let db = save(&path, &s);
    db.create("room", "other", "unrelated", &json!({"private":false}))
        .unwrap();
    let mut second = captured();
    second.study_id = "second-study".into();
    second.run_id = "second-run".into();
    db.create("room", &second.run_id, &second.study_id, &second)
        .unwrap();
    let picks = || {
        vec![
            (0, selection(&s)),
            (
                1,
                EvidenceSelection {
                    study_id: "missing",
                    ..selection(&s)
                },
            ),
            (
                2,
                EvidenceSelection {
                    owner: "another",
                    ..selection(&s)
                },
            ),
            (
                3,
                EvidenceSelection {
                    revision: "2".into(),
                    ..selection(&s)
                },
            ),
            (
                4,
                EvidenceSelection {
                    source_id: "missing",
                    ..selection(&s)
                },
            ),
            (5, selection(&s)),
            (
                6,
                EvidenceSelection {
                    run_id: &second.run_id,
                    ..selection(&second)
                },
            ),
            (7, selection(&second)),
        ]
    };
    assert_eq!(current_at(&path, "room", picks()), [0, 5, 6].into());
    db.create("room", "hidden", "hidden", &json!({"private":true}))
        .unwrap();
    assert!(current_at(&path, "room", picks()).is_empty());
    db.purge("room").unwrap();
    assert!(current_at(&path, "room", picks()).is_empty());
}

#[test]
fn research_get_projects_only_eligible_ids_without_changing_details() {
    use crate::research::control::handle_with_selection;
    let dir = tempfile::tempdir().unwrap();
    for (change, expected) in [
        ((|_: &mut Study| {}) as fn(&mut Study), vec![0, 1]),
        (|s: &mut Study| s.sources[0].excluded = true, vec![1]),
        (
            |s: &mut Study| {
                s.calls.remove(&s.sources[1].call_id);
            },
            vec![0],
        ),
        (
            |s: &mut Study| s.sources[1].id = s.sources[0].id.clone(),
            vec![],
        ),
        (
            |s: &mut Study| s.sources[1].excerpt = "a".repeat(MAX_EXCERPT_BYTES + 1),
            vec![0],
        ),
        (|s: &mut Study| s.sources[1].private = true, vec![0]),
        (|s: &mut Study| s.run_id.clear(), vec![]),
        (|s: &mut Study| s.revision = "01".into(), vec![]),
    ] {
        let mut s = captured();
        change(&mut s);
        let mut db = save(&dir.path().join(&s.study_id), &s);
        let args = json!({"session_key":"room", "study_id":s.study_id});
        let get = |db: &mut Store, actor, show| {
            handle_with_selection(db, actor, "research.get", args.clone(), show)
        };
        assert!(get(&mut db, "other", true).is_err());
        let legacy = get(&mut db, "owner", false).unwrap();
        assert_eq!(legacy, s.snapshot());
        let mut current = get(&mut db, "owner", true).unwrap();
        let ids: Vec<_> = expected
            .into_iter()
            .map(|i: usize| &s.sources[i].id)
            .collect();
        assert_eq!(
            current
                .as_object_mut()
                .unwrap()
                .remove("selection_source_ids"),
            Some(json!(ids))
        );
        assert_eq!(current, legacy);
        db.create("room", "other", "private", &json!({"private":true}))
            .unwrap();
        let protected = get(&mut db, "owner", true).unwrap();
        assert_eq!(protected["selection_source_ids"], json!([]));
        assert_eq!(protected["sources"], legacy["sources"]);
    }
}

#[test]
fn research_get_projects_the_reconciled_revision_without_persisting_ids() {
    use crate::research::control::handle_with_selection;
    let dir = tempfile::tempdir().unwrap();
    let mut s = running_with_sources();
    s.process = "previous process".into();
    let mut db = save(&dir.path().join("research.sqlite"), &s);
    for _ in 0..2 {
        let snapshot = handle_with_selection(
            &mut db,
            "owner",
            "research.get",
            json!({"session_key":"room", "study_id":s.study_id}),
            true,
        )
        .unwrap();
        assert_eq!(snapshot["revision"], "2");
        assert_eq!(snapshot["state"], "paused");
        assert_eq!(
            snapshot["selection_source_ids"],
            json!([s.sources[0].id, s.sources[1].id])
        );
        let stored: serde_json::Value = db.get("room", &s.study_id).unwrap();
        assert!(stored.get("selection_source_ids").is_none());
    }
    let list = handle_with_selection(
        &mut db,
        "owner",
        "research.list",
        json!({"session_key":"room"}),
        true,
    )
    .unwrap();
    assert!(list["items"][0].get("selection_source_ids").is_none());
}

#[test]
fn research_selection_limits_wire_ids_by_bytes_but_not_the_owner() {
    let boundary = "界".repeat(2730) + "ab";
    assert_eq!(boundary.len(), 8192);
    for field in ["session", "study", "run", "source", "owner"] {
        for extra in ["", "c"] {
            let mut s = captured();
            let value = boundary.clone() + extra;
            match field {
                "session" => s.session_key = value,
                "study" => s.study_id = value,
                "run" => s.run_id = value,
                "source" => s.sources[1].id = value,
                "owner" => s.owner = value,
                _ => unreachable!(),
            }
            let ids = source_ids(&s.owner, &s.session_key, &s.study_id, &s);
            let expected = extra.is_empty() || field == "owner";
            assert_eq!(
                ids.contains(&s.sources[1].id.as_str()),
                expected,
                "{field} {extra}"
            );
            assert_eq!(
                ids.contains(&s.sources[0].id.as_str()),
                expected || field == "source"
            );
        }
    }
}
