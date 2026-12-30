//! Resolve references only for the current authenticated chat request.
use super::*;
use aleph_protocol::workbench::selection::Selection;

/// Persist only `source`. The rendered cells belong to this authorized read.
pub(in crate::gateway::handlers) struct ResolvedSelection {
    pub(in crate::gateway::handlers) source: Selection,
    pub(in crate::gateway::handlers) model_input: String,
}

pub(in crate::gateway::handlers) async fn read_selection(
    store: &dyn SessionStore,
    key: &SessionKey,
    selection: Selection,
) -> Result<ResolvedSelection, Error> {
    let origin = crate::gateway::server::connection::dispatch::current_panel_shell_origin()
        .ok_or(Error::Denied)?;
    if crate::gateway::caller_identity::current_session_control_user().as_deref()
        != Some(origin.user_id())
        || !matches!(
            current_caller_role().as_deref(),
            Some("operator" | "member")
        )
        || crate::tools::turn_context::current_turn_context().is_some()
    {
        return Err(Error::Denied);
    }
    let origin = answer_sheet_origin(origin)?;
    let lease = workbench::acquire().map_err(unavailable)?;
    read_from(store, key, selection, &origin, &lease).await
}

async fn read_from(
    store: &dyn SessionStore,
    key: &SessionKey,
    selection: Selection,
    origin: &PanelShellOrigin,
    lease: &workbench::Lease,
) -> Result<ResolvedSelection, Error> {
    if !key.is_interactive() || key.is_tool_operation() {
        return Err(Error::Denied);
    }
    let instance = selection
        .items
        .first()
        .ok_or(Error::Invalid)?
        .session_instance
        .clone();
    let _permit = lease.enter().await;
    let session = key.to_key_string();
    let meta = store
        .get_metadata(key)
        .await
        .map_err(unavailable)?
        .ok_or(Error::Denied)?;
    if meta.key != session {
        return Err(Error::Denied);
    }
    let mut access = authorize(&meta, origin.user_id().into(), session)?;
    access.actions = [Action::Read].into();
    let (_, _, witness) = answer_guard(
        store,
        key,
        origin,
        lease,
        InstanceCheck::VerifySheet(&instance, &access),
    )
    .await?;
    let witness = witness.ok_or(Error::Denied)?;
    let sources = origin.source_access();
    let resolved = tokio::task::spawn_blocking(move || -> Result<_, Error> {
        let path = crate::utils::paths::get_data_dir()
            .map_err(unavailable)?
            .join("workbench.db");
        let model_input = Store::open_selection(&path, sources)?
            .read_selection(&access, &instance, &selection)?;
        Ok(ResolvedSelection {
            source: selection,
            model_input,
        })
    })
    .await
    .map_err(unavailable)??;
    // SQLite may have waited. Pin the original session and membership at disclosure.
    lease.validate().map_err(unavailable)?;
    let _authority = origin.try_effect_guard().map_err(|_| Error::Denied)?;
    let _live = witness
        .try_pin_for_panel(origin.user_id())
        .ok_or(Error::Denied)?;
    Ok(resolved)
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn selection_requires_live_session_instance_and_workbench_lease() {
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{
        security::store::OWNER_USER_ID,
        server::connection::dispatch::workbench_test_origin_with_features,
        session_manager::SessionState,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    };
    use aleph_protocol::system_hello::Feature;
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        tree.clone(),
    );
    host.mount_gateway_resources().unwrap();
    let lease = workbench::Lease::capture(&host).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sessions = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: dir.path().into(),
        ..Default::default()
    })
    .unwrap();
    let key = SessionKey::main("selection");
    let session = key.to_key_string();
    let meta = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let access = authorize(&meta, OWNER_USER_ID.into(), session.clone()).unwrap();
    let instance = sessions.workbench_instance(&key).await.unwrap();
    let peer = workbench_test_origin_with_features(
        "selection",
        vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
            Feature::WorkspaceSheetV1,
        ],
    )
    .await;
    let origin = answer_sheet_origin(peer).unwrap();
    let source = json!({"session":session,"kind":"sheet","id":"qa-sheet"});
    let doc = serde_json::from_value(json!({
        "key": source, "revision":"0", "body":{
            "kind":"sheet", "rows":["r1"], "columns":["c1"], "cells":{"r1":{"c1":"chosen"}}
        }
    }))
    .unwrap();
    Store::open(
        crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db"),
    )
    .unwrap()
    .create(&access, doc, "seed")
    .unwrap();
    let pick: Selection = serde_json::from_value(json!({"version":1,"items":[{
        "key":source, "revision":"1", "session_instance":instance,
        "component":"grid", "range":{"type":"cells","rows":["r1"],"columns":["c1"]}
    }]}))
    .unwrap();
    let read = |s| read_from(&sessions, &key, s, &origin, &lease);
    assert!(read_selection(&sessions, &key, pick.clone()).await.is_err());
    let resolved = read(pick.clone()).await.unwrap();
    assert_eq!(resolved.source, pick);
    assert!(resolved.model_input.contains("chosen"));
    let mut stale = pick.clone();
    stale.items[0].session_instance = "other".into();
    assert!(read(stale).await.is_err());
    assert!(tree.revoke(&workbench::id()));
    assert!(read(pick.clone()).await.is_err());
    sessions
        .set_state(&key, SessionState::Stopped)
        .await
        .unwrap();
    assert!(sessions
        .capture_workbench_session(&key, &instance)
        .await
        .is_none());
    host.close_and_await().await;
}
