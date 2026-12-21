//! Both transports and the registered tool resolve current Core authority here.
use crate::{
    capability::workbench,
    gateway::{
        caller_identity::{current_caller_role, current_caller_user},
        protocol::{
            JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS, REVISION_CONFLICT, SERVICE_UNAVAILABLE,
        },
        router::SessionKey,
        server::connection::dispatch::PanelShellOrigin,
        session_store::SessionStore,
        visibility,
    },
    sandbox::shell_lifecycle::ShellEffectDenied,
    sync_primitives::Arc,
    workbench::{Access, Action, Command, DocumentCall, Store, WorkbenchError as Error},
};
use aleph_protocol::workbench::{Document, Presentation, PresentedDocument, ResourceKind};
use serde_json::{json, Value};

tokio::task_local! { pub(crate) static PANEL: (PanelShellOrigin, bool, bool,bool); }

fn parse(method: &str, mut params: Value) -> Result<Command, Error> {
    let action = method.strip_prefix("workbench.").ok_or(Error::Invalid)?;
    if params
        .as_object_mut()
        .ok_or(Error::Invalid)?
        .insert("action".into(), action.into())
        .is_some()
    {
        return Err(Error::Invalid);
    }
    serde_json::from_value(params).map_err(|_| Error::Invalid)
}

enum PanelRequest {
    Design {
        canvases: Arc<crate::canvas::CanvasStore>,
        link: Option<(String, String)>,
    },
    Directory,
    Document(Presentation),
    Write(String),
}

fn parse_panel(
    method: &str,
    mut params: Value,
    sheets: bool,
) -> Result<(Command, Option<PanelRequest>), Error> {
    let fields = params.as_object_mut().ok_or(Error::Invalid)?;
    let request = match method {
        "workbench.get" => fields
            .remove("presentation")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid)?
            .map(PanelRequest::Document),
        "workbench.list"
            if sheets && fields.get("presentation").and_then(Value::as_str) == Some("editor") =>
        {
            fields.remove("presentation");
            Some(PanelRequest::Directory)
        }
        "workbench.create" | "workbench.apply" | "workbench.import" | "workbench.export"
            if sheets =>
        {
            let Some(Value::String(instance)) = fields.remove("session_instance") else {
                return Err(Error::Invalid);
            };
            if instance.trim().is_empty() {
                return Err(Error::Invalid);
            }
            Some(PanelRequest::Write(instance))
        }
        _ => None,
    };
    Ok((parse(method, params)?, request))
}

fn preview(document: &Document) -> Result<String, Error> {
    crate::workbench::formats::render_body(document, 1024 * 1024)
}

pub async fn handle(request: JsonRpcRequest, store: Arc<dyn SessionStore>) -> JsonRpcResponse {
    handle_directory(request, store, None).await
}

