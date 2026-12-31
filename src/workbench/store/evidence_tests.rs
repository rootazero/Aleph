use super::*;
use crate::workbench::tests::{access, setup};
use serde_json::json;

fn draft() -> Document {
    serde_json::from_value(json!({"key":{"session":"session","kind":"surface","id":"review"},"revision":"0",
        "body":{"kind":"surface","catalog_version":2,"surface_kind":"dashboard","complete":true,
        "layout":[{"id":"test"},{"id":"note"}],"inputs":{},
        "components":[{"type":"embed","id":"test","role":"verification","reference":"r"},{"type":"input","id":"note","label":"Note"}],
        "references":[{"id":"r","key":{"kind":"evidence","session":"session","id":"request"},"revision":"7"}]}})).unwrap()
}

fn owner() -> evidence::Owner {
    serde_json::from_value(
        json!({"session":"session","message":"request","run":"run","call":"call"}),
    )
    .unwrap()
}

fn card() -> aleph_protocol::session_thread::HistoryToolCall {
    serde_json::from_value(json!({
        "name":"code_check", "status":"succeeded", "observed_through":8, "delivery_missing":false,
        "request_row_id":"request", "run_id":"run", "call_id":"call", "evidence_revision":"7",
        "code_check":{"truncated":false,"diagnostics":[],"execution":{
            "kind":"test", "process":{"status":"not_run"}, "output_truncated":false, "drain_incomplete":false
        }}
    })).unwrap()
}

fn plan(store: &Store, doc: &Document) -> evidence::Plan {
    store
        .plan_evidence(&access(), &doc.key, "instance", Some((doc, vec![owner()])))
        .unwrap()
}

