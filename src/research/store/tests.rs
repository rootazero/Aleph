use super::*;
use serde_json::{json, Value};

#[test]
fn transfer_guard_tracks_only_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let db = Store::open(&dir.path().join("db")).unwrap();
    db.create("s", "r", "id", &json!({"private":true})).unwrap();
    assert!(db.private("s").unwrap());
    assert!(!db.private("other").unwrap());
    db.purge("s").unwrap();
    assert!(!db.private("s").unwrap());
}
#[test]
fn concurrent_writers_and_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("study.db");
    let mut db = Store::open(&path).unwrap();
    db.create("s", "run", "a", &initial()).unwrap();
    let results = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for id in ["one", "two"] {
            workers.push(scope.spawn({
                let path = &path;
                move || {
                    Store::open(&path)
                        .unwrap()
                        .change::<Value>(
                            "s",
                            "a",
                            Some(Command {
                                actor: "a",
                                id,
                                revision: "1",
                                payload: "pause",
                            }),
                            |v| {
                                v["state"] = json!("paused");
                                Ok(())
                            },
                        )
                        .is_ok()
                }
            }))
        }
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(|x| *x)
            .count()
    });
    assert_eq!(results, 1);
    let mut full = initial();
    full["revision"] = json!(u64::MAX.to_string());
    db.create("s", "next", "b", &full).unwrap();
    assert!(db.change::<Value>("s", "b", None, |_| Ok(())).is_err());
    assert_eq!(db.get::<Value>("s", "b").unwrap(), full);
}
fn initial() -> Value {
    json!({"state":"running","revision":"1","run_id":"run","study_id":"a"})
}

#[test]
fn retry_binds_actor_and_payload() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(&dir.path().join("study.db")).unwrap();
    db.create("s", "run", "a", &initial()).unwrap();
    let request = |actor, payload| Command {
        actor,
        id: "op",
        revision: "1",
        payload,
    };
    let update = |v: &mut Value| {
        v["state"] = json!("paused");
        Ok(())
    };
    let mut exec =
        |actor, payload| db.change::<Value>("s", "a", Some(request(actor, payload)), update);
    let first = exec("u", "pause").unwrap();
    assert!(first.changed);
    assert!(!exec("u", "pause").unwrap().changed);
    assert!(exec("u", "stop").is_err());
    assert!(exec("v", "pause").is_err());
    assert_eq!(db.get::<Value>("s", "a").unwrap()["revision"], "2");
    assert!(db.get::<Value>("another", "a").is_err());
}

#[test]
fn admit_restart_conflict_and_purge() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("study.db");
    let db = Store::open(&path).unwrap();
    db.create("s", "run", "a", &initial()).unwrap();
    assert!(!db.create("s", "run", "b", &initial()).unwrap().changed);
    assert!(db.create("s", "run2", "c", &initial()).is_err());
    drop(db);
    let mut db = Store::open(&path).unwrap();
    let cmd = Command {
        actor: "u",
        id: "different",
        revision: "0",
        payload: "pause",
    };
    assert!(db.change::<Value>("s", "a", Some(cmd), |_| Ok(())).is_err());
    db.change::<Value>(
        "s",
        "a",
        Some(Command {
            actor: "u",
            id: "cmd",
            revision: "1",
            payload: "pause",
        }),
        |_| Ok(()),
    )
    .unwrap();
    db.purge("s").unwrap();
    assert_eq!(
        db.0.query_row("SELECT count(*) FROM research_commands", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(db.list::<Value>("s").unwrap().is_empty());
}