pub async fn handle_directory(
    request: JsonRpcRequest,
    store: Arc<dyn SessionStore>,
    canvases: Option<Arc<crate::canvas::CanvasStore>>,
) -> JsonRpcResponse {
    let id = request.id;
    let result = async {
        let (origin, sheets, design, documents) =
            PANEL.try_with(Clone::clone).map_err(|_| Error::Denied)?;
        if current_caller_user().as_deref() != Some(origin.user_id())
            || !matches!(
                current_caller_role().as_deref(),
                Some("operator" | "member")
            )
            || crate::tools::turn_context::current_turn_context().is_some()
        {
            return Err(Error::Denied);
        }
        let mut params = request.params.unwrap_or_default();
        let (command, presentation) = if params.get("presentation").and_then(Value::as_str)
            == Some("design_draft")
        {
            if !design {
                return Err(Error::Denied);
            }
            let canvases = canvases.ok_or(Error::Denied)?;
            let fields = params.as_object_mut().ok_or(Error::Invalid)?;
            fields.remove("presentation");
            let link = match request.method.as_str() {
                "workbench.list" => None,
                "workbench.create" => {
                    let Some(Value::String(id)) = fields.remove("canvas_id") else {
                        return Err(Error::Invalid);
                    };
                    let Some(Value::String(instance)) = fields.remove("session_instance") else {
                        return Err(Error::Invalid);
                    };
                    Some((id, instance))
                }
                _ => return Err(Error::Invalid),
            };
            (
                parse("workbench.list", params)?,
                Some(PanelRequest::Design { canvases, link }),
            )
        } else {
            let (command, presentation) =
                parse_panel(&request.method, params, sheets || documents)?;
            let kind = match &command {
                Command::Import { key, .. }
                | Command::Export { key, .. }
                | Command::Get { key }
                | Command::Receipt { key, .. } => Some(key.kind),
                Command::Apply { edit } => Some(edit.key.kind),
                Command::Create { document, .. } => Some(document.key.kind),
                Command::List { .. } => None,
            };
            if matches!(command, Command::Import { .. } | Command::Export { .. })
                && (!matches!(presentation, Some(PanelRequest::Write(_)))
                    || kind == Some(ResourceKind::Sheet) && !sheets)
            {
                return Err(Error::Denied);
            }
            if kind == Some(ResourceKind::Document) && !documents
                || kind == Some(ResourceKind::Sheet)
                    && !sheets
                    && documents
                    && matches!(command, Command::Apply { .. } | Command::Create { .. })
            {
                return Err(Error::Denied);
            }
            (command, presentation)
        };
        let mut result = execute(
            store,
            command,
            origin.user_id().to_owned(),
            Some(origin),
            None,
            presentation,
        )
        .await?;
        if !documents && request.method == "workbench.list" {
            let keys = if result.is_array() {
                Some(&mut result)
            } else {
                result.get_mut("keys")
            };
            if let Some(keys) = keys.and_then(Value::as_array_mut) {
                keys.retain(|key| key["kind"] != "document");
            }
            if let Some(exports) = result.get_mut("exports").and_then(Value::as_array_mut) {
                exports.retain(|r| r["key"]["kind"] != "document");
            }
        }
        Ok(result)
    }
    .await;
    match result {
        Ok(value) => JsonRpcResponse::success(id, value),
        Err(Error::Denied | Error::NotFound) => visibility::not_found_response(id),
        Err(Error::Conflict { current }) => JsonRpcResponse::error_with_data(
            id,
            REVISION_CONFLICT,
            "revision conflict",
            json!({"revision":current}),
        ),
        Err(Error::Database(_) | Error::Encoding(_)) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, "workbench storage unavailable")
        }
        Err(e @ Error::Unavailable(_)) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, e.to_string())
        }
        Err(e) => JsonRpcResponse::error(id, INVALID_PARAMS, e.to_string()),
    }
}

pub(crate) async fn agent(store: Arc<dyn SessionStore>, command: Command) -> Result<Value, Error> {
    let turn = crate::tools::turn_context::current_turn_context().ok_or(Error::Denied)?;
    if turn.session_key.to_key_string() != command.session()
        || turn.run_id.is_empty()
        || !matches!(turn.caller_role.as_deref(), Some("member" | "operator"))
    {
        return Err(Error::Denied);
    }
    let actor = visibility::ambient_principal().ok_or(Error::Denied)?;
    execute(store, command, actor, None, Some(turn.run_id), None).await
}

pub(crate) async fn link_design(
    store: Arc<dyn SessionStore>,
    canvases: Arc<crate::canvas::CanvasStore>,
    id: String,
    instance: String,
) -> Result<(), Error> {
    let turn = crate::tools::turn_context::current_turn_context().ok_or(Error::Denied)?;
    if turn.run_id.is_empty() || !matches!(turn.caller_role.as_deref(), Some("member" | "operator"))
    {
        return Err(Error::Denied);
    }
    let actor = visibility::ambient_principal().ok_or(Error::Denied)?;
    execute(
        store,
        Command::List {
            session: turn.session_key.to_key_string(),
        },
        actor,
        None,
        Some(turn.run_id),
        Some(PanelRequest::Design {
            canvases,
            link: Some((id, instance)),
        }),
    )
    .await
    .map(|_| ())
}