#[test]
fn evidence_requires_owner_and_live_snapshot_even_on_edit_and_replay() {
    let (dir, store) = setup();
    let catalog = CatalogAccess { v1: true, v2: true };
    let mut store = store.with_catalog_access(catalog);
    let doc = draft();
    let a = access();
    assert!(matches!(
        store.create(&a, doc.clone(), "create"),
        Err(WorkbenchError::Denied)
    ));
    let plan = plan(&store, &doc);
    let keys = plan.keys();
    let proof = plan.resolve(1, vec![(&keys[0], card())]).unwrap();
    let mut store = store.with_evidence(proof);
    let stale = || Err::<(), _>(WorkbenchError::Denied);
    for replay in [false, true] {
        let before = store.db.total_changes();
        assert!(matches!(
            store.create_commit_checked(&a, doc.clone(), "create", stale),
            Err(WorkbenchError::Denied)
        ));
        assert_eq!(store.db.total_changes(), before);
        let commit = store
            .create_commit_checked(&a, doc.clone(), "create", || Ok(()))
            .unwrap();
        assert_eq!(matches!(commit, Commit::Replay(_)), replay);
    }
    let edit:Edit=serde_json::from_value(json!({"key":doc.key,"request_id":"edit","base_revision":"1","ops":[{"op":"set_input","id":"note","value":"ok"}]})).unwrap();
    let mut text = json!({"jsonrpc":"2.0","id":"edit","method":"workbench.apply",
        "params":{"session_instance":"instance","evidence":true,"edit":edit}})
    .to_string();
    let limit = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
    text.push_str(&" ".repeat(limit - text.len()));
    let whitespace = format!("{text} ");
    let escaped = text.replace("note", r"n\u006fte");
    let parse = |wire: &str| {
        serde_json::from_value(aleph_client::local_ipc::parse_request_payload(wire).unwrap())
            .unwrap()
    };
    use crate::gateway::handlers::workbench::check_desktop_request;
    let mut ordinary = json!({"jsonrpc":"2.0","id":"edit","method":"workbench.apply",
        "params":{"session_instance":"instance","edit":edit}})
    .to_string();
    ordinary.push_str(&" ".repeat(limit + 1 - ordinary.len()));
    assert!(check_desktop_request(&parse(&ordinary), &ordinary).is_ok());
    let unrelated = whitespace.replace("workbench.apply", "example.request");
    assert!(check_desktop_request(&parse(&unrelated), &unrelated).is_ok());
    for replay in [false, true] {
        let before = store.db.total_changes();
        for wire in [&whitespace, &escaped] {
            let request = parse(wire);
            let result = check_desktop_request(&request, wire).map(|()| {
                store
                    .apply_commit_checked(&a, edit.clone(), || Ok(()))
                    .unwrap()
            });
            assert!(matches!(result, Err(WorkbenchError::TooLarge)));
            assert_eq!(store.db.total_changes(), before);
        }
        check_desktop_request(&parse(&text), &text).unwrap();
        assert!(matches!(
            store.apply_commit_checked(&a, edit.clone(), stale),
            Err(WorkbenchError::Denied)
        ));
        assert_eq!(store.db.total_changes(), before);
        assert_eq!(
            store.get(&a, &doc.key).unwrap().revision,
            Revision(if replay { 2 } else { 1 })
        );
        let commit = store
            .apply_commit_checked(&a, edit.clone(), || Ok(()))
            .unwrap();
        assert_eq!(matches!(commit, Commit::Replay(_)), replay);
    }
    drop(store);
    let mut fresh = Store::open(dir.path().join("workbench.db"))
        .unwrap()
        .with_catalog_access(catalog);
    assert!(fresh.get(&a, &doc.key).is_err());
    assert!(fresh.apply(&a, edit).is_err());
    assert!(fresh.create(&a, doc.clone(), "create").is_err());
    let stored: String = fresh
        .db
        .query_row("SELECT binding FROM evidence_origins", [], |row| row.get(0))
        .unwrap();
    assert!(!stored.contains("diagnostics"));
    assert!(!stored.contains("\"head\""));
    assert!(fresh.plan_evidence(&a, &doc.key, "other", None).is_err());
    let reopen = || fresh.plan_evidence(&a, &doc.key, "instance", None).unwrap();
    assert!(reopen().resolve(2, vec![(&keys[0], card())]).is_err());
    let proof = reopen().resolve(1, vec![(&keys[0], card())]).unwrap();
    let mut changed = card();
    changed.call_id = "late".into();
    let missing = reopen().resolve(1, vec![(&keys[0], changed)]).unwrap();
    let fresh = fresh.with_evidence(missing);
    let Body::Surface(surface) = fresh.get(&a, &doc.key).unwrap().body else {
        panic!()
    };
    assert_eq!(surface.references[0].available, Some(false));
    let view = fresh.evidence_view(&surface.references[0]).unwrap();
    assert_eq!(view["owner"]["call"], "call");
    assert!(view.get("code_check").is_none());
    let fresh = fresh.with_evidence(proof);
    let saved = fresh.get(&a, &doc.key).unwrap();
    assert_eq!(saved.revision, Revision(2));
    let Body::Surface(surface) = saved.body else {
        panic!()
    };
    assert_eq!(surface.references[0].available, Some(true));
    let view = fresh.evidence_view(&surface.references[0]).unwrap();
    assert_eq!(
        view["code_check"]["execution"]["process"]["status"],
        "not_run"
    );
    assert!(view.get("observed_through").is_none());
}

