use super::*;
#[test]
fn point_read_reconciles_only_the_requested_study() {
    use super::super::state::State;
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(&dir.path().join("db")).unwrap();
    let mut s = Study::new("s", "one", "first", "/tmp", false);
    s.owner = "owner".into();
    s.state = State::Partial;
    db.create("s", "one", &s.study_id, &s).unwrap();
    let mut other = Study::new("s", "two", "second", "/tmp", false);
    other.owner = s.owner.clone();
    other.process = "previous process".into();
    db.create("s", "two", &other.study_id, &other).unwrap();
    let read = |db: &mut Store, id: &str| {
        handle(
            db,
            "owner",
            "research.get",
            json!({"session_key":"s","study_id":id}),
        )
        .unwrap()
    };
    assert_eq!(read(&mut db, &s.study_id)["revision"], "1");
    assert_eq!(db.get::<Study>("s", &other.study_id).unwrap().revision, "1");
    assert_eq!(read(&mut db, &other.study_id)["revision"], "2");
    assert_eq!(read(&mut db, &other.study_id)["state"], "paused");
}

#[test]
#[ignore = "timing probe: run explicitly with --ignored --nocapture"]
fn point_read_by_history_size() {
    use super::super::state::State;
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(&dir.path().join("db")).unwrap();
    let mut s = Study::new("s", "one", "first", "/tmp", false);
    s.owner = "owner".into();
    s.state = State::Partial;
    db.create("s", "one", &s.study_id, &s).unwrap();
    let args = json!({"session_key":"s", "study_id":s.study_id});
    let mut size = 1;
    for count in [1, 16, 128, 512] {
        while size < count {
            let run = size.to_string();
            let mut old = Study::new("s", &run, "other", "/tmp", false);
            old.owner = s.owner.clone();
            old.state = State::Partial;
            old.logs.insert("sample".into(), json!("x".repeat(8192)));
            db.create("s", &run, &old.study_id, &old).unwrap();
            size += 1;
        }
        let mut timings = Vec::new();
        for _ in 0..32 {
            let start = std::time::Instant::now();
            let value = handle(&mut db, "owner", "research.get", args.clone()).unwrap();
            timings.push(start.elapsed().as_nanos());
            assert_eq!(value, s.snapshot());
        }
        eprintln!("history={size} ns={:?}", &timings[1..]);
    }
}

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
