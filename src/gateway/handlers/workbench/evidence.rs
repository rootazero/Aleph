use super::*;
use crate::session::replay::RecoveryCut;
use crate::workbench::evidence::{Owner, Plan};

pub(super) struct Request {
    pub(super) instance: String,
    owners: Option<Vec<Owner>>,
}

impl Request {
    pub(super) fn parse(method: &str, mut params: Value) -> Result<(Command, Self), Error> {
        let fields = params.as_object_mut().ok_or(Error::Invalid)?;
        let Some(Value::String(instance)) = fields.remove("session_instance") else {
            return Err(Error::Invalid);
        };
        if instance.trim().is_empty() {
            return Err(Error::Invalid);
        }
        let owners = match (method, fields.remove("evidence")) {
            ("workbench.create", Some(Value::Array(owners))) if !owners.is_empty() => {
                Some(serde_json::from_value(Value::Array(owners)).map_err(|_| Error::Invalid)?)
            }
            ("workbench.get", Some(Value::Bool(true)))
                if fields.remove("presentation") == Some(json!("editor")) =>
            {
                None
            }
            ("workbench.apply", Some(Value::Bool(true))) => None,
            _ => return Err(Error::Invalid),
        };
        let command = parse(method, params)?;
        if command_kind(&command)? != Some(ResourceKind::Surface) {
            return Err(Error::Denied);
        }
        Ok((command, Self { instance, owners }))
    }

    pub(super) fn plan(
        &mut self,
        store: &Store,
        access: &Access,
        command: &Command,
    ) -> Result<Plan, Error> {
        let (key, create) = match command {
            Command::Create { document, .. } => (
                &document.key,
                Some((document, self.owners.take().ok_or(Error::Invalid)?)),
            ),
            Command::Apply { edit } => (&edit.key, None),
            Command::Get { key } => (key, None),
            _ => return Err(Error::Invalid),
        };
        store.plan_evidence(access, key, &self.instance, create)
    }
}

pub(super) async fn resolve(
    guard: tokio::sync::OwnedMutexGuard<()>,
    session: &str,
    plans: Vec<Plan>,
    load: impl std::future::Future<
        Output = Result<crate::session::store::RecoveryEvents, crate::session::SessionError>,
    >,
) -> Result<(Vec<crate::workbench::evidence::Snapshot>, RecoveryCut), Error> {
    drop(guard);
    let snapshot = load
        .await
        .map_err(|_| Error::Unavailable("session history".into()))?;
    let cut = snapshot.cut.ok_or(Error::Denied)?;
    let mut resolved = Vec::with_capacity(plans.len());
    for plan in plans {
        let keys = plan.keys();
        let cards = super::super::chat::history_evidence(session, &snapshot, &keys);
        resolved.push(plan.resolve(cut.retirement_generation, cards)?);
    }
    Ok((resolved, cut))
}

