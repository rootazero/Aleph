use super::*;
use crate::workbench::tests::{access, document, edit};
use aleph_protocol::{
    canvas::CanvasDoc,
    workbench::design_review::{
        Action as InteractionAction, Anchor, Annotation, Change, Decision, Element, Interaction,
        Source,
    },
};
use serde_json::json;

fn docs() -> Vec<CanvasDoc> {
    [("a", 1), ("b", 1), ("c", 1), ("a", 2)]
        .into_iter()
        .map(|(id, rev)| {
            serde_json::from_value(json!({
                "id":id, "title":"Same", "revision":rev, "created_at_ms":0, "updated_at_ms":0,
                "shapes":[
                    {"type":"text","id":"box","x":0,"y":2,"w":100,"h":30,"z":"a2","text":"private canvas text"},
                    {"type":"text","id":"row","x":0,"y":60,"w":100,"h":30,"z":"a1","text":"result"}
                ]
            })).unwrap()
        })
        .collect()
}

fn sources() -> Vec<Source> {
    docs()
        .iter()
        .map(|d| Source {
            canvas_id: d.id.clone(),
            revision: Revision(d.revision),
        })
        .collect()
}

fn linked(path: &Path) -> Store {
    let mut s = Store::open(path).unwrap();
    for id in ["a", "b", "c"] {
        s.design_drafts(&access(), "inst", Some(id), || Ok(()))
            .unwrap();
    }
    s
}

fn create(s: &mut Store) {
    let result = s
        .create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs(),
            || Ok(()),
        )
        .unwrap();
    assert!(result.written);
    assert_eq!(result.review.revision, Revision(1));
}

#[test]
fn design_review_reopens_exact_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let mut s = linked(&path);
    create(&mut s);
    drop(s);
    let mut s = Store::open(&path).unwrap();
    assert_eq!(
        s.design_review_sources(&access(), "inst", "review", None, || Ok(()))
            .unwrap(),
        sources()
    );
    assert!(
        !s.create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs(),
            || Ok(())
        )
        .unwrap()
        .written
    );
}

fn decision() -> Change {
    Change::Decide {
        source: sources()[0].clone(),
        decision: Decision::Keep,
    }
}

