use super::*;
#[test]
fn export_rechecks_each_private_file_after_report_creation() {
    use super::super::state::{Contribution, Kind};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.txt");
    std::fs::write(&file, "sample").unwrap();
    let mut db = Store::open(&dir.path().join("db")).unwrap();
    let mut s = Study::new("s", "run", "private", "/tmp", true);
    s.owner = "owner".into();
    s.observe(
        "file_read",
        "observation",
        &json!({"path":file.canonicalize().unwrap(),"content":"sample","success":true}),
    );
    s.contribute(Contribution::Finding {
        question_id: s.questions[0].id.clone(),
        text: "summary".into(),
        dependencies: vec![s.sources[0].id.clone()],
        counterevidence: vec![],
        classification: Kind::Direct,
    })
    .unwrap();
    s.report("title".into()).unwrap();
    db.create("s", "run", &s.study_id, &s).unwrap();
    let params = json!({"session_key":"s","study_id":s.study_id,"expected_revision":"1","command_id":"export","action":{"kind":"export_report","id":s.reports[0].id}});
    assert!(handle(&mut db, "owner", "research.update", params.clone()).is_ok());
    std::fs::remove_file(file).unwrap();
    assert!(handle(&mut db, "owner", "research.update", params).is_err());
}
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
