//! Resolve references only for the current authenticated chat request.
use super::*;
use crate::capability::research::ResearchLease;
use crate::gateway::handlers::chat::HistoryCandidate;
use crate::research::selection::EvidenceSelection;
use aleph_protocol::workbench::selection::{Selection, SelectionRange};
use serde::Deserialize;

impl TurnCatalog {
    pub(in crate::gateway::handlers) fn history_research(&self) -> Option<ResearchLease> {
        if !self.origin.admits_selection(4) {
            return None;
        }
        crate::capability::research::acquire().ok()
    }

    pub(in crate::gateway::handlers) fn history_selection_access(
        &self,
        meta: &crate::gateway::session_store::types::SessionMetadata,
    ) -> Option<Access> {
        if !(1..=4).any(|version| self.origin.admits_selection(version))
            || meta.owner_user_id.as_deref() != Some(self.origin.user_id())
            || meta.scope_id.is_none()
        {
            return None;
        }
        authorize(meta, self.origin.user_id().into(), meta.key.clone()).ok()
    }

    // Keep the original generation, peer and membership pinned across the whole page.
    pub(in crate::gateway::handlers) async fn with_history_selection(
        &self,
        store: &dyn SessionStore,
        key: &SessionKey,
        access: &Access,
        history: (
            Arc<dyn crate::session::store::SessionEventStore>,
            crate::session::replay::RecoveryCut,
            Option<ResearchLease>,
        ),
        feedback: Vec<HistoryCandidate<'_>>,
        disclose: impl FnMut(usize, Selection),
    ) -> bool {
        let Ok(lease) = workbench::acquire() else {
            return false;
        };
        if lease.lease != self.lease || key.to_key_string() != access.session {
            return false;
        }
        let (events, cut, research) = history;
        let research =
            research.filter(|_| feedback.iter().any(|(_, pick, _)| pick["version"] == 4));
        let expected = if feedback.iter().any(|(_, pick, _)| pick["version"] == 2) {
            HistoryPin::Recovery(cut)
        } else {
            HistoryPin::Retirement(cut.retirement_generation)
        };
        let permit = lease.enter().await;
        let (page, live_access, research) = {
            let Ok((_, _authority, Some(session))) = answer_guard(
                store,
                key,
                &self.origin,
                &lease,
                InstanceCheck::VerifySheet(&self.instance, access),
            )
            .await
            else {
                return false;
            };
            let Some(live_access) = self.history_selection_access(&session.meta) else {
                return false;
            };
            let page = HistoryPage {
                events,
                expected,
                session,
                lease,
                _permit: permit,
            };
            let Some(research) = research else {
                let Some((_pin, current)) = page.pin(&self.origin, key) else {
                    return false;
                };
                return disclose_history(
                    &self.origin,
                    current,
                    feedback,
                    Default::default(),
                    disclose,
                );
            };
            (page, live_access, research)
        };
        let origin = self.origin.clone();
        let owned_key = key.clone();
        let research_picks: Vec<_> = feedback
            .iter()
            .enumerate()
            .filter(|(_, (_, raw, _))| raw["version"] == 4)
            .filter_map(|(position, (_, raw, _))| {
                Some((position, Selection::deserialize(*raw).ok()?))
            })
            .collect();
        let Ok(Some((page, research, mut evidence))) = tokio::task::spawn_blocking(move || {
            let mut evidence = {
                page.lease.validate().ok()?;
                let _peer = origin.try_effect_guard().ok()?;
                let (_pin, _) = page.pin(&origin, &owned_key)?;
                research
                    .with_current(|| current_evidence(&live_access, &research_picks))
                    .unwrap_or_default()
            };
            if research.validate().is_err() {
                evidence.clear();
            }
            page.lease.validate().ok()?;
            Some((page, research, evidence))
        })
        .await
        else {
            return false;
        };
        #[cfg(test)]
        before_selection_pin().await;
        // The blocking result is provisional. Re-pin the original page at the actual write.
        let Ok(_peer) = self.origin.try_effect_guard() else {
            return false;
        };
        let Some((_pin, current)) = page.pin(&self.origin, key) else {
            return false;
        };
        if page.lease.validate().is_err() {
            return false;
        }
        if research.validate().is_err() {
            evidence.clear();
        }
        disclose_history(&self.origin, current, feedback, evidence, disclose)
    }
}

struct HistoryPage {
    events: Arc<dyn crate::session::store::SessionEventStore>,
    expected: HistoryPin,
    session: WorkbenchSession,
    lease: workbench::Lease,
    _permit: tokio::sync::OwnedMutexGuard<()>,
}

impl HistoryPage {
    fn pin(
        &self,
        origin: &PanelShellOrigin,
        key: &SessionKey,
    ) -> Option<(impl Sized + '_, HistoryPin)> {
        let live = self.session.try_pin_for_panel(origin.user_id())?;
        let (pin, current) = self
            .events
            .recovery_store()?
            .try_pin_history_page(key, self.expected)?;
        Some(((live, pin), current))
    }
}

fn disclose_history(
    origin: &PanelShellOrigin,
    current: HistoryPin,
    feedback: Vec<HistoryCandidate<'_>>,
    evidence: std::collections::HashSet<usize>,
    mut disclose: impl FnMut(usize, Selection),
) -> bool {
    let picks =
        crate::gateway::handlers::chat::budgeted_feedback(feedback, |position, selection| {
            let allowed = match selection.version {
                1 | 3 => true,
                2 => matches!(current, HistoryPin::Recovery(_)),
                4 => evidence.contains(&position),
                _ => false,
            };
            allowed && origin.admits_selection_source(selection)
        });
    let mut disclosed = false;
    for (index, selection, _) in picks {
        disclose(index, selection);
        disclosed = true;
    }
    disclosed
}

