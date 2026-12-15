use super::*;
#[test]
fn owner_and_export_bound_to_current_revision() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(&dir.path().join("db")).unwrap();
    let mut s = Study::new("s", "run", "private", "/tmp", true);
    s.owner = "owner".into();
    s.reports.push(super::super::state::Report {
        id: "r".into(),
        title: "title".into(),
        content: "protected".into(),
        stale: false,
        private: true,
    });
    db.create("s", "run", &s.study_id, &s).unwrap();
    let request = json!({"session_key":"s","study_id":s.study_id,"expected_revision":"1","command_id":"one","action":{"kind":"export_report","id":"r"}});
    let mut call = |actor, params| handle(&mut db, actor, "research.update", params);
    assert!(call("other", request.clone()).is_err());
    assert_eq!(
        call("owner", request.clone()).unwrap()["content"],
        "protected"
    );
    let mut edit = request.clone();
    edit["action"] = json!({"kind":"add_question","text":"new"});
    edit["command_id"] = json!("two");
    let latest = call("owner", edit).unwrap();
    assert!(latest.get("owner").is_none());
    assert!(call("owner", request.clone()).is_err());
    let mut stale = request;
    stale["expected_revision"] = latest["revision"].clone();
    assert!(call("owner", stale).is_err());
}
