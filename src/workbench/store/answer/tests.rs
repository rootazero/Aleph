use super::*;
use crate::workbench::tests::access;
use aleph_protocol::workbench::{CellValue, Edit, Op};
use serde_json::json;

const SEQ: &str = "18446744073709551615";

fn answer() -> ChatAnswer {
    serde_json::from_value(json!({"session_key":"session","answer":{
    "session_instance":"live","run_id":"run","revision":"3","block":{
        "catalog_version":2,"id":"estimate","fallback":"price","complete":true,
        "layout":[{"id":"count"},{"id":"table"}],
        "components":[{"type":"input","id":"count","label":"Quantity"},
                      {"type":"table","id":"table","reference":"prices"}],
        "inputs":{"count":"2"},"series":[{"id":"prices","multiplier":"count","rows":[
            {"label":"=A1","value":-900719925474i64},{"label":"+b","value":2},
            {"label":"-c","value":0},{"label":"@d","value":9}]}]
    }}}))
    .unwrap()
}

fn source(answer: &ChatAnswer) -> AnswerSheet<'_> {
    AnswerSheet {
        answer,
        instance: "live",
        assistant_seq: SEQ,
        series: "prices",
        multiplier: Some(10000),
    }
}

fn store() -> Store {
    Store::open(":memory:").unwrap()
}

#[test]
fn answer_sheet_survives_edit_reopen_replay_and_explicit_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let mut db = Store::open(&path).unwrap();
    let a = answer();
    let frozen = a.clone();
    let access = access();
    let written = db
        .create_answer_sheet(&access, "first", source(&a), || Ok(()))
        .unwrap();
    assert!(matches!(written, Commit::Written(_)));
    let receipt = written.receipt();
    let Body::Sheet(grid) = db.get(&access, &receipt.key).unwrap().body else {
        panic!()
    };
    assert_eq!(grid.columns, ["name", "value"]);
    assert_eq!(grid.rows, ["r1", "r2", "r3", "r4"]);
    for (row, label) in grid.rows.iter().zip(["=A1", "+b", "-c", "@d"]) {
        assert_eq!(grid.cells[row]["name"], label);
        assert_eq!(grid.sources[row].len(), 1);
    }
    assert_eq!(
        grid.sources["r1"]["value"],
        CellValue::Number {
            number: "-9007199254740000".into()
        }
    );
    db.apply(
        &access,
        Edit {
            key: receipt.key.clone(),
            request_id: "edit".into(),
            base_revision: Revision(1),
            ops: vec![Op::SetCell {
                row_id: "r1".into(),
                column_id: "name".into(),
                text: "edited".into(),
            }],
        },
    )
    .unwrap();
    drop(db);
    let mut db = Store::open(&path).unwrap();
    let changes = db.db.total_changes();
    let origin = db
        .answer_sheet_origin(&access, "live", &receipt.key)
        .unwrap()
        .unwrap();
    assert_eq!(origin.assistant_seq, SEQ);
    assert_eq!(origin.multiplier, Some(("count".into(), 10000)));
    assert!(db
        .answer_sheet_origin(&access, "old", &receipt.key)
        .unwrap()
        .is_none());
    let mut wrong = receipt.key.clone();
    wrong.session = "another".into();
    assert!(db.answer_sheet_origin(&access, "live", &wrong).is_err());
    let replay = db
        .create_answer_sheet(&access, "first", source(&a), || Ok(()))
        .unwrap();
    assert!(matches!(replay, Commit::Replay(_)));
    assert_eq!(replay.receipt(), receipt);
    assert_eq!(db.db.total_changes(), changes);
    let changed = AnswerSheet {
        multiplier: Some(0),
        ..source(&a)
    };
    assert!(matches!(
        db.create_answer_sheet(&access, "first", changed, || Ok(())),
        Err(WorkbenchError::RequestMismatch)
    ));
    let origins = db.answer_sheets(&access, "live", SEQ).unwrap();
    let (key, origin) = &origins[0];
    assert_eq!(*key, receipt.key);
    assert_eq!(origin.assistant_seq, SEQ);
    assert_eq!(origin.run_id, "run");
    assert_eq!(origin.block_id, "estimate");
    assert_eq!(origin.revision, Revision(3));
    assert_eq!(origin.series, "prices");
    assert_eq!(origin.multiplier, Some(("count".into(), 10000)));
    assert_eq!(db.get(&access, key).unwrap().revision, Revision(2));
    let copy = db
        .create_answer_sheet(&access, "second", source(&a), || Ok(()))
        .unwrap()
        .receipt();
    assert_ne!(copy.key, *key);
    assert_eq!(db.get(&access, &copy.key).unwrap().body, Body::Sheet(grid));
    assert_eq!(db.answer_sheets(&access, "live", SEQ).unwrap().len(), 2);
    assert_eq!(a, frozen);
}

