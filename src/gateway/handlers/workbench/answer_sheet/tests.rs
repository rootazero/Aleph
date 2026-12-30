use super::*;
use crate::gateway::session_store::types::SessionMetadata;
use crate::session::events::SessionEventRecord;

pub(in super::super) fn params() -> Value {
    json!({"session":"chat","session_instance":"one","source":{
        "source_seq":"2","run_id":"r","revision":"2","block_id":"estimate","series_id":"prices"}})
}

pub(in super::super) fn events(session: &str, instance: &str) -> Vec<SessionEventRecord> {
    let turn = uuid::Uuid::new_v4();
    let answer = json!({"owner":"alice","session":session,"answer":{
        "session_instance":instance,"run_id":"r","revision":"2","block":{
            "catalog_version":2,"id":"estimate","fallback":"price","complete":true,
            "layout":[{"id":"n"},{"id":"table"}],"components":[
                {"type":"input","id":"n","label":"Quantity"},
                {"type":"table","id":"table","reference":"prices"}],
            "inputs":{"n":"2"},"series":[{"id":"prices","multiplier":"n","rows":[{"label":"A","value":20}]}]}}});
    [
        json!({"type":"run_started","run_id":"r","at":1}),
        json!({"type":"assistant_message","turn_id":turn,"content":{"text":"price"},"at":2}),
        json!({"type":"run_finished","run_id":"r","outcome":"completed","at":3}),
        json!({"type":"assistant_run_meta","turn_id":turn,"run_id":"r","at":4,"answer":answer}),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, event)| SessionEventRecord {
        seq: i as u64 + 1,
        created_at_ms: 0,
        event: serde_json::from_value(event).unwrap(),
    })
    .collect()
}

#[test]
fn answer_sheet_strict_list_and_create() {
    let mut p = params();
    let key = json!({"session":"chat","kind":"sheet","id":"sheet"});
    for field in ["items", "key", "request_id", "factor", "actor"] {
        p[field] = key.clone();
        assert!(Request::parse("workbench.list", p.clone()).is_err());
        p = params();
    }
    p.as_object_mut().unwrap().remove("source");
    assert!(Request::parse("workbench.list", p.clone()).is_err());
    p["key"] = key;
    assert!(Request::parse("workbench.list", p.clone()).is_ok());
    p["request_id"] = json!("copy");
    assert!(Request::parse("workbench.create", p).is_err());
    for seq in [json!(2), json!("02"), json!("0"), json!("-1")] {
        let mut p = params();
        p["source"]["source_seq"] = seq;
        assert!(Request::parse("workbench.list", p).is_err());
    }
}

#[test]
fn answer_sheet_verified_copy_and_reverse_lookup() {
    let meta = SessionMetadata {
        owner_user_id: Some("alice".into()),
        ..Default::default()
    };
    assert!(super::super::authorize(&meta, "bob".into(), "chat".into()).is_err());
    let access = super::super::authorize(&meta, "alice".into(), "chat".into()).unwrap();
    let mut db = Store::open(":memory:").unwrap();
    let mut p = params();
    p["request_id"] = json!("copy");
    p["factor"] = json!(3);
    let request = Request::parse("workbench.create", p.clone()).unwrap();
    let source = request.source(&db, &access).unwrap().unwrap();
    let log = events("chat", "one");
    let answer = source.resolve(&log, &access, "one").unwrap();
    assert!(source.resolve(&log[..3], &access, "one").is_err());
    assert!(source.resolve(&log, &access, "old").is_err());
    for (field, value) in [
        ("source_seq", "1"),
        ("run_id", "wrong"),
        ("series_id", "hidden"),
        ("block_id", "wrong"),
        ("revision", "1"),
    ] {
        let mut bad = p.clone();
        bad["source"][field] = json!(value);
        let bad = Request::parse("workbench.create", bad).unwrap();
        assert!(bad
            .source(&db, &access)
            .unwrap()
            .unwrap()
            .resolve(&log, &access, "one")
            .is_err());
    }
    assert!(matches!(
        request.execute(
            &mut db,
            &access,
            Some(&answer),
            || Err::<(), _>(Error::Denied),
            || Ok(())
        ),
        Err(Error::Denied)
    ));
    assert!(db.list(&access).unwrap().is_empty());
    assert!(request
        .execute(
            &mut db,
            &access,
            Some(&answer),
            || Ok(()),
            || Err::<(), _>(Error::Denied)
        )
        .is_err());
    assert!(db.list(&access).unwrap().is_empty());
    let receipt = request
        .execute(&mut db, &access, Some(&answer), || Ok(()), || Ok(()))
        .unwrap();
    assert_eq!(
        request
            .execute(&mut db, &access, Some(&answer), || Ok(()), || Ok(()))
            .unwrap(),
        receipt
    );
    assert_eq!(db.list(&access).unwrap().len(), 1);
    let query = Request::parse("workbench.list", params()).unwrap();
    let bound = query
        .execute(&mut db, &access, Some(&answer), || Ok(()), || Ok(()))
        .unwrap();
    assert_eq!(
        bound["sheets"][0],
        json!({"key":receipt["key"],"source":params()["source"],"factor":3})
    );
    let reverse = Request::parse(
        "workbench.list",
        json!({"session":"chat","session_instance":"one","key":receipt["key"]}),
    )
    .unwrap();
    let source = reverse.source(&db, &access).unwrap().unwrap();
    assert!(source.resolve(&[], &access, "one").is_err());
    let stale = reverse.verify(&source, &[], &access).unwrap();
    assert!(stale.is_none());
    assert_eq!(
        reverse
            .execute(&mut db, &access, stale.as_ref(), || Ok(()), || Ok(()))
            .unwrap(),
        json!({"session_instance":"one","sheets":[]})
    );
    assert!(query.verify(&source, &[], &access).is_err());
    let verified = source.resolve(&log, &access, "one").unwrap();
    assert_eq!(
        reverse
            .execute(&mut db, &access, Some(&verified), || Ok(()), || Ok(()))
            .unwrap(),
        bound
    );
    // Even replay must prove the source again after acquiring the write lock.
    for operation in [&request, &query, &reverse] {
        assert!(matches!(
            operation.execute(
                &mut db,
                &access,
                Some(&verified),
                || Err::<(), _>(Error::Denied),
                || Ok(())
            ),
            Err(Error::Denied)
        ));
        assert!(matches!(
            operation.execute(
                &mut db,
                &access,
                Some(&verified),
                || Ok(()),
                || Err::<(), _>(Error::Denied)
            ),
            Err(Error::Denied)
        ));
    }
    assert_eq!(db.list(&access).unwrap().len(), 1);
    assert!(db.prepare_deletion("chat", "one").unwrap());
    db.finish_deletion("chat").unwrap();
    assert!(reverse.source(&db, &access).unwrap().is_none());
}