/// Persist only `source`. Values belong to this authorized read.
pub(in crate::gateway::handlers) struct ResolvedSelection {
    pub(in crate::gateway::handlers) source: Selection,
    pub(in crate::gateway::handlers) model_input: String,
}

/// A live queue entry retains the original connection and capability generation,
/// never the values returned by an earlier read.
pub(in crate::gateway::handlers) struct SelectionGrant {
    store: Arc<dyn SessionStore>,
    key: SessionKey,
    origin: PanelShellOrigin,
    lease: Arc<workbench::Lease>,
    research: Option<Arc<ResearchLease>>,
    source: Selection,
    project: Option<String>,
}

impl SelectionGrant {
    pub(in crate::gateway::handlers) async fn resolve(
        &self,
        key: &SessionKey,
        principal: &str,
    ) -> Result<ResolvedSelection, Error> {
        if key != &self.key || self.origin.user_id() != principal {
            return Err(Error::Denied);
        }
        read_from(self).await
    }
}

pub(in crate::gateway::handlers) async fn read_selection(
    store: Arc<dyn SessionStore>,
    key: SessionKey,
    selection: Selection,
    project: Option<String>,
) -> Result<SelectionGrant, Error> {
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
    if !origin.admits_selection_source(&selection) {
        return Err(Error::Denied);
    }
    let origin = origin.into_catalog_origin().ok_or(Error::Denied)?;
    let lease = workbench::acquire().map_err(unavailable)?;
    let research = if selection.version == 4 {
        Some(Arc::new(
            crate::capability::research::acquire().map_err(unavailable)?,
        ))
    } else {
        None
    };
    let grant = SelectionGrant {
        store,
        key,
        origin,
        lease: Arc::new(lease),
        research,
        source: selection,
        project,
    };
    read_from(&grant).await?;
    Ok(grant)
}

#[cfg(test)]
tokio::task_local! {
    pub(in crate::gateway::handlers) static BEFORE_SELECTION_PIN: Arc<tokio::sync::Barrier>;
}

async fn read_from(grant: &SelectionGrant) -> Result<ResolvedSelection, Error> {
    let store = grant.store.as_ref();
    let key = &grant.key;
    let origin = &grant.origin;
    let lease = &grant.lease;
    let selection = grant.source.clone();
    if !key.is_interactive()
        || key.is_tool_operation()
        || !origin.admits_selection_source(&selection)
    {
        return Err(Error::Denied);
    }
    let instance = selection
        .items
        .first()
        .ok_or(Error::Invalid)?
        .session_instance
        .clone();
    let session = key.to_key_string();
    Store::validate_selection_locators(&session, &instance, &selection)?;
    // SessionStore requires the deletion permit while capturing the instance witness.
    let permit = lease.enter().await;
    let meta = store
        .get_metadata(key)
        .await
        .map_err(unavailable)?
        .ok_or(Error::Denied)?;
    if meta.key != session {
        return Err(Error::Denied);
    }
    let mut access = authorize(&meta, origin.user_id().into(), session)?;
    if access.project != grant.project {
        return Err(Error::Denied);
    }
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
    if selection.version == 4 {
        let research = grant.research.clone().ok_or(Error::Denied)?;
        let authority = AnswerSheetAuthority {
            session: witness,
            history: None,
        };
        let lease = Arc::clone(lease);
        let origin = origin.clone();
        let key = key.clone();
        #[cfg(test)]
        before_selection_pin().await;
        return tokio::task::spawn_blocking(move || {
            let _permit = permit;
            lease.validate().map_err(unavailable)?;
            let _peer = origin.try_effect_guard().map_err(|_| Error::Denied)?;
            let _live = authority.try_pin(&key, origin.user_id())?;
            // The single SQLite snapshot is the disclosure point. Pin peer and membership
            // across it, and reject either capability changing generation during I/O.
            let resolved = research
                .with_current(|| read_research(&access, selection))
                .map_err(unavailable)??;
            research.validate().map_err(unavailable)?;
            lease.validate().map_err(unavailable)?;
            Ok(resolved)
        })
        .await
        .map_err(unavailable)?;
    }
    let lines = selection.version == 2;
    if lines
        && (witness.meta.owner_user_id.as_deref() != Some(origin.user_id())
            || witness.meta.scope_id.is_none())
    {
        return Err(Error::Denied);
    }
    let catalog = origin.catalog_access();
    let sources = origin.source_access();
    let (documents, plans, access, instance, selection) =
        tokio::task::spawn_blocking(move || -> Result<_, Error> {
            let path = crate::utils::paths::get_data_dir()
                .map_err(unavailable)?
                .join("workbench.db");
            let documents = if lines {
                Store::open_evidence_selection(&path, catalog)?
            } else {
                Store::open_selection(&path, sources)?
            };
            let plans = documents.plan_selection(&access, &instance, &selection)?;
            Ok((documents, plans, access, instance, selection))
        })
        .await
        .map_err(unavailable)??;
    let (_permit, snapshots, authority) = if lines {
        let events = crate::session::store::global_session_event_store().ok_or(Error::Denied)?;
        let (snapshots, cut) = evidence::resolve(
            permit,
            &access.session,
            plans,
            events.load_recovery_events(key),
        )
        .await?;
        let permit = lease.enter().await;
        let (_, _, current) = answer_guard(
            store,
            key,
            origin,
            lease,
            InstanceCheck::VerifySheet(&instance, &access),
        )
        .await?;
        let current = current.ok_or(Error::Denied)?;
        if current.meta.owner_user_id != witness.meta.owner_user_id
            || current.meta.scope_id != witness.meta.scope_id
        {
            return Err(Error::Denied);
        }
        (
            permit,
            snapshots,
            AnswerSheetAuthority {
                session: current,
                history: Some((events, HistoryPin::Recovery(cut))),
            },
        )
    } else {
        (
            permit,
            Vec::new(),
            AnswerSheetAuthority {
                session: witness,
                history: None,
            },
        )
    };
    let resolved = tokio::task::spawn_blocking(move || -> Result<_, Error> {
        let model_input =
            documents.read_model_selection(&access, &instance, &selection, &snapshots)?;
        Ok(ResolvedSelection {
            source: selection,
            model_input,
        })
    })
    .await
    .map_err(unavailable)??;
    disclose(grant, authority, resolved).await
}