#[test]
fn answer_sheet_rejects_invalid_hidden_or_unstamped_sources() {
    let mut db = store();
    let mut a = answer();
    assert!(a.is_valid());
    fn reject(db: &mut Store, s: AnswerSheet<'_>) {
        assert!(matches!(
            db.create_answer_sheet(&access(), "req", s, || Ok(())),
            Err(WorkbenchError::Invalid | WorkbenchError::Denied)
        ));
    }
    for seq in ["", "0", "01", "+1", "-1", " 2", "18446744073709551616"] {
        reject(
            &mut db,
            AnswerSheet {
                assistant_seq: seq,
                ..source(&a)
            },
        );
    }
    reject(
        &mut db,
        AnswerSheet {
            series: "missing",
            ..source(&a)
        },
    );
    reject(
        &mut db,
        AnswerSheet {
            instance: "other",
            ..source(&a)
        },
    );
    reject(
        &mut db,
        AnswerSheet {
            multiplier: Some(10001),
            ..source(&a)
        },
    );
    reject(
        &mut db,
        AnswerSheet {
            multiplier: None,
            ..source(&a)
        },
    );
    let mut hidden = a.answer.block.series[0].clone();
    hidden.id = "hidden".into();
    a.answer.block.series.push(hidden);
    assert!(a.is_valid());
    reject(
        &mut db,
        AnswerSheet {
            series: "hidden",
            ..source(&a)
        },
    );
    a.answer.block.series[0].multiplier = None;
    reject(&mut db, source(&a));
    a = answer();
    a.answer.block.complete = false;
    reject(&mut db, source(&a));
    a = answer();
    a.answer.block.series[0].rows.clear();
    reject(&mut db, source(&a));
    a = answer();
    a.answer.revision = Revision(0);
    reject(&mut db, source(&a));
    a = answer();
    a.session_key = "other".into();
    reject(&mut db, source(&a));
    assert!(!db.has_documents("session").unwrap());
}

#[test]
fn answer_sheet_preserves_safe_limits_and_zero() {
    let mut db = store();
    let mut a = answer();
    for factor in [Some(0), None] {
        if factor.is_none() {
            a.answer.block.series[0].multiplier = None;
            a.answer.block.series[0].rows[0].value = -9007199254740991;
        }
        let key = db
            .create_answer_sheet(
                &access(),
                if factor.is_none() { "plain" } else { "zero" },
                AnswerSheet {
                    multiplier: factor,
                    ..source(&a)
                },
                || Ok(()),
            )
            .unwrap()
            .receipt()
            .key;
        let Body::Sheet(g) = db.get(&access(), &key).unwrap().body else {
            panic!()
        };
        assert_eq!(
            g.cells["r1"]["value"],
            if factor.is_none() {
                "-9007199254740991"
            } else {
                "0"
            }
        );
    }
}