#[test]
fn design_review_history_replay_and_composition() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let mut s = linked(&path);
    create(&mut s);
    let src = sources();
    let el = |i: usize| Element {
        source: src[i].clone(),
        element_id: "box".into(),
    };
    let note = Change::Annotate {
        source: src[0].clone(),
        annotation: Annotation {
            id: "note".into(),
            anchor: Anchor::Element {
                element_id: "box".into(),
            },
            text: "old".into(),
        },
    };
    for (base, req, change) in [
        (1, "note", note.clone()),
        (
            2,
            "rule",
            Change::Configure {
                source: src[2].clone(),
                interaction: Interaction {
                    input: "box".into(),
                    action: InteractionAction::Filter,
                    targets: vec!["row".into()],
                },
            },
        ),
        (
            3,
            "compose",
            Change::Compose {
                appearance: el(0),
                layout: el(1),
                behavior: src[2].clone(),
            },
        ),
    ] {
        assert!(
            s.change_design_review(
                &access(),
                "inst",
                "review",
                req,
                Revision(base),
                change,
                &docs(),
                || Ok(())
            )
            .unwrap()
            .written
        );
    }
    drop(s);
    let mut s = Store::open(&path).unwrap();
    let old = s
        .design_review(
            &access(),
            "inst",
            "review",
            Some(Revision(2)),
            &docs(),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(old.sources[0].annotations[0].text, "old");
    assert!(old.sources[3].annotations.is_empty());
    assert!(old.derived.is_none());
    let replay = s
        .change_design_review(
            &access(),
            "inst",
            "review",
            "note",
            Revision(1),
            note,
            &docs(),
            || Ok(()),
        )
        .unwrap();
    assert!(!replay.written);
    assert_eq!(replay.review, old);
    assert!(matches!(
        s.change_design_review(
            &access(),
            "inst",
            "review",
            "note",
            Revision(1),
            decision(),
            &docs(),
            || Ok(())
        ),
        Err(WorkbenchError::RequestMismatch)
    ));
    assert!(matches!(
        s.create_design_review(
            &access(),
            "inst",
            "other",
            "create",
            sources(),
            &docs(),
            || Ok(())
        ),
        Err(WorkbenchError::RequestMismatch)
    ));
    let latest = s
        .design_review(&access(), "inst", "review", None, &docs(), || Ok(()))
        .unwrap();
    assert_eq!(latest.derived.unwrap().appearance, el(0));
    assert_eq!(
        s.design_reviews(&access(), "inst", || Ok(())).unwrap(),
        vec![("review".into(), Revision(4))]
    );
    assert_eq!(
        s.db.query_row(
            "SELECT count(*) FROM design_reviews WHERE snapshot LIKE '%private canvas text%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn design_review_create_race_with_different_sources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let s = linked(&path);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles = [("ab", 0..2), ("bc", 1..3)].map(|(request, pair)| {
        let mut writer = Store::open(&path).unwrap();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            let sources = sources()[pair.clone()].to_vec();
            let docs = docs();
            barrier.wait();
            writer.create_design_review(
                &access(),
                "inst",
                "review",
                request,
                sources,
                &docs[pair],
                || Ok(()),
            )
        })
    });
    let results = handles.map(|h| h.join().unwrap());
    let winner = match &results {
        [Ok(commit), Err(error)] | [Err(error), Ok(commit)] => {
            assert!(commit.written);
            assert!(
                matches!(
                    error,
                    WorkbenchError::Conflict {
                        current: Revision(1)
                    }
                ),
                "{error:?}"
            );
            &commit.review
        }
        _ => panic!("expected exactly one successful create"),
    };
    assert_eq!(
        s.db.query_row("SELECT COUNT(*) FROM design_reviews", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        s.design_review_sources(&access(), "inst", "review", None, || Ok(()))
            .unwrap(),
        winner
            .sources
            .iter()
            .map(|option| option.source.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn design_review_create_collision_checks_request_and_directory() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = linked(&dir.path().join("db"));
    create(&mut s);
    let attempt =
        |s: &mut Store, request: &str, docs: &[CanvasDoc], current: fn() -> Result<()>| {
            s.create_design_review(
                &access(),
                "inst",
                "review",
                request,
                sources()[1..3].to_vec(),
                docs,
                current,
            )
        };
    let docs = docs();
    let bc = &docs[1..3];
    assert!(matches!(
        attempt(&mut s, "create", bc, || Ok(())),
        Err(WorkbenchError::RequestMismatch)
    ));
    assert!(matches!(
        attempt(&mut s, "other", bc, || Err(WorkbenchError::Denied)),
        Err(WorkbenchError::Denied)
    ));
    for invalid in [&docs[..2], &docs[..]] {
        assert!(matches!(
            attempt(&mut s, "other", invalid, || Ok(())),
            Err(WorkbenchError::Invalid)
        ));
    }
    s.change_design_review(
        &access(),
        "inst",
        "review",
        "edit",
        Revision(1),
        decision(),
        &docs,
        || Ok(()),
    )
    .unwrap();
    assert!(matches!(
        attempt(&mut s, "other", bc, || Ok(())),
        Err(WorkbenchError::Conflict {
            current: Revision(2)
        })
    ));
    s.db.execute(
        "UPDATE design_drafts SET instance='elsewhere' WHERE canvas='a'",
        [],
    )
    .unwrap();
    assert!(matches!(
        attempt(&mut s, "other", bc, || Ok(())),
        Err(WorkbenchError::NotFound)
    ));
    s.db.execute("UPDATE design_reviews SET snapshot='{}'", [])
        .unwrap();
    assert!(matches!(
        attempt(&mut s, "other", bc, || Ok(())),
        Err(WorkbenchError::Encoding(_))
    ));
}

#[test]
fn design_review_two_writers_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let mut s = linked(&path);
    create(&mut s);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles = ["first", "second"].map(|id| {
        let path = path.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            let mut writer = Store::open(path).unwrap();
            barrier.wait();
            writer.change_design_review(
                &access(),
                "inst",
                "review",
                id,
                Revision(1),
                decision(),
                &docs(),
                || Ok(()),
            )
        })
    });
    let results = handles.map(|h| h.join().unwrap());
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(
                r,
                Err(WorkbenchError::Conflict {
                    current: Revision(2)
                })
            ))
            .count(),
        1
    );
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        s.design_review(&access(), "inst", "review", None, &docs(), || Ok(()))
            .unwrap()
            .revision,
        Revision(2)
    );
}

#[test]
fn design_review_scope_and_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = linked(&dir.path().join("db"));
    let mut denied = access();
    denied.actions.remove(&Action::Create);
    assert!(matches!(
        s.create_design_review(&denied, "inst", "review", "req", sources(), &docs(), || Ok(
            ()
        )),
        Err(WorkbenchError::Denied)
    ));
    assert!(matches!(
        s.create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs(),
            || Err::<(), _>(WorkbenchError::Denied)
        ),
        Err(WorkbenchError::Denied)
    ));
    create(&mut s);
    for n in 0..4 {
        let mut a = access();
        let mut i = "inst";
        match n {
            0 => a.subject = "another".into(),
            1 => a.project = None,
            2 => a.session = "another".into(),
            _ => i = "another",
        };
        assert!(s.design_reviews(&a, i, || Ok(())).unwrap().is_empty());
        assert!(s
            .design_review_sources(&a, i, "review", None, || Ok(()))
            .is_err());
        assert!(s
            .create_design_review(&a, i, "review", "create", sources(), &docs(), || Ok(()))
            .is_err());
    }
    for action in [Action::Edit, Action::Read] {
        let mut a = access();
        a.actions.remove(&action);
        assert!(matches!(
            s.change_design_review(
                &a,
                "inst",
                "review",
                "req",
                Revision(1),
                decision(),
                &docs(),
                || Ok(())
            ),
            Err(WorkbenchError::Denied)
        ));
    }
    assert!(s
        .change_design_review(
            &access(),
            "inst",
            "review",
            "req",
            Revision(1),
            decision(),
            &docs(),
            || Err::<(), _>(WorkbenchError::Denied)
        )
        .is_err());
    assert!(s
        .design_review(&access(), "inst", "review", None, &docs(), || Err::<(), _>(
            WorkbenchError::Denied
        ))
        .is_err());
    assert_eq!(
        s.design_reviews(&access(), "inst", || Ok(())).unwrap()[0].1,
        Revision(1)
    );
    for rev in [0, 2, u64::MAX] {
        assert!(s
            .design_review_sources(&access(), "inst", "review", Some(Revision(rev)), || Ok(()))
            .is_err());
    }
    for docs in [&docs()[1..], &docs()[..3]] {
        assert!(s
            .design_review(&access(), "inst", "review", None, docs, || Ok(()))
            .is_err());
    }
    s.db.execute("DELETE FROM design_drafts WHERE canvas='a'", [])
        .unwrap();
    assert!(s
        .design_review_sources(&access(), "inst", "review", None, || Ok(()))
        .is_err());
    assert!(s.design_reviews(&access(), "inst", || Ok(())).is_err());
    assert!(s
        .create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs(),
            || Ok(())
        )
        .is_err());
}