fn unavailable(e: impl std::fmt::Debug) -> Error {
    Error::Unavailable(format!("{e:?}"))
}

async fn execute(
    store: Arc<dyn SessionStore>,
    command: Command,
    actor: String,
    origin: Option<PanelShellOrigin>,
    run: Option<String>,
    presentation: Option<PanelRequest>,
) -> Result<Value, Error> {
    let lease = workbench::acquire().map_err(unavailable)?;
    let key = SessionKey::from_key_string(command.session())
        .filter(|key| !key.is_tool_operation() && key.to_key_string() == command.session())
        .ok_or(Error::Denied)?;
    // Re-read session authority after waiting for any previous transaction or purge.
    let guard = lease.enter().await;
    let meta = store
        .get_metadata(&key)
        .await
        .map_err(|_| Error::Denied)?
        .ok_or(Error::Denied)?;
    let access = authorize(&meta, actor.clone(), key.to_key_string())?;
    // Keep the deletion permit across the witness read and the entire store operation.
    let session = access.session.clone();
    let (lease, guard, mut documents, needs_instance) = tokio::task::spawn_blocking(move || {
        lease.validate().map_err(unavailable)?;
        let path = crate::utils::paths::get_data_dir()
            .map_err(unavailable)?
            .join("workbench.db");
        let documents = Store::open(path)?;
        let needs_instance = documents.needs_instance(&session)?;
        Ok::<_, Error>((lease, guard, documents, needs_instance))
    })
    .await
    .map_err(unavailable)??;
    let instance =
        if needs_instance || presentation.is_some() || matches!(command, Command::Import { .. }) {
            Some(store.workbench_instance(&key).await.map_err(unavailable)?)
        } else {
            None
        };
    if let Some(PanelRequest::Write(expected)) = &presentation {
        if instance.as_ref() != Some(expected) {
            return Err(Error::Invalid);
        }
    }
    // A directory entry only discovers a canvas. The document stays in CanvasStore.
    let design = if let Some(PanelRequest::Design { canvases, link }) = &presentation {
        let viewer = if origin.is_some() {
            visibility::visible_owner_filter()
        } else {
            visibility::ambient_actor()
        };
        let mut visible = std::collections::HashMap::new();
        if let Some((id, expected)) = link {
            if expected.is_empty() || instance.as_ref() != Some(expected) {
                return Err(Error::Invalid);
            }
            let doc = canvases.get(id).await.map_err(|_| Error::Denied)?;
            visible.insert(doc.id, (doc.owner_user_id, doc.project_id));
        } else {
            for entry in canvases.list_entries().await.map_err(unavailable)? {
                visible.insert(entry.row.id, (entry.owner_user_id, entry.row.project_id));
            }
        }
        Some((visible, viewer))
    } else {
        None
    };
    let live = if matches!(presentation, Some(PanelRequest::Directory)) {
        let artifacts = crate::artifacts::ArtifactStore::shared().ok_or(Error::Denied)?;
        artifacts
            .list(&access.session)
            .await
            .map_err(unavailable)?
            .into_iter()
            .filter(|record| {
                record.session_key == access.session
                    && record.origin == crate::artifacts::ArtifactOrigin::Deliverable
            })
            .map(|record| record.id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let access_project = access.project.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        lease
            .with_current(|| {
                let current = || {
                    // Wait only for authority on this blocking worker, never replay a document call.
                    let mut backoff_ms = [1, 2, 4, 8, 16].into_iter();
                    loop {
                        lease.validate().map_err(unavailable)?;
                        if access_project.as_ref().is_some_and(|project| {
                            !crate::projects::roster::is_member(project, &actor)
                        }) {
                            return Err(Error::Denied);
                        }
                        let Some(origin) = &origin else {
                            return Ok(None);
                        };
                        match origin.try_effect_guard() {
                            Ok(guard) => return Ok(Some(guard)),
                            Err(ShellEffectDenied::Busy) => {
                                let Some(delay) = backoff_ms.next() else {
                                    return Err(unavailable(ShellEffectDenied::Busy));
                                };
                                std::thread::sleep(std::time::Duration::from_millis(delay));
                            }
                            Err(_) => return Err(Error::Denied),
                        }
                    }
                };
                if let (Some((visible, viewer)), Some(PanelRequest::Design { link, .. })) =
                    (design, &presentation)
                {
                    let instance = instance.as_deref().ok_or(Error::Denied)?;
                    documents.retry_deletion(&access.session, Some(instance))?;
                    let allowed = |id: &str| {
                        visible.get(id).is_some_and(|(owner, project)| {
                            visibility::canvas_visible_to(
                                owner.as_deref(),
                                project.as_deref(),
                                viewer.as_deref(),
                            )
                        })
                    };
                    let id = link.as_ref().map(|(id, _)| id.as_str());
                    let mut keys = documents.design_drafts(&access, instance, id, || {
                        let guard = current()?;
                        if id.is_some_and(|id| !allowed(id)) {
                            return Err(Error::Denied);
                        }
                        Ok(guard)
                    })?;
                    keys.retain(|key| allowed(&key.id));
                    return Ok(json!({"keys":keys, "session_instance":instance}));
                }
                let can_edit = origin.is_some() && access.actions.contains(&Action::Edit);
                if matches!(presentation,Some(PanelRequest::Directory)){
                    let _authority=current()?;
                    documents.retry_deletion(&access.session,instance.as_deref())?;
                    return Ok(json!({"keys":documents.list(&access)?,"exports":documents.exports(&access,&live)?,"session_instance":instance}));
                }
                let reply = DocumentCall {
                    instance: instance.as_deref(),
                    store: &mut documents,
                    current,
                }
                .execute(access, command)?;
                if let Some(receipt) = reply.changed() {
                    crate::gateway::event_emitter::workbench::publish(receipt, run.as_deref());
                }
                if let Some(PanelRequest::Document(mode)) = presentation {
                    let crate::workbench::Reply::Document(document) = reply else {
                        return Err(Error::Invalid);
                    };
                    let preview_html = match mode {
                        Presentation::Editor => None,
                        Presentation::Preview => Some(preview(&document)?),
                    };
                    return Ok(serde_json::to_value(PresentedDocument {
                        document,
                        session_instance: instance.ok_or(Error::Invalid)?,
                        can_edit,
                        preview_html,
                    })?);
                }
                Ok(serde_json::to_value(reply)?)
            })
            .map_err(unavailable)?
    })
    .await
    .map_err(unavailable)?
}

