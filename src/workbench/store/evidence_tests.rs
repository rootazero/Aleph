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

#[test]
fn evidence_selection_resolves_only_bound_visible_lines() {
    use aleph_protocol::workbench::selection::Selection;
    let (dir, store) = setup();
    let store = store.with_catalog_access(CatalogAccess { v1: true, v2: true });
    let mut doc = serde_json::to_value(draft()).unwrap();
    doc["body"]["components"][0]["role"] = json!("diff");
    let doc: Document = serde_json::from_value(doc).unwrap();
    let mut file = card();
    file.name = "file_edit".into();
    file.code_check = None;
    file.presentation = Some(
        serde_json::from_value(json!({
            "kind":"file_changes", "changes":[{
                "kind":"modified","path":"src/a.rs","added":2,"removed":1,
                "versions":{"before":"a".repeat(64),"after":"b".repeat(64)},
                "hunks":[{"old_start":46,"new_start":46,"lines":[
                    {"tag":"ctx","text":"private context"},{"tag":"del","text":"old"},
                    {"tag":"add","text":"<new>"},{"tag":"add","text":"next"}
                ]}]
            }]
        }))
        .unwrap(),
    );
    let create = plan(&store, &doc);
    let keys = create.keys();
    let mut store = store.with_evidence(create.resolve(1, vec![(&keys[0], file.clone())]).unwrap());
    store.create(&access(), doc.clone(), "create").unwrap();
    let item = json!({"key":doc.key,"revision":"1","component":"diff","session_instance":"instance",
        "range":{"type":"lines","reference":"r","owner":owner(),"path":"src/a.rs",
        "side":"after","version":"b".repeat(64),"start":47,"end":48}});
    let pick =
        |items| serde_json::from_value::<Selection>(json!({"version":2,"items":items})).unwrap();
    let selection = pick(json!([item]));
    Store::validate_selection_locators("session", "instance", &selection).unwrap();
    let read = |s: &Store, p: &Selection| s.read_selection(&access(), "instance", p);
    assert!(read(&store, &selection).is_err());
    let resolve = |s: &Store, f| {
        s.plan_evidence(&access(), &doc.key, "instance", None)
            .unwrap()
            .resolve(1, vec![(&keys[0], f)])
            .unwrap()
    };
    let snapshot = resolve(&store, file.clone());
    let store = store.with_evidence(snapshot);
    let before = store.db.total_changes();
    let output = read(&store, &selection).unwrap();
    assert!(output.contains(r"\u003cnew\u003e"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output).unwrap(),
        json!([{"source":item,"values":["<new>","next"]}])
    );
    let mut old = item.clone();
    old["range"]["side"] = json!("before");
    old["range"]["version"] = json!("a".repeat(64));
    old["range"]["start"] = json!(47);
    old["range"]["end"] = json!(47);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&read(&store, &pick(json!([old]))).unwrap())
            .unwrap()[0]["values"],
        json!(["old"])
    );
    for (path, value) in [
        ("/revision", json!("2")),
        ("/session_instance", json!("other")),
        ("/range/owner/run", json!("forged")),
        ("/range/reference", json!("other")),
        ("/range/path", json!("elsewhere")),
        ("/range/side", json!("before")),
        ("/range/version", json!("c".repeat(64))),
        ("/range/end", json!(49)),
    ] {
        let mut bad = item.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(read(&store, &pick(json!([item, bad]))).is_err(), "{path}");
    }
    assert_eq!(store.db.total_changes(), before);
    let mut context = item.clone();
    context["range"]["start"] = json!(46);
    context["range"]["end"] = json!(46);
    let scoped = read(&store, &pick(json!([context, old, item]))).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&scoped).unwrap()[0]["values"],
        json!(["private context"])
    );
    let mut denied = access();
    denied.actions.clear();
    assert!(store
        .read_selection(&denied, "instance", &selection)
        .is_err());
    assert!(store
        .read_selection_with_evidence(&access(), "instance", &selection, &[])
        .is_err());
    let duplicate = [resolve(&store, file.clone()), resolve(&store, file.clone())];
    assert!(store
        .read_selection_with_evidence(&access(), "instance", &selection, &duplicate)
        .is_err());
    let mut excessive = item.clone();
    excessive["range"]["end"] = json!(301);
    let validate =
        |pick: &Selection| Store::validate_selection_locators("session", "instance", pick);
    assert!(validate(&pick(json!([excessive, old]))).is_ok());
    assert!(matches!(
        validate(&pick(json!([excessive, item]))),
        Err(WorkbenchError::TooLarge)
    ));
    assert!(validate(&pick(json!(vec![&item; 9]))).is_err());
    let mut oversized = item.clone();
    oversized["range"]["path"] = json!("<".repeat(6000));
    assert!(matches!(
        validate(&pick(json!([oversized]))),
        Err(WorkbenchError::TooLarge)
    ));
    // Each preceding hunk adds one net line. Only the omitted spans must match.
    for shift in [None, Some(0), Some(1), Some(2)] {
        let mut expanded = file.clone();
        let Some(aleph_protocol::Presentation::FileChanges { changes }) =
            &mut expanded.presentation
        else {
            panic!()
        };
        let change = &mut changes[0];
        for (old_start, new_start) in [(60, 61), (80, 82)] {
            let mut hunk = change.hunks[0].clone();
            hunk.old_start = old_start;
            hunk.new_start = new_start;
            change.hunks.push(hunk);
        }
        change.added *= 3;
        change.removed *= 3;
        if let Some(index) = shift {
            change.hunks[index].new_start += 2;
        }
        let mut last = item.clone();
        last["range"]["start"] = json!(83);
        last["range"]["end"] = json!(84);
        let result = store.read_selection_with_evidence(
            &access(),
            "instance",
            &pick(json!([last])),
            &[resolve(&store, expanded)],
        );
        assert_eq!(result.is_ok(), shift.is_none(), "shift {shift:?}");
    }
    for case in 0..7 {
        let mut malformed = file.clone();
        let Some(aleph_protocol::Presentation::FileChanges { changes }) =
            &mut malformed.presentation
        else {
            panic!()
        };
        let change = &mut changes[0];
        let mut group = selection.clone();
        match case {
            0 => change.unavailable = Some(aleph_protocol::Unavailable::Redacted),
            1 => change.unavailable = Some(aleph_protocol::Unavailable::TooLarge),
            2 => change.added += 1,
            3 => change.hunks.push(change.hunks[0].clone()),
            4 => {
                let mut hunk = change.hunks[0].clone();
                hunk.new_start = 50;
                hunk.old_start = 45;
                change.hunks.push(hunk);
                change.added *= 2;
                change.removed *= 2;
                let mut gap = item.clone();
                gap["range"]["end"] = json!(50);
                group = pick(json!([item, gap]));
            }
            5 => change.hunks[0].lines[2].text = "<".repeat(6000),
            _ => change.hunks[0].lines[2].text = "new\nextra".into(),
        }
        let proof = resolve(&store, malformed);
        let result = store.read_selection_with_evidence(&access(), "instance", &group, &[proof]);
        assert!(result.is_err(), "case {case}");
        if case == 5 {
            assert!(matches!(result, Err(WorkbenchError::TooLarge)))
        }
    }
    let mut other = doc.clone();
    other.key.id = "second".into();
    let create = plan(&store, &other);
    let proof = create.resolve(1, vec![(&keys[0], file.clone())]).unwrap();
    let mut store = store.with_evidence(proof);
    store.create(&access(), other.clone(), "second").unwrap();
    let mut second = item.clone();
    second["key"] = json!(other.key);
    let grouped = pick(json!([second, old, item]));
    let absent = dir.path().join("absent.db");
    let catalog = CatalogAccess { v1: true, v2: true };
    assert!(Store::open_evidence_selection(&absent, catalog).is_err());
    assert!(!absent.exists());
    let path = dir.path().join("workbench.db");
    assert!(Store::open_evidence_selection(&path, Default::default()).is_err());
    let reader = Store::open_evidence_selection(&path, catalog).unwrap();
    let mut proofs: Vec<_> = reader
        .plan_selection(&access(), "instance", &grouped)
        .unwrap()
        .into_iter()
        .map(|plan| plan.resolve(1, vec![(&keys[0], file.clone())]).unwrap())
        .collect();
    assert_eq!(proofs.len(), 2);
    proofs.reverse();
    let group_read = |proofs: &[evidence::Snapshot]| {
        reader.read_selection_with_evidence(&access(), "instance", &grouped, proofs)
    };
    let output = group_read(&proofs).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output).unwrap(),
        json!([
            {"source":second,"values":["<new>","next"]}, {"source":old,"values":["old"]}, {"source":item,"values":["<new>","next"]}
        ])
    );
    let model = reader
        .read_model_selection(&access(), "instance", &grouped, &proofs)
        .unwrap();
    assert!(model.contains(r"\u003cnew\u003e"));
    let after = json!({"side":"after", "path":"src/a.rs", "version":"b".repeat(64), "start":47, "end":48, "values":["<new>","next"]});
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&model).unwrap(),
        json!([
            after, {"side":"before", "path":"src/a.rs", "version":"a".repeat(64), "start":47, "end":47, "values":["old"]}, after
        ])
    );
    assert!(reader
        .read_model_selection(&access(), "instance", &grouped, &proofs[..1])
        .is_err());
    assert!(group_read(&proofs[..1]).is_err());
    assert_eq!(reader.db.total_changes(), 0);
    let store = store.with_evidence(resolve(&reader, file.clone()));
    let mut missing = file.clone();
    missing.delivery_missing = true;
    let snapshot = resolve(&store, missing);
    assert!(store
        .read_selection_with_evidence(&access(), "instance", &selection, &[snapshot])
        .is_err());
    // The client and current document now agree, but the history plan predates the edit.
    let mut store = store;
    let edit: Edit = serde_json::from_value(
        json!({"key":doc.key,"request_id":"edit","base_revision":"1",
        "ops":[{"op":"set_input","id":"note","value":"changed"}]}),
    )
    .unwrap();
    store
        .apply_commit_checked(&access(), edit, || Ok(()))
        .unwrap();
    let mut updated = selection;
    updated.items[0].revision.0 = 2;
    assert!(read(&store, &updated).is_err());
    let fresh = resolve(&store, file);
    assert!(read(&store.with_evidence(fresh), &updated).is_ok());
}