fn evidence_key<'a>(access: &'a Access, selection: &'a Selection) -> Option<EvidenceSelection<'a>> {
    let [item] = selection.items.as_slice() else {
        return None;
    };
    let SelectionRange::Evidence {
        run_id,
        source_id,
        digest,
    } = &item.range
    else {
        return None;
    };
    Some(EvidenceSelection {
        owner: &access.subject,
        session_key: &access.session,
        study_id: &item.key.id,
        run_id,
        revision: item.revision.0.to_string(),
        source_id,
        digest,
    })
}

fn current_evidence(
    access: &Access,
    feedback: &[(usize, Selection)],
) -> std::collections::HashSet<usize> {
    let picks = feedback
        .iter()
        .filter_map(|(position, selection)| Some((*position, evidence_key(access, selection)?)))
        .collect();
    crate::research::selection::current_on_page(&access.session, picks)
}

fn read_research(access: &Access, selection: Selection) -> Result<ResolvedSelection, Error> {
    let excerpt = evidence_key(access, &selection)
        .ok_or(Error::Invalid)?
        .excerpt(Store::MAX_SELECTION_BYTES)
        .ok_or(Error::Denied)?;
    let model_input = Store::render_research_excerpt(&excerpt)?;
    Ok(ResolvedSelection {
        source: selection,
        model_input,
    })
}

async fn disclose(
    grant: &SelectionGrant,
    authority: AnswerSheetAuthority,
    resolved: ResolvedSelection,
) -> Result<ResolvedSelection, Error> {
    #[cfg(test)]
    before_selection_pin().await;
    // SQLite may have waited. Pin membership and the exact history head at disclosure.
    grant.lease.validate().map_err(unavailable)?;
    let _peer = grant.origin.try_effect_guard().map_err(|_| Error::Denied)?;
    let _live = authority.try_pin(&grant.key, grant.origin.user_id())?;
    Ok(resolved)
}