// Keep the same host permit from metadata validation through durable cleanup.
// A missing projection host prevents document calls, but must not skip deletion.
pub(crate) struct SessionDeletion {
    _permit: Option<tokio::sync::OwnedMutexGuard<()>>,
    publication: Option<tokio::sync::OwnedMutexGuard<()>>,
    session: String,
    store: Option<Store>,
    prepared: bool,
}

impl SessionDeletion {
    pub(crate) async fn enter(key: &SessionKey) -> Self {
        let permit = match crate::capability::projection_host::projection_host() {
            Some(host) => Some(host.workbench.clone().lock_owned().await),
            None => None,
        };
        Self {
            _permit: permit,
            publication: None,
            session: key.to_key_string(),
            store: None,
            prepared: false,
        }
    }

    async fn open_existing(mut self) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let path = aleph_protocol::paths::data_dir()
                .ok_or_else(|| unavailable("missing data directory"))?
                .join("workbench.db");
            if path.try_exists().map_err(unavailable)? {
                let store = Store::open(path)?;
                if store.has_documents(&self.session)? {
                    self.store = Some(store);
                }
            }
            Ok(self)
        })
        .await
        .map_err(unavailable)?
    }

    pub(crate) async fn prepare(
        self,
        manager: &dyn SessionStore,
        key: &SessionKey,
    ) -> Result<Self, Error> {
        let mut deletion = self.open_existing().await?;
        let artifacts = crate::artifacts::ArtifactStore::shared().ok_or(Error::Denied)?;
        deletion.publication = Some(artifacts.lock_publication(&deletion.session).await);
        let ids = artifacts
            .source_ids(&deletion.session)
            .await
            .map_err(unavailable)?;
        if deletion.store.is_none() && ids.is_empty() {
            return Ok(deletion);
        }
        let instance = manager.workbench_instance(key).await.map_err(unavailable)?;
        tokio::task::spawn_blocking(move || {
            if !ids.is_empty() {
                if deletion.store.is_none() {
                    let path = crate::utils::paths::get_data_dir()
                        .map_err(unavailable)?
                        .join("workbench.db");
                    deletion.store = Some(Store::open(path)?);
                }
                deletion.store.as_mut().ok_or(Error::Denied)?.bind_sources(
                    &deletion.session,
                    &instance,
                    &ids,
                )?;
            }
            if let Some(store) = &deletion.store {
                deletion.prepared = store.prepare_deletion(&deletion.session, &instance)?;
            }
            Ok(deletion)
        })
        .await
        .map_err(unavailable)?
    }

    pub(crate) async fn finish(mut self, deleted: bool) -> Result<(), Error> {
        tokio::task::spawn_blocking(move || {
            if let Some(store) = &mut self.store {
                if deleted {
                    store.finish_deletion(&self.session)?;
                } else if self.prepared {
                    store.cancel_deletion(&self.session)?;
                }
            }
            Ok(())
        })
        .await
        .map_err(unavailable)?
    }

    // The caller confirmed metadata absence under this permit. Only recorded
    // intents can be completed. A missing key alone never authorizes a purge.
    pub(crate) async fn retry_missing(self) -> Result<(), Error> {
        let mut deletion = self.open_existing().await?;
        tokio::task::spawn_blocking(move || {
            if let Some(store) = &mut deletion.store {
                store.finish_deletion(&deletion.session)?;
            }
            Ok(())
        })
        .await
        .map_err(unavailable)?
    }
}