#[tokio::test]
async fn evidence_releases_permit_before_history_and_preserves_the_recovery_cut() {
    use crate::session::store::RecoveryEvents;
    let session = "agent:alice:main";
    let key = json!({"session":session,"kind":"surface","id":"review"});
    let get = json!({"key":key,"session_instance":"i","presentation":"editor","evidence":true});
    assert!(Request::parse("workbench.get", get.clone()).is_ok());
    for field in ["session_instance", "presentation", "evidence"] {
        let mut invalid = get.clone();
        invalid.as_object_mut().unwrap().remove(field);
        assert!(Request::parse("workbench.get", invalid).is_err());
    }
    let params = json!({
        "session_instance":"i", "request_id":"new",
        "evidence":[{"session":session,"run":"run","message":"request","call":"call"}],
        "document":{"key":key,"revision":"0","body":{
            "kind":"surface", "catalog_version":2, "surface_kind":"dashboard", "complete":true,
            "inputs":{}, "layout":[{"id":"test"}],
            "components":[{"type":"embed","id":"test","role":"verification","reference":"r"}],
            "references":[{"id":"r","key":{"kind":"evidence","session":session,"id":"request"},"revision":"7"}]
        }}
    });
    let access = Access {
        session: session.into(),
        subject: "alice".into(),
        project: None,
        actions: [Action::Read, Action::Create].into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let db = Store::open(dir.path().join("workbench.db"))
        .unwrap()
        .with_catalog_access(crate::workbench::CatalogAccess { v1: true, v2: true });
    let permit = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    for cut in [
        None,
        Some(RecoveryCut {
            head: 7,
            retirement_generation: 4,
        }),
        Some(RecoveryCut {
            head: 8,
            retirement_generation: 4,
        }),
    ] {
        let (command, mut request) = Request::parse("workbench.create", params.clone()).unwrap();
        let plan = request.plan(&db, &access, &command).unwrap();
        let second = Request::parse("workbench.create", params.clone())
            .unwrap()
            .1
            .plan(&db, &access, &command)
            .unwrap();
        let result = resolve(
            permit.clone().lock_owned().await,
            session,
            vec![plan, second],
            async {
                let _other = permit
                    .try_lock()
                    .expect("unrelated request can enter during history");
                Ok(RecoveryEvents {
                    cut,
                    ..Default::default()
                })
            },
        )
        .await;
        match cut {
            None => assert!(matches!(result, Err(Error::Denied))),
            Some(expected) => {
                let (snapshots, actual) = result.unwrap();
                assert_eq!(snapshots.len(), 2);
                assert_eq!(actual, expected);
            }
        }
    }
}

#[test]
fn evidence_desktop_request_counts_the_encoded_rpc_envelope() {
    let limit = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
    let ops: Vec<_> = (0..16)
        .map(|i| json!({"op":"set_input", "id":format!("note{i}"), "value":"\n".repeat(32000)}))
        .collect();
    let mut request = JsonRpcRequest::new(
        "workbench.apply",
        Some(json!({
            "session_instance":"instance", "evidence":true, "edit":{
                "key":{"kind":"surface","session":"session","id":"review"},
                "base_revision":"1","request_id":"req","ops":ops
            }
        })),
        Some(json!("id")),
    );
    let padding = limit - serde_json::to_vec(&request).unwrap().len();
    request.id = Some(json!("x".repeat(padding + 2)));
    assert!(check_panel_request(&request).is_ok());
    request.id = Some(json!("x".repeat(padding + 3)));
    let wire = serde_json::to_string(&request).unwrap();
    assert!(aleph_client::local_ipc::parse_payload(&wire).is_ok());
    assert!(Request::parse(&request.method, request.params.clone().unwrap()).is_ok());
    assert!(serde_json::to_vec(&request.params).unwrap().len() < limit);
    assert!(matches!(
        check_panel_request(&request),
        Err(Error::TooLarge)
    ));
    request
        .params
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("evidence");
    request.id = Some(json!("x".repeat(padding + 64)));
    assert!(check_panel_request(&request).is_ok());
}

#[test]
fn evidence_editor_response_counts_live_diff_and_actual_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("workbench.db"))
        .unwrap()
        .with_catalog_access(crate::workbench::CatalogAccess { v1: true, v2: true });
    let access = Access {
        session: "s".into(),
        subject: "alice".into(),
        project: None,
        actions: [Action::Read, Action::Create].into(),
    };
    let doc:Document=serde_json::from_value(json!({
        "key":{"session":"s","kind":"surface","id":"review"},"revision":"0",
        "body":{"kind":"surface","catalog_version":2,"surface_kind":"dashboard","complete":true,
            "layout":[{"id":"diff"},{"id":"note"}],"inputs":{},
            "components":[{"type":"embed","id":"diff","role":"diff","reference":"r"},{"type":"input","id":"note","label":"Note"}],
            "references":[{"id":"r","key":{"kind":"evidence","session":"s","id":"request"},"revision":"7"}]}
    })).unwrap();
    let owner = serde_json::from_value(
        json!({"session":"s","message":"request","run":"run","call":"call"}),
    )
    .unwrap();
    let plan = store
        .plan_evidence(&access, &doc.key, "instance", Some((&doc, vec![owner])))
        .unwrap();
    let keys = plan.keys();
    let lines = vec![json!({"tag":"add","text":"\n".repeat(32000)}); 16];
    let card=serde_json::from_value(json!({
        "name":"file_edit","status":"succeeded","observed_through":8,"delivery_missing":false,
        "request_row_id":"request","run_id":"run","call_id":"call","evidence_revision":"7",
        "presentation":{"kind":"file_changes","changes":[{"kind":"modified","path":"src/a.rs","added":16,"removed":0,
            "hunks":[{"old_start":1,"new_start":1,"lines":lines}],"versions":{"before":"a".repeat(64),"after":"b".repeat(64)}}]}
    })).unwrap();
    let proof = plan.resolve(1, vec![(&keys[0], card)]).unwrap();
    let mut store = store.with_evidence(proof);
    let mut large = doc.clone();
    let Body::Surface(surface) = &mut large.body else {
        panic!()
    };
    surface.inputs.insert("note".into(), "a".repeat(32000));
    assert!(matches!(
        store.create(&access, large, "new"),
        Err(Error::TooLarge)
    ));
    store.create(&access, doc.clone(), "new").unwrap();
    let editor = surface_editor(&store, &access, &doc.key, "instance", None).unwrap();
    assert_eq!(
        editor["sources"][0]["changes"][0]["hunks"][0]["lines"],
        json!(lines)
    );
    let mut response = JsonRpcResponse::success(Some(json!("short")), editor);
    check_panel_response(&response, true).unwrap();
    response.id = Some(json!("x".repeat(32000)));
    assert!(matches!(
        check_panel_response(&response, true),
        Err(Error::TooLarge)
    ));
}