#[test]
fn answer_sheet_isolated_and_deleted_with_document() {
    let mut db = store();
    let a = answer();
    let plain = crate::workbench::tests::document();
    db.create(&access(), plain.clone(), "plain").unwrap();
    assert!(db
        .answer_sheet_origin(&access(), "live", &plain.key)
        .unwrap()
        .is_none());
    assert!(db.answer_sheets(&access(), "live", SEQ).unwrap().is_empty());
    let key = db
        .create_answer_sheet(&access(), "req", source(&a), || Ok(()))
        .unwrap()
        .receipt()
        .key;
    let mut other = access();
    other.subject = "other".into();
    assert!(db
        .answer_sheet_origin(&other, "live", &key)
        .unwrap()
        .is_none());
    assert!(db.answer_sheets(&other, "live", SEQ).unwrap().is_empty());
    other = access();
    other.project = None;
    assert!(db.answer_sheets(&other, "live", SEQ).unwrap().is_empty());
    assert!(db.answer_sheets(&access(), "old", SEQ).unwrap().is_empty());
    assert!(db.answer_sheets(&access(), "live", "1").unwrap().is_empty());
    other = access();
    other.actions.remove(&Action::Read);
    assert!(matches!(
        db.answer_sheets(&other, "live", SEQ),
        Err(WorkbenchError::Denied)
    ));
    assert!(db.prepare_deletion("session", "live").unwrap());
    assert!(db.answer_sheets(&access(), "live", SEQ).unwrap().is_empty());
    for request in ["req", "new"] {
        assert!(matches!(
            db.create_answer_sheet(&access(), request, source(&a), || Ok(())),
            Err(WorkbenchError::Denied)
        ));
    }
    assert!(db
        .answer_sheet_origin(&access(), "live", &key)
        .unwrap()
        .is_none());
    db.finish_deletion("session").unwrap();
    assert!(db
        .answer_sheet_origin(&access(), "live", &key)
        .unwrap()
        .is_none());
    assert!(db.answer_sheets(&access(), "live", SEQ).unwrap().is_empty());
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM answer_sheet_origins", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn answer_sheet_denial_and_sql_failures_leave_no_partial_commit() {
    let mut db = store();
    let a = answer();
    let mut denied = access();
    denied.actions.remove(&Action::Copy);
    assert!(matches!(
        db.create_answer_sheet(&denied, "req", source(&a), || Ok(())),
        Err(WorkbenchError::Denied)
    ));
    assert!(matches!(
        db.create_answer_sheet(&access(), "req", source(&a), || Err::<(), _>(
            WorkbenchError::Denied
        )),
        Err(WorkbenchError::Denied)
    ));
    db.db.execute_batch("CREATE TRIGGER fail_origin BEFORE INSERT ON answer_sheet_origins BEGIN SELECT RAISE(ABORT,'failed'); END;").unwrap();
    assert!(matches!(
        db.create_answer_sheet(&access(), "req", source(&a), || Ok(())),
        Err(WorkbenchError::Database(_))
    ));
    assert!(!db.has_documents("session").unwrap());
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM receipts", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.db.execute_batch("DROP TRIGGER fail_origin").unwrap();
    db.create_answer_sheet(&access(), "req", source(&a), || Ok(()))
        .unwrap();
    db.db
        .execute_batch("DROP TABLE answer_sheet_origins")
        .unwrap();
    assert!(matches!(
        db.answer_sheets(&access(), "live", SEQ),
        Err(WorkbenchError::Database(_))
    ));
}

#[test]
fn answer_sheet_chart_replay_checks_origin_and_live_authority() {
    let mut db = store();
    let mut a = answer();
    a.answer.block.components[1] = Component::Chart {
        id: "table".into(),
        reference: "prices".into(),
    };
    db.create_answer_sheet(&access(), "req", source(&a), || Ok(()))
        .unwrap();
    assert!(matches!(
        db.create_answer_sheet(&access(), "req", source(&a), || Err::<(), _>(Denied)),
        Err(Denied)
    ));
    a.answer.revision = Revision(4);
    assert!(matches!(
        db.create_answer_sheet(&access(), "req", source(&a), || Ok(())),
        Err(WorkbenchError::RequestMismatch)
    ));
    db = db.with_source_access(SourceAccess::default());
    assert!(matches!(
        db.answer_sheets(&access(), "live", SEQ),
        Err(Denied)
    ));
    assert!(matches!(
        db.create_answer_sheet(&access(), "new", source(&a), || Ok(())),
        Err(Denied)
    ));
}
