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
        if command_kind(&command) != Some(ResourceKind::Surface) {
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
    plan: Plan,
    load: impl std::future::Future<
        Output = Result<crate::session::store::RecoveryEvents, crate::session::SessionError>,
    >,
) -> Result<(crate::workbench::evidence::Snapshot, RecoveryCut), Error> {
    drop(guard);
    let snapshot = load
        .await
        .map_err(|_| Error::Unavailable("session history".into()))?;
    let keys = plan.keys();
    let cards = super::super::chat::history_evidence(session, &snapshot, &keys);
    let cut = snapshot.cut.ok_or(Error::Denied)?;
    Ok((plan.resolve(cut.retirement_generation, cards)?, cut))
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
        let result = resolve(permit.clone().lock_owned().await, session, plan, async {
            let _other = permit
                .try_lock()
                .expect("unrelated request can enter during history");
            Ok(RecoveryEvents {
                cut,
                ..Default::default()
            })
        })
        .await;
        match cut {
            None => assert!(matches!(result, Err(Error::Denied))),
            Some(expected) => assert_eq!(result.unwrap().1, expected),
        }
    }
}