#[test]
fn evidence_rejects_wrong_owner_revision_ambiguous_missing_and_clipped_cards() {
    let (_dir, store) = setup();
    let store = store.with_catalog_access(CatalogAccess { v1: true, v2: true });
    let doc = draft();
    let keys = plan(&store, &doc).keys();
    let mut wrong_run = card();
    wrong_run.run_id = "other".into();
    let mut wrong_revision = card();
    wrong_revision.evidence_revision = Some("8".into());
    let mut clipped = card();
    clipped.code_check.as_mut().unwrap().truncated = true;
    let mut missing = card();
    missing.delivery_missing = true;
    let mut wrong_message = card();
    wrong_message.request_row_id = Some("other".into());
    let mut wrong_tool = card();
    wrong_tool.name = "shell".into();
    let mut store = store;
    for cards in [
        vec![],
        vec![card(), card()],
        vec![wrong_run],
        vec![wrong_revision],
        vec![clipped],
        vec![missing],
        vec![wrong_message],
        vec![wrong_tool],
    ] {
        let proof = plan(&store, &doc)
            .resolve(1, cards.into_iter().map(|card| (&keys[0], card)).collect())
            .unwrap();
        store = store.with_evidence(proof);
        assert!(matches!(
            store.create(&access(), doc.clone(), "attempt"),
            Err(WorkbenchError::Denied)
        ));
    }
    let mut foreign = doc.clone();
    let Body::Surface(surface) = &mut foreign.body else {
        panic!()
    };
    surface.references[0].key.session = "other".into();
    assert!(store
        .plan_evidence(
            &access(),
            &doc.key,
            "instance",
            Some((&foreign, vec![owner()]))
        )
        .is_err());
    let v1 = store.with_catalog_access(CatalogAccess {
        v1: true,
        v2: false,
    });
    assert!(v1
        .plan_evidence(&access(), &doc.key, "instance", Some((&doc, vec![owner()])))
        .is_err());
}

#[test]
fn evidence_diff_preserves_both_versions_and_denies_ambiguous_paths() {
    let (_dir, store) = setup();
    let mut store = store.with_catalog_access(CatalogAccess { v1: true, v2: true });
    let mut doc = serde_json::to_value(draft()).unwrap();
    doc["body"]["components"][0]["role"] = json!("diff");
    let doc: Document = serde_json::from_value(doc).unwrap();
    let keys = plan(&store, &doc).keys();
    let versions = json!({"before":"a".repeat(64), "after":"b".repeat(64)});
    let change = json!({"kind":"modified", "path":"src/a.rs", "added":1, "removed":0,
        "hunks":[{"old_start":42,"new_start":42,"lines":[{"tag":"add","text":"ok"}]}],
        "versions":versions});
    let mut missing = change.clone();
    missing.as_object_mut().unwrap().remove("versions");
    for (changes, valid) in [
        (vec![missing], false),
        (vec![change.clone(), change.clone()], false),
        (vec![change], true),
    ] {
        let mut file = card();
        file.code_check = None;
        file.name = "file_edit".into();
        file.presentation = Some(
            serde_json::from_value(json!({"kind":"file_changes", "changes":changes})).unwrap(),
        );
        let proof = plan(&store, &doc)
            .resolve(1, vec![(&keys[0], file)])
            .unwrap();
        store = store.with_evidence(proof);
        assert_eq!(store.create(&access(), doc.clone(), "file").is_ok(), valid);
    }
    let Body::Surface(surface) = store.get(&access(), &doc.key).unwrap().body else {
        panic!()
    };
    let view = store.evidence_view(&surface.references[0]).unwrap();
    assert_eq!(view["changes"][0]["versions"], versions);
    assert_eq!(view["changes"][0]["hunks"][0]["new_start"], 42);
    assert!(view.get("presentation").is_none());
}

#[test]
fn evidence_snapshot_cannot_be_reused_for_a_different_scope_or_surface() {
    let (_dir, store) = setup();
    let store = store.with_catalog_access(CatalogAccess { v1: true, v2: true });
    let mut doc = draft();
    let plan = plan(&store, &doc);
    let keys = plan.keys();
    let proof = plan.resolve(1, vec![(&keys[0], card())]).unwrap();
    let mut store = store.with_evidence(proof);
    let mut other = access();
    other.project = Some("other".into());
    assert!(matches!(
        store.create(&other, doc.clone(), "other"),
        Err(WorkbenchError::Denied)
    ));
    doc.key.id = "other".into();
    assert!(matches!(
        store.create(&access(), doc, "other"),
        Err(WorkbenchError::Denied)
    ));
}

