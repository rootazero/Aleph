use super::*;
use crate::workbench::{ApplicationView, SummaryQuery};
use aleph_protocol::workbench::{catalog::valid_id, ResourceKey, Revision};

pub(super) const METHOD: &str = "workbench.application";

pub(super) struct Request {
    pub(super) session: String,
    pub(super) instance: String,
    query: Query,
}

enum Query {
    Heads(Option<String>),
    Exact(ResourceKey, Revision),
    Versions(ResourceKey, Option<Revision>),
}

fn take<T: serde::de::DeserializeOwned>(
    fields: &mut serde_json::Map<String, Value>,
    name: &str,
) -> Result<T, Error> {
    serde_json::from_value(fields.remove(name).ok_or(Error::Invalid)?).map_err(|_| Error::Invalid)
}

fn revision(value: Revision) -> Result<Revision, Error> {
    (1..=i64::MAX as u64)
        .contains(&value.0)
        .then_some(value)
        .ok_or(Error::Invalid)
}

fn check_id(id: &str) -> Result<(), Error> {
    (id.len() <= 64 && valid_id(id))
        .then_some(())
        .ok_or(Error::Invalid)
}

impl Request {
    pub(super) fn parse(mut params: Value) -> Result<Self, Error> {
        let fields = params.as_object_mut().ok_or(Error::Invalid)?;
        let action: String = take(fields, "action")?;
        let session: String = take(fields, "session")?;
        let instance: String = take(fields, "instance")?;
        if session.trim().is_empty() || instance.trim().is_empty() || instance.len() > 256 {
            return Err(Error::Invalid);
        }
        let query = match action.as_str() {
            "summary" if !fields.contains_key("key") => {
                let after: Option<String> = fields
                    .contains_key("after")
                    .then(|| take(fields, "after"))
                    .transpose()?;
                if let Some(id) = &after {
                    check_id(id)?;
                }
                Query::Heads(after)
            }
            "summary" | "versions" => {
                // Serde also accepts structs as arrays and unit variants as maps.
                let key = fields
                    .get("key")
                    .and_then(Value::as_object)
                    .ok_or(Error::Invalid)?;
                if key.get("kind").and_then(Value::as_str) != Some("application") {
                    return Err(Error::Invalid);
                }
                let key: ResourceKey = take(fields, "key")?;
                if key.session != session {
                    return Err(Error::Invalid);
                }
                check_id(&key.id)?;
                if action == "summary" {
                    Query::Exact(key, revision(take(fields, "revision")?)?)
                } else {
                    let before = fields
                        .contains_key("before")
                        .then(|| revision(take(fields, "before")?))
                        .transpose()?;
                    Query::Versions(key, before)
                }
            }
            "start" | "frame" | "input" | "pause" | "resume" | "stop" | "review" | "confirm"
            | "receipt" => {
                return Err(Error::Unavailable(
                    "application lifecycle unavailable".into(),
                ))
            }
            _ => return Err(Error::Invalid),
        };
        if !fields.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            session,
            instance,
            query,
        })
    }

    pub(super) fn execute<G>(
        &self,
        store: &Store,
        access: &Access,
        local: bool,
        current: impl FnOnce() -> Result<G, Error>,
    ) -> Result<Value, Error> {
        let query = match &self.query {
            Query::Heads(after) => SummaryQuery::Heads(after.as_deref()),
            Query::Exact(key, revision) => SummaryQuery::Exact(key, *revision),
            Query::Versions(key, before) => SummaryQuery::Versions(key, *before),
        };
        let view = ApplicationView {
            negotiated: true,
            local,
            support: Default::default(),
        };
        let items = store.app_summaries(access, &self.instance, view, query, current)?;
        Ok(json!({"session_instance":self.instance,"items":items}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_budget_counts_raw_frame_and_envelope_id() {
        let limit = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
        let mut request = JsonRpcRequest::new(
            "workbench.application",
            Some(json!({"action":"summary","session":"应用","instance":"live"})),
            Some(json!("")),
        );
        let mut raw = serde_json::to_string(&request).unwrap();
        let room = limit - raw.len();
        raw.push_str(&" ".repeat(room));
        assert!(check_desktop_request(&request, &raw).is_ok());
        raw.push(' ');
        assert!(matches!(
            check_desktop_request(&request, &raw),
            Err(Error::TooLarge)
        ));
        request.id = Some(json!("x".repeat(room)));
        assert!(check_panel_request(&request).is_ok());
        request.id = Some(json!("x".repeat(room + 1)));
        assert!(matches!(
            check_panel_request(&request),
            Err(Error::TooLarge)
        ));
        let response = JsonRpcResponse::success(request.id, json!({"items":["x".repeat(256)]}));
        assert!(matches!(
            check_panel_response(&response, true),
            Err(Error::TooLarge)
        ));
    }
    #[test]
    fn application_read_rechecks_authority_in_store() {
        let store = Store::open(":memory:")
            .unwrap()
            .with_source_access(Default::default());
        let access = Access {
            subject: "owner".into(),
            session: "session".into(),
            project: None,
            actions: [crate::workbench::Action::Read].into(),
        };
        let request =
            Request::parse(json!({"action":"summary","session":"session","instance":"live"}))
                .unwrap();
        assert_eq!(
            request.execute(&store, &access, true, || Ok(())).unwrap(),
            json!({"session_instance":"live","items":[]})
        );
        assert!(matches!(
            request.execute(&store, &access, true, || Err::<(), _>(Error::Denied)),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn application_strict_read_shapes() {
        let base = json!({"action":"summary","session":"session","instance":"live"});
        let key = json!({"kind":"application","id":"chart","session":"session"});
        let parse = |extra: Value| {
            let mut params = base.clone();
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            Request::parse(params)
        };
        for extra in [
            json!({}),
            json!({"after":"chart"}),
            json!({"key":key,"revision":"1"}),
            json!({"action":"versions","key":key}),
            json!({"action":"versions","key":key,"before":"2"}),
        ] {
            assert!(parse(extra).is_ok());
        }
        for extra in [
            json!({"key":["session","application","chart"],"revision":"1"}),
            json!({"key":{"session":"session","kind":{"application":null},"id":"chart"},"revision":"1"}),
            json!({"after":null}),
            json!({"after":"bad/id"}),
            json!({"key":key}),
            json!({"revision":"1"}),
            json!({"action":"versions"}),
            json!({"action":"versions","key":key,"before":null}),
            json!({"action":"versions","key":key,"revision":"2"}),
            json!({"key":key,"revision":"1","after":"chart"}),
            json!({"evidence":{}}),
            json!({"local":true}),
            json!({"support":{}}),
            json!({"negotiated":true}),
            json!({"session":1}),
            json!({"instance":" "}),
            json!({"action":"other"}),
        ] {
            assert!(
                matches!(parse(extra.clone()), Err(Error::Invalid)),
                "{extra}"
            );
        }
        for rev in [
            json!(1),
            json!("0"),
            json!("01"),
            json!("9223372036854775808"),
        ] {
            assert!(parse(json!({"key":key,"revision":rev})).is_err());
            assert!(parse(json!({"action":"versions","key":key,"before":rev})).is_err());
        }
        for (field, value) in [("session", "other"), ("kind", "sheet"), ("id", "bad/id")] {
            let mut bad = key.clone();
            bad[field] = json!(value);
            assert!(parse(json!({"key":bad,"revision":"1"})).is_err());
        }
        assert!(Request::parse(json!([])).is_err());
        for action in [
            "start", "frame", "input", "pause", "resume", "stop", "review", "confirm", "receipt",
        ] {
            assert!(matches!(
                parse(json!({"action":action})),
                Err(Error::Unavailable(_))
            ));
        }
    }
}

// Full Core exercises the actual caller and session task locals.
#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn application_handler_requires_live_instance_grant_and_session_control() {
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{
        caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
        security::store::OWNER_USER_ID,
        server::connection::dispatch::workbench_test_origin_with_features,
        session_manager::SessionState,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    };
    use aleph_protocol::system_hello::Feature::*;
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    host.mount_gateway_resources().unwrap();
    crate::capability::projection_host::set_projection_host(host.clone());
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("application");
    crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let instance = sessions.workbench_instance(&key).await.unwrap();
    let features = vec![
        WorkspaceAppsV1,
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
    ];
    let peer = workbench_test_origin_with_features("apps", features.clone()).await;
    let read = |origin: PanelShellOrigin, verified: bool, params: Value| {
        let user = Some(OWNER_USER_ID.to_owned());
        let catalog = origin.catalog_access();
        let request = JsonRpcRequest::new(METHOD, Some(params), Some(json!(1)));
        PANEL.scope(
            (origin, false, false, false, false, false, catalog),
            CALLER_ROLE.scope(
                Some("operator".into()),
                CALLER_USER.scope(
                    user.clone(),
                    CALLER_VERIFIED_USER.scope(
                        if verified { user } else { None },
                        handle(request, sessions.clone()),
                    ),
                ),
            ),
        )
    };
    let params = json!({"action":"summary","session":key.to_key_string(),"instance":instance});
    assert_eq!(
        read(peer.clone(), true, params.clone()).await.result,
        Some(json!({"session_instance":instance,"items":[]}))
    );
    assert!(read(peer.clone(), false, params.clone()).await.is_error());
    let mut wrong = params.clone();
    wrong["instance"] = json!("old");
    assert!(read(peer.clone(), true, wrong).await.is_error());
    for i in 0..features.len() {
        let mut subset = features.clone();
        subset.remove(i);
        let limited = workbench_test_origin_with_features("limited", subset).await;
        assert!(read(limited, true, params.clone()).await.is_error());
    }
    let oversize = JsonRpcRequest::new(
        METHOD,
        Some(params.clone()),
        Some(json!("x".repeat(
            aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
        ))),
    );
    let denied = handle(oversize, sessions.clone()).await;
    assert!(denied.is_error());
    assert!(denied.id.is_none());
    assert!(check_panel_response(&denied, true).is_ok());
    let mut mixed = params.clone();
    mixed["evidence"] = json!({});
    assert_eq!(
        read(peer.clone(), true, mixed).await.error.unwrap().code,
        INVALID_PARAMS
    );
    sessions
        .set_state(&key, SessionState::Stopped)
        .await
        .unwrap();
    assert!(read(peer, true, params).await.is_error());
}