#[test]
fn design_review_deletion_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    for purge in [false, true] {
        let mut s = linked(&path);
        create(&mut s);
        s.db.execute("UPDATE design_reviews SET snapshot='{}'", [])
            .unwrap();
        assert!(s
            .design_review_sources(&access(), "inst", "review", None, || Ok(()))
            .is_err());
        if purge {
            s.purge("session").unwrap()
        } else {
            assert!(s.prepare_deletion("session", "inst").unwrap());
            s.finish_deletion("session").unwrap()
        }
        assert!(s
            .design_reviews(&access(), "inst", || Ok(()))
            .unwrap()
            .is_empty());
    }
}

#[test]
fn design_review_capacity_preserves_replay_and_other_instances() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = linked(&dir.path().join("db"));
    create(&mut s);
    let docs = docs();
    let change = decision();
    for base in 1..super::design_review::MAX_SNAPSHOTS as u64 {
        s.change_design_review(
            &access(),
            "inst",
            "review",
            &format!("req{base}"),
            Revision(base),
            change.clone(),
            &docs,
            || Ok(()),
        )
        .unwrap();
    }
    assert!(matches!(
        s.create_design_review(
            &access(),
            "inst",
            "second",
            "full",
            sources(),
            &docs,
            || Ok(())
        ),
        Err(WorkbenchError::TooLarge)
    ));
    assert!(
        !s.create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs,
            || Ok(())
        )
        .unwrap()
        .written
    );
    // Ordinary writes have independent limits and request keys.
    s.create(&access(), document(), "create").unwrap();
    assert_eq!(
        s.apply(&access(), edit("req1", 1, "after review"))
            .unwrap()
            .revision,
        Revision(2)
    );
    for id in ["a", "b", "c"] {
        s.design_drafts(&access(), "new", Some(id), || Ok(()))
            .unwrap();
    }
    assert!(
        s.create_design_review(
            &access(),
            "new",
            "review",
            "create",
            sources(),
            &docs,
            || Ok(())
        )
        .unwrap()
        .written
    );
}

#[test]
fn design_review_invalid_inputs_and_guarded_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = linked(&dir.path().join("db"));
    create(&mut s);
    for bad in ["", "../id", &"a".repeat(65)] {
        assert!(matches!(
            s.create_design_review(&access(), "inst", "other", bad, sources(), &docs(), || Ok(
                ()
            )),
            Err(WorkbenchError::Invalid)
        ));
        assert!(matches!(
            s.design_review_sources(&access(), "inst", bad, None, || Ok(())),
            Err(WorkbenchError::Invalid)
        ));
    }
    let mut extra = docs();
    extra.push(docs().remove(0));
    assert!(s
        .design_review(&access(), "inst", "review", None, &extra, || Ok(()))
        .is_err());
    let mut wrong = docs();
    wrong[0].revision = 3;
    assert!(s
        .change_design_review(
            &access(),
            "inst",
            "review",
            "wrong",
            Revision(1),
            decision(),
            &wrong,
            || Ok(())
        )
        .is_err());
    assert!(matches!(
        s.change_design_review(
            &access(),
            "inst",
            "review",
            "bad",
            Revision(u64::MAX),
            decision(),
            &docs(),
            || Ok(())
        ),
        Err(WorkbenchError::Overflow)
    ));
    assert!(matches!(
        s.design_review_sources(&access(), "inst", "missing", None, || Err::<(), _>(
            WorkbenchError::Denied
        )),
        Err(WorkbenchError::Denied)
    ));
    assert!(matches!(
        s.create_design_review(
            &access(),
            "inst",
            "review",
            "create",
            sources(),
            &docs(),
            || Err::<(), _>(WorkbenchError::Denied)
        ),
        Err(WorkbenchError::Denied)
    ));
}