#[test]
fn evidence_edits_must_reopen_with_mixed_sources_at_the_wire_limit() {
    let (dir, mut store) = setup();
    let a = access();
    let paragraph = "\"\n文".repeat(40);
    let report = Document {
        key: ResourceKey {
            session: "session".into(),
            kind: ResourceKind::Document,
            id: "report".into(),
        },
        revision: Revision(0),
        body: Body::Document(vec![aleph_protocol::workbench::Block::Paragraph {
            id: "p".into(),
            text: paragraph.clone(),
        }]),
    };
    store.create(&a, report.clone(), "report").unwrap();
    let store = store.with_catalog_access(CatalogAccess { v1: true, v2: true });
    let mut raw = serde_json::to_value(draft()).unwrap();
    let body = &mut raw["body"];
    body["references"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"doc","key":report.key,"revision":"1"}));
    body["layout"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"preview"}));
    body["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"preview","type":"embed","reference":"doc","role":"paragraph"}));
    for i in 0..16 {
        let id = format!("note{i}");
        body["layout"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id}));
        body["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"input","id":id,"label":"Note"}));
    }
    let doc: Document = serde_json::from_value(raw).unwrap();
    let plan = plan(&store, &doc);
    let keys = plan.keys();
    let proof = plan.resolve(1, vec![(&keys[0], card())]).unwrap();
    let mut store = store.with_evidence(proof);
    store.create(&a, doc.clone(), "create").unwrap();
    let edit = |i, id: String, value: String| -> Edit {
        serde_json::from_value(json!({
            "key":doc.key, "request_id":format!("edit{i}"), "base_revision":format!("{i}"),
            "ops":[{"op":"set_input","id":id,"value":value}]
        }))
        .unwrap()
    };
    for i in 1..=16 {
        store
            .apply(&a, edit(i, format!("note{}", i - 1), "x".repeat(62000)))
            .unwrap();
    }
    let saved = store.get(&a, &doc.key).unwrap();
    let Body::Surface(surface) = &saved.body else {
        panic!()
    };
    let evidence = store.evidence_view(&surface.references[0]).unwrap();
    let mut wire = json!({"jsonrpc":"2.0","id":uuid::Uuid::nil().to_string(),"result":{
        "document":saved,"session_instance":"instance","can_edit":true,"sources":[evidence,{"id":"doc","key":report.key,"revision":"1","rows":[[paragraph]]}]
    }});
    wire["result"]["document"]["revision"] = json!("18");
    wire["result"]["document"]["body"]["inputs"]["note"] = json!("\n");
    let padding = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
        - serde_json::to_vec(&wire).unwrap().len();
    let last = |n| edit(17, "note".into(), format!("\n{}", "y".repeat(n)));
    let before = store.db.total_changes();
    assert!(matches!(
        store.apply(&a, last(padding + 1)),
        Err(WorkbenchError::TooLarge)
    ));
    assert_eq!(before, store.db.total_changes());
    assert_eq!(store.get(&a, &doc.key).unwrap(), saved);
    assert_eq!(
        store.apply(&a, last(padding)).unwrap().revision,
        Revision(18)
    );
    drop(store);
    let fresh = Store::open(dir.path().join("workbench.db"))
        .unwrap()
        .with_catalog_access(CatalogAccess { v1: true, v2: true });
    let plan = fresh.plan_evidence(&a, &doc.key, "instance", None).unwrap();
    let keys = plan.keys();
    let proof = plan.resolve(1, vec![(&keys[0], card())]).unwrap();
    let fresh = fresh.with_evidence(proof);
    let editor =
        crate::gateway::handlers::workbench::read_surface_editor(&fresh, &a, &doc.key, "instance")
            .unwrap();
    let response =
        crate::gateway::protocol::JsonRpcResponse::success(Some(wire["id"].clone()), editor);
    let encoded = serde_json::to_string(&response).unwrap();
    assert_eq!(
        encoded.len(),
        aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
    );
    let decoded = aleph_client::local_ipc::parse_desktop_response(&encoded, |id| {
        (id == &wire["id"]).then_some(aleph_client::local_ipc::DesktopReply::Ordinary)
    })
    .unwrap();
    wire["result"]["document"]["body"]["inputs"]["note"] =
        json!(format!("\n{}", "y".repeat(padding)));
    assert_eq!(decoded, wire);
}