fn authorize(
    meta: &crate::gateway::session_store::types::SessionMetadata,
    actor: String,
    session: String,
) -> Result<Access, Error> {
    use crate::scope::ScopeId;
    if actor.trim().is_empty()
        || visibility::effective_owner(meta) != actor
        || !visibility::session_visible_to(meta, &actor)
    {
        return Err(Error::Denied);
    }
    let project = match meta.scope_id.as_deref().map(ScopeId::parse) {
        None => None,
        Some(Some(ScopeId::Personal(user))) if user == actor => None,
        Some(Some(ScopeId::Project(p))) => Some(p),
        _ => return Err(Error::Denied),
    };
    Ok(Access {
        subject: actor,
        session,
        project,
        actions: [Action::Copy, Action::Read, Action::Edit, Action::Create].into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn workbench_same_second_recreation_recovers_after_confirmation_failure_and_restart() {
        use crate::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host.clone());
        let temp = tempfile::tempdir().unwrap();
        let open = || {
            Arc::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: temp.path().into(),
                    ..Default::default()
                })
                .unwrap(),
            )
        };
        let key = SessionKey::main("workbench-recreate");
        let session = key.to_key_string();
        let store = open();
        let create_session = |store: Arc<FileSessionStore>| {
            let key = key.clone();
            async move {
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal("alice")),
                    store.get_or_create(&key),
                )
                .await
                .unwrap()
            }
        };
        let first = create_session(store.clone()).await;
        let artifacts = crate::artifacts::ArtifactStore::shared().unwrap();
        let source = artifacts
            .put(
                &session,
                None,
                crate::artifacts::ArtifactOrigin::Inbound,
                "input.csv",
                "text/csv",
                b"2,3",
            )
            .await
            .unwrap();
        let root = crate::artifacts::ArtifactStore::default_root()
            .unwrap()
            .join(crate::artifacts::encode_session_key(&session));
        let files = ["bin", "json"].map(|ext| root.join(format!("{}.{ext}", source.id)));
        let retained = files.each_ref().map(|p| std::fs::read(p).unwrap());
        let instance = store.workbench_instance(&key).await.unwrap();
        let call = |store: Arc<FileSessionStore>, command| {
            execute(
                store,
                command,
                "alice".into(),
                None,
                Some("run".into()),
                None,
            )
        };
        let held = store.lock_metadata(&session).await.unwrap();
        let directory = execute(
            store.clone(),
            Command::List {
                session: session.clone(),
            },
            "alice".into(),
            None,
            None,
            Some(PanelRequest::Directory),
        );
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), directory)
                .await
                .unwrap()
                .unwrap()["session_instance"],
            instance
        );
        let list = call(
            store.clone(),
            Command::List {
                session: session.clone(),
            },
        );
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), list)
                .await
                .unwrap()
                .unwrap(),
            json!([])
        );
        drop(held);
        let resource = json!({"session":session,"kind":"sheet","id":"s"});
        let create = parse("workbench.create",json!({
            "document":{"key":resource,"revision":"0","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{}}},
            "request_id":"original"
        })).unwrap();
        let receipt = parse(
            "workbench.receipt",
            json!({"key":resource,"request_id":"original"}),
        )
        .unwrap();
        let get = parse("workbench.get", json!({"key":resource})).unwrap();
        let original = call(store.clone(), create.clone()).await.unwrap();
        let delete = |store: Arc<FileSessionStore>| {
            crate::gateway::handlers::session::handle_delete_db(
                JsonRpcRequest::with_id(
                    "sessions.delete",
                    Some(json!({"session_key":session})),
                    json!(1),
                ),
                store,
            )
        };
        // A failed archive move keeps the original session and its draft intact.
        let archive = temp.path().join(".archive");
        std::fs::write(&archive, b"block archive").unwrap();
        assert!(delete(store.clone()).await.error.is_some());
        std::fs::remove_file(archive).unwrap();
        drop(store);
        let store = open();
        create_session(store.clone()).await;
        assert_eq!(store.workbench_instance(&key).await.unwrap(), instance);
        assert_eq!(
            call(store.clone(), receipt.clone()).await.unwrap(),
            original
        );
        assert_eq!(
            call(store.clone(), get.clone()).await.unwrap()["revision"],
            "1"
        );
        let path = crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db");
        let db = rusqlite::Connection::open(path).unwrap();
        // Deny removal inside the isolated artifact directory. Privileged runners
        // can bypass permissions, so retain the exact files for that fallback.
        #[cfg(unix)]
        let permissions = std::fs::metadata(&root).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        db.execute_batch("CREATE TRIGGER fail_confirmation BEFORE UPDATE ON pending_deletions BEGIN SELECT RAISE(ABORT,'failure'); END").unwrap();
        assert!(delete(store.clone()).await.error.is_some());
        assert!(store.get_metadata(&key).await.unwrap().is_none());
        db.execute_batch("DROP TRIGGER fail_confirmation").unwrap();
        drop(db);
        create_session(store.clone()).await;
        // Force equal timestamps regardless of how long CI spends crossing a second.
        let mut guard = store.lock_metadata(&session).await.unwrap();
        guard.existing_mut().unwrap().created_at = first.created_at;
        guard.commit().await.unwrap();
        drop(store);
        let store = open();
        assert_eq!(
            store.get_metadata(&key).await.unwrap().unwrap().created_at,
            first.created_at
        );
        assert_ne!(store.workbench_instance(&key).await.unwrap(), instance);
        std::fs::create_dir_all(&root).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&root, permissions).unwrap();
        for (path, bytes) in files.iter().zip(retained) {
            if !path.exists() {
                std::fs::write(path, bytes).unwrap();
            }
        }
        assert_eq!(
            artifacts.read(&session, &source.id).await.unwrap().1,
            b"2,3"
        );
        let import = |id: &str| {
            parse("workbench.import",json!({"key":{"session":session,"kind":"sheet","id":"imported"},"artifact_id":id,"format":"csv","request_id":"import"})).unwrap()
        };
        assert!(matches!(
            call(store.clone(), import(&source.id)).await,
            Err(Error::Denied)
        ));
        assert_eq!(
            call(
                store.clone(),
                Command::List {
                    session: session.clone()
                }
            )
            .await
            .unwrap(),
            json!([])
        );
        let new_source = artifacts
            .put(
                &key.to_key_string(),
                None,
                crate::artifacts::ArtifactOrigin::Inbound,
                "new.csv",
                "text/csv",
                b"3,4",
            )
            .await
            .unwrap();
        assert_eq!(
            call(store.clone(), import(&new_source.id)).await.unwrap()["revision"],
            "1"
        );
        assert_eq!(call(store.clone(), receipt).await.unwrap(), Value::Null);
        assert!(matches!(
            call(store.clone(), get).await,
            Err(Error::NotFound)
        ));
        let write = |command| {
            execute(
                store.clone(),
                command,
                "alice".into(),
                None,
                None,
                Some(PanelRequest::Write(instance.clone())),
            )
        };
        assert!(matches!(write(create.clone()).await, Err(Error::Invalid)));
        assert_eq!(call(store.clone(), create).await.unwrap()["revision"], "1");
        let params = json!({"edit":{"key":resource,"request_id":"late","base_revision":"1","ops":[{"op":"set_cell","row_id":"r","column_id":"c","text":"old"}]}});
        assert!(parse_panel("workbench.apply", params.clone(), true).is_err());
        let (edit, _) = parse_panel("workbench.apply", params, false).unwrap();
        assert!(matches!(write(edit).await, Err(Error::Invalid)));
        let get = parse("workbench.get", json!({"key":resource})).unwrap();
        assert_eq!(call(store.clone(), get).await.unwrap()["revision"], "1");
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn workbench_sqlite_wait_orders_write_and_replay_before_session_delete() {
        use crate::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use crate::gateway::{
            event_bus::GatewayEventBus,
            session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
        };
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host.clone());
        let bus = Arc::new(GatewayEventBus::new());
        crate::gateway::event_emitter::team_fanout::set_team_event_bus(bus.clone());
        let temp = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().into(),
                ..Default::default()
            })
            .unwrap()
            .with_event_bus(bus.clone()),
        );
        let key = SessionKey::main("workbench-delete");
        let session = key.to_key_string();
        let create=parse("workbench.create",json!({"document":{"key":{"session":session,"kind":"sheet","id":"s"},"revision":"0","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{}}},"request_id":"first"})).unwrap();
        let write = || {
            execute(
                store.clone(),
                create.clone(),
                "alice".into(),
                None,
                Some("run".into()),
                None,
            )
        };
        let db = crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db");
        Store::open(&db).unwrap();
        let lock = rusqlite::Connection::open(&db).unwrap();
        for replay in [false, true] {
            crate::scope::with_scope(
                Some(crate::scope::ScopeAttribution::personal("alice")),
                store.get_or_create(&key),
            )
            .await
            .unwrap();
            if replay {
                write().await.unwrap();
            }
            let mut events = bus.subscribe();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            let mut pending = Box::pin(write());
            let wait = std::time::Duration::from_millis(100);
            assert!(tokio::time::timeout(wait, &mut pending).await.is_err());
            assert!(host.workbench.try_lock().is_err());
            let req = JsonRpcRequest::with_id(
                "sessions.delete",
                Some(json!({"session_key":session})),
                json!(1),
            );
            let mut deleting = Box::pin(crate::gateway::handlers::session::handle_delete_db(
                req,
                store.clone(),
            ));
            assert!(tokio::time::timeout(wait, &mut deleting).await.is_err());
            assert!(store.get_metadata(&key).await.unwrap().is_some());
            lock.execute_batch("ROLLBACK").unwrap();
            let (reply, deleted) = tokio::join!(pending, deleting);
            assert_eq!(reply.unwrap()["revision"], "1");
            assert_eq!(deleted.result.unwrap()["deleted"], true);
            let mut sequence = Vec::new();
            while let Ok(raw) = events.try_recv() {
                let event: Value = serde_json::from_str(&raw).unwrap();
                if event["topic"] == "workbench.changed" {
                    sequence.push("written");
                }
                if event["topic"] == "sessions.changed" && event["data"]["reason"] == "delete" {
                    sequence.push("deleted");
                }
            }
            assert_eq!(
                sequence,
                if replay {
                    vec!["deleted"]
                } else {
                    vec!["written", "deleted"]
                }
            );
            assert!(write().await.is_err());
        }
        host.close_and_await().await;
    }
    #[test]
    fn workbench_requires_current_project_membership_and_owner() {
        let mut meta = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("alice".into()),
            ..Default::default()
        };
        assert!(authorize(&meta, "alice".into(), "session".into()).is_ok());
        assert!(authorize(&meta, "bob".into(), "session".into()).is_err());
        for scope in ["project:p-unrelated", "personal:bob", "project:"] {
            meta.scope_id = Some(scope.into());
            assert!(authorize(&meta, "alice".into(), "session".into()).is_err());
        }
    }
    #[test]
    fn workbench_rpc_rejects_injected_actions_mode_and_identity() {
        assert!(parse("workbench.list", json!({"session":"s"})).is_ok());
        for name in [
            "action",
            "mode",
            "workspace_v1",
            "actor",
            "subject",
            "project",
        ] {
            assert!(parse("workbench.list", json!({"session":"s",(name):"work"})).is_err());
        }
    }
}

#[test]
fn workbench_presentation_is_panel_only_and_inert() {
    let key = json!({"session":"s","kind":"sheet","id":"a"});
    let query = json!({"key":key,"presentation":"preview"});
    assert!(parse("workbench.get", query.clone()).is_err());
    assert!(matches!(
        parse_panel("workbench.get", query, true),
        Ok((_, Some(PanelRequest::Document(Presentation::Preview))))
    ));
    assert!(parse_panel(
        "workbench.get",
        json!({"key":key,"presentation":null}),
        true
    )
    .is_err());
    let doc: Document = serde_json::from_value(json!({"key":key,"revision":"9007199254740993","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{"r":{"c":"<script>&"}}}})).unwrap();
    assert_eq!(
        preview(&doc).unwrap(),
        "<table><tr><td>&lt;script&gt;&amp;</td></tr></table>"
    );
    let mut oversized = doc.clone();
    let aleph_protocol::workbench::Body::Sheet(grid) = &mut oversized.body else {
        panic!()
    };
    grid.cells
        .get_mut("r")
        .unwrap()
        .insert("c".into(), "&".repeat(220_000));
    assert!(matches!(preview(&oversized), Err(Error::TooLarge)));
    let default = serde_json::to_value(crate::workbench::Reply::Document(doc)).unwrap();
    assert!(serde_json::from_value::<Document>(default).is_ok());
}