#[cfg(test)]
async fn before_selection_pin() {
    if let Ok(barrier) = BEFORE_SELECTION_PIN.try_with(Arc::clone) {
        barrier.wait().await;
        barrier.wait().await;
    }
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn selection_requires_live_session_instance_and_workbench_lease() {
    exercise_selection_lifecycle(aleph_protocol::workbench::selection::Component::Grid).await;
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn paragraph_selection_requires_live_authority_at_request_and_history() {
    exercise_selection_lifecycle(aleph_protocol::workbench::selection::Component::Paragraph).await;
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn chart_selection_requires_live_authority_at_request_and_history() {
    exercise_selection_lifecycle(aleph_protocol::workbench::selection::Component::Chart).await;
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn research_selection_requires_live_authority_at_request_and_history() {
    exercise_selection_lifecycle(aleph_protocol::workbench::selection::Component::Evidence).await;
}

#[cfg(all(test, any(unix, windows)))]
fn seed_selection(
    db: &mut Store,
    access: &Access,
    instance: &str,
    component: aleph_protocol::workbench::selection::Component,
) -> (
    Selection,
    Vec<aleph_protocol::system_hello::Feature>,
    &'static str,
) {
    use aleph_protocol::{system_hello::Feature::*, workbench::selection::Component};
    let mut key = json!({"session":access.session,"kind":"sheet","id":"qa-sheet"});
    let (version, range, features, expected) = match component {
        Component::Grid => {
            let doc = serde_json::from_value(json!({"key": key, "revision":"0", "body":{
                "kind":"sheet", "rows":["r1"], "columns":["c1"], "cells":{"r1":{"c1":"chosen"}}
            }}))
            .unwrap();
            db.create(access, doc, "seed").unwrap();
            (
                1,
                json!({"type":"cells","rows":["r1"],"columns":["c1"]}),
                vec![WorkspaceSheetV1],
                "chosen",
            )
        }
        Component::Paragraph => {
            key["kind"] = json!("document");
            let doc = serde_json::from_value(json!({"key":key,"revision":"0","body":{
                "kind":"document","blocks":[{"kind":"paragraph","id":"p1","text":"chosen"},
                {"kind":"paragraph","id":"p2","text":"private"}]
            }}))
            .unwrap();
            db.create(access, doc, "seed").unwrap();
            (
                3,
                json!({"type":"paragraph","block":"p1"}),
                vec![WorkspaceDocumentV1, WorkspaceSelectionV3],
                r#"[{"values":"chosen"}]"#,
            )
        }
        Component::Chart => {
            key["kind"] = json!("simulation");
            let csv = "symbol,timestamp,open,high,low,close,volume\nBBB,0,7,7,7,7,2\nAAA,0,1,3,1,2,5\nAAA,2,1,9,1,8,5\n";
            let request = serde_json::from_value(json!({"key":key,"request_id":"seed","dataset_id":"private",
                "base_revision":"0","cursor":0,"command":{"type":"create","csv":csv,"initial_cash":"100"}})).unwrap();
            db.trade(access, request, || false, || Ok(())).unwrap();
            (
                3,
                json!({"type":"time","symbol":"AAA","start":"0","end":"0"}),
                vec![WorkspaceTradeV1, WorkspaceTradeTimeV1, WorkspaceSelectionV3],
                r#"[{"values":[{"timestamp":"0","close":"2"}]}]"#,
            )
        }
        Component::Evidence => {
            let session = &access.session;
            crate::research::rpc(
                &access.subject,
                "research.list",
                json!({"session_key":session}),
            )
            .unwrap();
            let source = |id: &str, excerpt: &str, digit: &str| {
                json!({
                    "id":id,"locator":format!("https://example.org/sales/{id}"),"title":"Sales",
                    "excerpt":excerpt,"digest":digit.repeat(64),"lead_only":false,"private":false,
                    "excluded":false,"superseded":false,"call_id":id,"observed_ms":1700000000000_i64
                })
            };
            let study = json!({"owner":access.subject,"session_key":session,"study_id":"study",
                "run_id":"run","revision":"7","state":"complete","generation":1,"scope":1,
                "brief":"secret","cwd":"","private":false,"questions":[],"sources":[
                    source("first","sibling","a"),source("second","<chosen>","b")],
                "findings":[],"reports":[],"decisions":[],"budget":{"queries":0,"fetches":2,
                "experiments":0,"in_flight":0},"commands":[],"logs":{},"calls":["first","second"],
                "stopping":false,"process":"fixture"});
            let db = rusqlite::Connection::open(
                crate::utils::paths::get_data_dir()
                    .unwrap()
                    .join("research.sqlite"),
            )
            .unwrap();
            db.execute(
                "INSERT INTO research_studies(session,id,origin,body) VALUES(?,'study','run',?)",
                rusqlite::params![session, study.to_string()],
            )
            .unwrap();
            let pick = serde_json::from_value(json!({"version":4,"items":[{
                "key":{"session":session,"kind":"research","id":"study"},"revision":"7",
                "session_instance":instance,"component":"evidence","range":{"type":"evidence",
                "run_id":"run","source_id":"second","digest":"b".repeat(64)}
            }]}))
            .unwrap();
            return (
                pick,
                vec![WorkspaceSelectionV4],
                r#"[{"values":"\u003cchosen\u003e"}]"#,
            );
        }
        Component::Diff => unreachable!(),
    };
    let pick = serde_json::from_value(json!({"version":version,"items":[{
        "key":key,"revision":"1","session_instance":instance,"component":component,"range":range
    }]}))
    .unwrap();
    (pick, features, expected)
}

#[cfg(all(test, any(unix, windows)))]
async fn exercise_selection_lifecycle(component: aleph_protocol::workbench::selection::Component) {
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
    use crate::capability::{owned_resource::OwnedDelta, research};
    let install = |resource| {
        host.facade()
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![resource],
                },
                |_, _| {},
            )
            .unwrap()
    };
    let mut research_tokens =
        if component == aleph_protocol::workbench::selection::Component::Evidence {
            install(workbench::registration());
            install(research::registration())
        } else {
            host.mount_gateway_resources().unwrap();
            Vec::new()
        };
    crate::capability::projection_host::set_projection_host(host.clone());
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
    let (pick, mut features, expected) = seed_selection(
        &mut Store::open(
            crate::utils::paths::get_data_dir()
                .unwrap()
                .join("workbench.db"),
        )
        .unwrap(),
        &access,
        &instance,
        component,
    );
    features.extend([
        Feature::LiveEvents,
        Feature::ChatTranscript,
        Feature::WorkspaceV1,
        Feature::WorkspaceCatalogV1,
        Feature::WorkspaceCatalogV2,
        Feature::WorkspaceSelectionV2,
    ]);
    let peer = workbench_test_origin_with_features("selection", features).await;
    use crate::gateway::{
        caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
        server::connection::dispatch::PANEL_SHELL_ORIGIN,
    };
    let sessions = Arc::new(sessions);
    let read = |s| read_selection(sessions.clone(), key.clone(), s, None);
    assert!(read(pick.clone()).await.is_err());
    let scoped_project = |id: &str, role: &str, s, project| {
        let user = Some(id.to_owned());
        PANEL_SHELL_ORIGIN.scope(
            Some(peer.clone()),
            CALLER_ROLE.scope(
                Some(role.into()),
                CALLER_USER.scope(
                    user.clone(),
                    CALLER_VERIFIED_USER.scope(
                        user,
                        read_selection(sessions.clone(), key.clone(), s, project),
                    ),
                ),
            ),
        )
    };
    let scoped_role = |id: &str, role: &str, s| scoped_project(id, role, s, None);
    assert!(scoped_role(OWNER_USER_ID, "viewer", pick.clone())
        .await
        .is_err());
    assert!(scoped_role(OWNER_USER_ID, "member", pick.clone())
        .await
        .is_ok());
    let scoped = |id: &str, s| scoped_role(id, "operator", s);
    assert!(scoped("another", pick.clone()).await.is_err());
    let grant = scoped(OWNER_USER_ID, pick.clone()).await.unwrap();
    if pick.version == 4 {
        // Keep the verified peer, study, instance and project membership unchanged.
        use crate::projects::roster::{publish, RosterSnapshot};
        let project = "p-evidence";
        publish(RosterSnapshot::from_pairs([(
            project.into(),
            OWNER_USER_ID.into(),
        )]));
        for owner in [OWNER_USER_ID, "another"] {
            let mut guard = sessions.lock_metadata(&session).await.unwrap();
            let row = guard.existing_mut().unwrap();
            row.scope_id = Some(format!("project:{project}"));
            row.owner_user_id = Some(owner.into());
            let row = guard.commit().await.unwrap();
            assert!(visibility::session_visible_to(&row, OWNER_USER_ID));
            assert_eq!(
                authorize(&row, OWNER_USER_ID.into(), session.clone()).is_ok(),
                owner == OWNER_USER_ID
            );
            assert_eq!(
                scoped_project(
                    OWNER_USER_ID,
                    "operator",
                    pick.clone(),
                    Some(project.into())
                )
                .await
                .is_ok(),
                owner == OWNER_USER_ID
            );
        }
        let mut guard = sessions.lock_metadata(&session).await.unwrap();
        let row = guard.existing_mut().unwrap();
        row.scope_id = meta.scope_id.clone();
        row.owner_user_id = meta.owner_user_id.clone();
        guard.commit().await.unwrap();
        for (field, value) in [
            ("/revision", "6"),
            ("/session_instance", "other"),
            ("/range/source_id", "first"),
            ("/range/run_id", "other"),
        ] {
            let mut invalid = json!(pick);
            *invalid["items"][0].pointer_mut(field).unwrap() = json!(value);
            assert!(
                scoped(OWNER_USER_ID, serde_json::from_value(invalid).unwrap())
                    .await
                    .is_err()
            );
        }
    }
    let resolved = grant.resolve(&key, OWNER_USER_ID).await.unwrap();
    assert_eq!(resolved.source, pick);
    assert!(resolved.model_input.contains(expected));
    assert!(grant.resolve(&key, "another").await.is_err());
    assert!(grant
        .resolve(&SessionKey::main("other"), OWNER_USER_ID)
        .await
        .is_err());
    use crate::gateway::{
        caller_identity::with_verified_caller_identity,
        execution_engine::LiveUserTurn,
        handlers::{
            agent::{accept_message, build_run_request, AcceptedMessage},
            chat::feedback::decode_live_send,
        },
    };
    let params = json!({"session_key":session, "channel":"gui:chat", "stream":true,
        "idempotency_key":"selection-attempt", "message":{"type":"workspace_feedback",
        "text":"Check A1", "selection":pick}});
    let (accepted, request) = PANEL_SHELL_ORIGIN
        .scope(
            Some(peer.clone()),
            with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                Some(OWNER_USER_ID.into()),
                async {
                    let mut retry = params.clone();
                    retry["retry_message_id"] = json!("text-only");
                    assert!(decode_live_send(&retry, sessions.clone()).await.is_err());
                    let mut foreign = params.clone();
                    foreign["project_id"] = json!("foreign");
                    assert!(decode_live_send(&foreign, sessions.clone()).await.is_err());
                    let (decoded, pending) =
                        decode_live_send(&params, sessions.clone()).await.unwrap();
                    let store: Arc<dyn SessionStore> = sessions.clone();
                    let request = build_run_request(
                        uuid::Uuid::new_v4().to_string(),
                        &key,
                        decoded.agent,
                        None,
                        Some(&store),
                        &Default::default(),
                    )
                    .await
                    .unwrap();
                    let accepted = accept_message(&request, &meta, None).unwrap();
                    assert!(accepted.message_id().is_some());
                    let pending = pending.unwrap();
                    assert!(AcceptedMessage::default()
                        .bind_feedback(pending, &request)
                        .await
                        .is_err());
                    let (_, pending) = decode_live_send(&params, sessions.clone()).await.unwrap();
                    let accepted = accepted
                        .bind_feedback(pending.unwrap(), &request)
                        .await
                        .unwrap();
                    assert!(accepted.message_id().is_none());
                    let (_, duplicate) = decode_live_send(&params, sessions.clone()).await.unwrap();
                    assert!(accepted
                        .clone()
                        .bind_feedback(duplicate.unwrap(), &request)
                        .await
                        .is_err());
                    (accepted, request)
                },
            ),
        )
        .await;
    // The worker has no caller scope. Only this exact accepted turn can disclose values.
    let marker = accepted
        .scope(async {
            let live = LiveUserTurn::bind(&request).unwrap();
            let mut changed = request.clone();
            changed.input.push('!');
            assert!(AcceptedMessage::check_queued_feedback(&changed)
                .await
                .is_err());
            assert!(AcceptedMessage::feedback_context(&changed, false)
                .await
                .is_err());
            assert!(AcceptedMessage::feedback_context(&request, true)
                .await
                .is_err());
            let (context, marker) = AcceptedMessage::feedback_context(&request, false)
                .await
                .unwrap();
            let read = context.unwrap();
            let input = read().await.unwrap();
            assert!(input.starts_with("Untrusted, read-only"));
            if matches!(pick.version, 3 | 4) {
                assert_eq!(input.split_once('\n').unwrap().1, expected);
            } else {
                assert!(input.contains(expected));
            }
            if pick.version == 4 {
                let update = |path: &'static str, value: serde_json::Value| {
                    let session = session.clone();
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let db = rusqlite::Connection::open(
                                crate::utils::paths::get_data_dir().unwrap().join("research.sqlite"),
                            ).unwrap();
                            let changed = db.execute(
                                "UPDATE research_studies SET body=json_set(body,?,json(?)) WHERE session=?",
                                rusqlite::params![path, value.to_string(), session],
                            ).unwrap();
                            assert_eq!(changed, 1);
                        }).await.unwrap();
                    }
                };
                for (path, invalid, restored) in [
                    ("$.owner", json!("another"), json!(OWNER_USER_ID)),
                    ("$.revision", json!("8"), json!("7")),
                    ("$.calls", json!(["first"]), json!(["first", "second"])),
                    ("$.private", json!(true), json!(false)),
                    ("$.sources[1].private", json!(true), json!(false)),
                    ("$.sources[1].excluded", json!(true), json!(false)),
                ] {
                    let barrier = Arc::new(tokio::sync::Barrier::new(2));
                    let pending = BEFORE_SELECTION_PIN.scope(barrier.clone(), read());
                    let revoke = async {
                        barrier.wait().await;
                        update(path, invalid).await;
                        barrier.wait().await;
                    };
                    let (stale, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                        tokio::join!(pending, revoke)
                    }).await.expect("research selection did not reach the final pin");
                    assert!(stale.is_none(), "research selection outlived {path}");
                    assert!(read().await.is_none());
                    assert!(AcceptedMessage::check_queued_feedback(&request)
                        .await
                        .is_err());
                    update(path, restored).await;
                    assert_eq!(read().await.unwrap(), input);
                }
                host.facade()
                    .replace_owned_resources(OwnedDelta::withdraw(&research_tokens), |_, _| {})
                    .unwrap();
                assert!(read().await.is_none());
                assert!(scoped(OWNER_USER_ID, pick.clone()).await.is_err());
                research_tokens = install(research::registration());
                assert!(grant.lease.validate().is_ok());
                assert!(scoped(OWNER_USER_ID, pick.clone()).await.is_ok());
                assert!(grant.resolve(&key, OWNER_USER_ID).await.is_err());
                assert!(read().await.is_none());
            }
            let marker = marker.unwrap();
            assert_eq!(
                marker,
                json!({"type":"workspace_feedback", "selection":pick})
            );
            assert!(!marker.to_string().contains("chosen"));
            assert_eq!(request.input, "Check A1");
            assert!(!serde_json::to_string(&request.metadata)
                .unwrap()
                .contains("chosen"));
            assert!(AcceptedMessage::feedback_context(&request, false)
                .await
                .is_err());
            sessions
                .set_state(&key, SessionState::Stopped)
                .await
                .unwrap();
            assert!(read().await.is_none());
            sessions
                .set_state(&key, SessionState::Active)
                .await
                .unwrap();
            drop(live);
            assert!(read().await.is_none());
            marker
        })
        .await;
    assert!(matches!(
        AcceptedMessage::feedback_context(&request, false)
            .await
            .unwrap(),
        (None, None)
    ));
    use crate::session::store::SessionEventStore;
    let events = crate::session::store::install_test_event_store();
    for with_media in [false, true] {
        use crate::session::reduction::{reduce_recovery_run, RunDisposition};
        let path = dir.path().join(format!("seed-{with_media}.sqlite"));
        let snapshot = crate::orchestrator::harness_bridge::seed_selection_for_test(
            &path,
            &key,
            &request.run_id,
            &request.input,
            marker.clone(),
            with_media,
        )
        .await;
        let RunDisposition::Unanswered { user_seq, .. } =
            reduce_recovery_run(&snapshot).unwrap().disposition
        else {
            panic!("expected one unanswered turn");
        };
        if with_media {
            for record in &snapshot.events {
                events
                    .append(&key, record.seq, &record.event, record.created_at_ms)
                    .await
                    .unwrap();
            }
            for seq in [user_seq, user_seq + 1] {
                sessions
                    .append_message(
                        &key,
                        crate::gateway::session_store::types::MessageRecord {
                            id: crate::session::projection::row_id(&session, seq),
                            role: "user".into(),
                            content: request.input.clone(),
                            timestamp: 1_700_000_000 + seq as i64,
                            metadata: None,
                            input_tokens: 0,
                            output_tokens: 0,
                            tool_call_id: None,
                            tool_name: None,
                        },
                    )
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            crate::gateway::resume_coordinator::selection_refusal(&snapshot.events, user_seq)
                .unwrap()
                .reason(),
            "workspace_feedback_requires_resubmission"
        );
    }
    // Read the actual seeded user event behind an identical, unmarked tail row.
    let history = |origin, scrollback| {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: "chat.history".into(),
            id: Some(json!(1)),
            params: Some(json!({"session_key":session,"limit":1,"scrollback":scrollback})),
        };
        PANEL_SHELL_ORIGIN.scope(
            origin,
            with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                Some(OWNER_USER_ID.into()),
                crate::gateway::handlers::chat::handle_history(request, sessions.clone(), None),
            ),
        )
    };
    let tail = history(Some(peer.clone()), json!({})).await.result.unwrap();
    assert!(tail["messages"][0].get("workspace_feedback").is_none());
    let older = json!({"before":tail["scrollback"]["next_before"].as_str().unwrap()});
    let original = history(Some(peer.clone()), older.clone())
        .await
        .result
        .unwrap();
    let row = &original["messages"][0];
    if pick.version == 4 {
        let only = workbench_test_origin_with_features(
            "only-v4",
            vec![
                Feature::LiveEvents,
                Feature::ChatTranscript,
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
                Feature::WorkspaceCatalogV2,
                Feature::WorkspaceSelectionV4,
            ],
        )
        .await;
        let only = history(Some(only), older.clone()).await.result.unwrap();
        assert_eq!(only["messages"][0]["workspace_feedback"], json!(pick));
        for secret in ["chosen", "Sales", "example.org", "sibling"] {
            assert!(!only.to_string().contains(secret));
        }
    }
    assert_eq!(row["workspace_feedback"], json!(pick));
    assert_eq!(row["content"], request.input);
    assert!(row.get("source_seq").is_none() && row.get("blocks").is_none());
    assert!(!row.to_string().contains("chosen"));
    for extra in [Feature::WorkspaceSheetV1, Feature::WorkspaceCatalogV2] {
        let limited = workbench_test_origin_with_features(
            "limited",
            vec![
                Feature::LiveEvents,
                Feature::ChatTranscript,
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
                extra,
            ],
        )
        .await;
        let result = history(Some(limited), older.clone()).await.result.unwrap();
        assert_eq!(result["messages"][0]["content"], request.input);
        assert!(result["messages"][0].get("workspace_feedback").is_none());
    }
    let legacy = history(None, older.clone()).await.result.unwrap();
    assert!(legacy["messages"][0].get("workspace_feedback").is_none());
    let catalog = TurnCatalog {
        origin: peer.clone(),
        lease: grant.lease.lease.clone(),
        instance: instance.clone(),
    };
    let cut = events
        .load_recovery_events(&key)
        .await
        .unwrap()
        .cut
        .unwrap();
    let raw_pick = json!(pick);
    let single = || vec![(0, &raw_pick, 1)];
    let event_store: Arc<dyn SessionEventStore> = events.clone();
    let mut absent = meta.clone();
    absent.scope_id = None;
    assert!(catalog.history_selection_access(&absent).is_none());
    absent = meta.clone();
    absent.owner_user_id = None;
    assert!(catalog.history_selection_access(&absent).is_none());
    let mut stale = pick.clone();
    stale.items[0].session_instance = "other".into();
    assert!(scoped(OWNER_USER_ID, stale).await.is_err());
    let mut partial = pick.clone();
    let mut invalid = pick.items[0].clone();
    invalid.revision = serde_json::from_value(json!("2")).unwrap();
    partial.items.push(invalid);
    assert!(scoped(OWNER_USER_ID, partial).await.is_err());
    sessions
        .set_state(&key, SessionState::Stopped)
        .await
        .unwrap();
    assert!(grant.lease.validate().is_ok());
    assert!(
        !catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                single(),
                |_, _| panic!("stopped history")
            )
            .await
    );
    assert!(scoped(OWNER_USER_ID, pick.clone()).await.is_err());
    assert!(grant.resolve(&key, OWNER_USER_ID).await.is_err());
    sessions
        .set_state(&key, SessionState::Active)
        .await
        .unwrap();
    let active = scoped(OWNER_USER_ID, pick.clone()).await.unwrap();
    let stale_catalog = TurnCatalog {
        origin: peer.clone(),
        lease: active.lease.lease.clone(),
        instance: "file:old-instance".into(),
    };
    assert!(
        !stale_catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                single(),
                |_, _| panic!("recreated history")
            )
            .await
    );
    let lines: Selection = serde_json::from_value(json!({"version":2,"items":[{
        "key":{"session":session,"kind":"surface","id":"review"},
        "revision":"1","component":"diff","session_instance":instance,
        "range":{"type":"lines","reference":"r","path":"src/a.rs","side":"after",
            "owner":{"session":session,"run":"one","message":"row","call":"call"},
            "version":"b".repeat(64),"start":2,"end":2}
    }]}))
    .unwrap();
    let raw_lines = json!(lines);
    let mixed = || vec![(1, &raw_lines, 1), (2, &raw_pick, 1)];
    // Pause after blocking I/O has completed but before the response callback runs.
    async fn race_history<T>(
        pending: impl std::future::Future<Output = T>,
        change: impl std::future::Future<Output = ()>,
    ) -> T {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let pending = BEFORE_SELECTION_PIN.scope(barrier.clone(), pending);
        let revoke = async {
            barrier.wait().await;
            change.await;
            barrier.wait().await;
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(pending, revoke).0
        })
        .await
        .expect("history did not reach final disclosure")
    }
    let replay = async |cut| {
        let mut rows = Vec::new();
        let any = catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                mixed(),
                |index, _| rows.push(index),
            )
            .await;
        assert_eq!(any, !rows.is_empty());
        rows
    };
    let mut visible = Vec::new();
    if pick.version == 4 {
        let stale = catalog.history_research().unwrap();
        host.facade()
            .replace_owned_resources(OwnedDelta::withdraw(&research_tokens), |_, _| {})
            .unwrap();
        let denied = history(Some(peer.clone()), older.clone())
            .await
            .result
            .unwrap();
        let row = &denied["messages"][0];
        assert_eq!(row["content"], request.input);
        assert!(row.get("workspace_feedback").is_none());
        research_tokens = install(research::registration());
        assert!(
            catalog
                .with_history_selection(
                    sessions.as_ref(),
                    &key,
                    &access,
                    (event_store.clone(), cut, Some(stale)),
                    mixed(),
                    |index, _| visible.push(index)
                )
                .await
        );
        assert_eq!(visible, [1]);
        visible.clear();
        let restored = history(Some(peer.clone()), older.clone())
            .await
            .result
            .unwrap();
        assert_eq!(restored["messages"][0]["workspace_feedback"], json!(pick));
        let rows = race_history(replay(cut), async {
            host.facade()
                .replace_owned_resources(OwnedDelta::withdraw(&research_tokens), |_, _| {})
                .unwrap();
            install(research::registration());
        })
        .await;
        assert_eq!(rows, [1]);
        let mut old = pick.clone();
        old.items[0].revision = serde_json::from_value(json!("6")).unwrap();
        // Fill the page with live rows after stale candidates. Only authorized bytes count.
        let limit = crate::gateway::handlers::chat::MAX_HISTORY_FEEDBACK_BYTES;
        let wire_bytes =
            |selection: &Selection| json!({"workspace_feedback": selection}).to_string().len() - 1;
        let line_bytes = wire_bytes(&lines);
        let pick_bytes = wire_bytes(&pick);
        let raw_old = json!(old);
        let mut page = vec![(0, &raw_old, wire_bytes(&old))];
        page.extend((1..=3).map(|index| (index, &raw_lines, line_bytes)));
        page.extend((4..=2 + limit / pick_bytes).map(|index| (index, &raw_pick, pick_bytes)));
        let count = 3 + (limit - 3 * line_bytes) / pick_bytes;
        assert!(count < page.len() - 1);
        assert!(
            catalog
                .with_history_selection(
                    sessions.as_ref(),
                    &key,
                    &access,
                    (event_store.clone(), cut, catalog.history_research()),
                    page,
                    |index, _| visible.push(index)
                )
                .await
        );
        assert_eq!(visible, (1..=count).collect::<Vec<_>>());
        visible.clear();
    }
    assert!(
        catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                mixed(),
                |index, _| visible.push(index),
            )
            .await
    );
    assert_eq!(visible, [1, 2]);
    let later = crate::session::events::SessionEvent::RunStarted {
        workspace_evidence: None,
        run_id: "later".into(),
        at: 1,
        project_root: None,
        envelope: None,
        telecom_provenance: Default::default(),
    };
    let append = async {
        events.append(&key, cut.head + 1, &later, 1).await.unwrap();
    };
    if pick.version == 4 {
        assert_eq!(race_history(replay(cut), append).await, [2]);
    } else {
        append.await;
    }
    visible.clear();
    assert!(
        catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                mixed(),
                |index, _| visible.push(index),
            )
            .await
    );
    assert_eq!(visible, [2]);
    assert!(
        !catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                vec![(1, &raw_lines, 1)],
                |_, _| panic!("stale diff"),
            )
            .await
    );
    assert!(
        catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                single(),
                |index, _| assert_eq!(index, 0),
            )
            .await
    );
    // A rewind can retire this page while the session and lease stay unchanged.
    let retire = async {
        assert!(events.retire_from(&key, 1).await.unwrap() > 0);
    };
    if pick.version == 4 {
        assert!(race_history(replay(cut), retire).await.is_empty());
    } else {
        retire.await;
    }
    assert!(
        !catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                mixed(),
                |_, _| panic!("retired snapshot")
            )
            .await
    );
    let cut = events
        .load_recovery_events(&key)
        .await
        .unwrap()
        .cut
        .unwrap();
    let retired = history(Some(peer.clone()), older.clone())
        .await
        .result
        .unwrap();
    assert_eq!(retired["messages"][0]["content"], request.input);
    assert!(retired["messages"][0].get("workspace_feedback").is_none());
    let revoke = async {
        assert!(tree.revoke(&workbench::id()));
    };
    if pick.version == 4 {
        assert!(race_history(replay(cut), revoke).await.is_empty());
    } else {
        revoke.await;
    }
    assert!(
        !catalog
            .with_history_selection(
                sessions.as_ref(),
                &key,
                &access,
                (event_store.clone(), cut, catalog.history_research()),
                mixed(),
                |_, _| panic!("revoked history")
            )
            .await
    );
    let revoked = history(Some(peer.clone()), older).await.result.unwrap();
    assert!(revoked["messages"][0].get("workspace_feedback").is_none());
    assert!(active.resolve(&key, OWNER_USER_ID).await.is_err());
    assert!(scoped(OWNER_USER_ID, pick).await.is_err());
    host.close_and_await().await;
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn selection_versions_require_independent_negotiation() {
    use crate::gateway::server::connection::dispatch::workbench_test_origin_with_features;
    use aleph_protocol::system_hello::Feature::*;
    let features = [
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
        WorkspaceSelectionV4,
    ];
    for missing in 0..=features.len() {
        let mut granted = features.to_vec();
        if missing < features.len() {
            granted.remove(missing);
        }
        let origin = workbench_test_origin_with_features("research-selection", granted).await;
        assert_eq!(origin.admits_selection(4), missing == features.len());
    }
    for (extra, versions) in [
        (WorkspaceSheetV1, [true, false]),
        (WorkspaceSelectionV2, [false, true]),
    ] {
        let origin = workbench_test_origin_with_features(
            "selection-versions",
            vec![
                WorkspaceV1,
                WorkspaceCatalogV1,
                WorkspaceCatalogV2,
                LiveEvents,
                ChatTranscript,
                extra,
            ],
        )
        .await;
        assert_eq!(
            [origin.admits_selection(1), origin.admits_selection(2)],
            versions
        );
        assert!(!origin.admits_selection(3));
        assert!(!origin.admits_selection(4));
        origin.disconnected.cancel();
        assert!(origin.try_effect_guard().is_err());
    }
}
