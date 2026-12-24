use super::{directory, free_port, launch, proxy::Proxy, Process};
use crate::{
    capability::browser_source::BrowserCapabilitySource,
    exec::{
        allowed_decisions, ApprovalDecisionType, CommandAnalysis, ExecApprovalManager,
        ExecApprovalRequest, RiskLevel, SecurityKernel,
    },
    gateway::{security::store::SecurityStore, session_store::SessionStore},
    projects::{
        authz,
        worktrees::{checkout_directory, terminal_workspace, WorktreeService},
        ProjectStore,
    },
};
use aleph_protocol::{
    browser_workspace::{WorkspaceReply, WorkspaceRequest, WorkspaceTab},
    worktrees::*,
};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{watch, Mutex, RwLock};
use uuid::Uuid;

struct Pending {
    request: StartPreview,
    status: PreviewStatus,
    decision: watch::Receiver<Option<bool>>,
    ports: Vec<u16>,
    cwd: PathBuf,
    created: std::time::Instant,
}

struct Running {
    id: Uuid,
    process: Process,
    proxy: Proxy,
    provider_generation: Option<u64>,
    status: PreviewStatus,
    retiring: bool,
}

impl Running {
    fn tab(&self) -> Option<&WorkspaceTab> {
        match &self.status {
            PreviewStatus::Ready { tab, .. } => tab.as_ref(),
            _ => None,
        }
    }

    async fn verified(&self) -> bool {
        !self.retiring && self.process.alive() && self.process.owns_listener().await
    }
}

#[derive(Default)]
struct State {
    manual_group: Option<(Uuid, Option<u64>)>,
    pending: HashMap<OperationId, Pending>,
    running: HashMap<String, Running>,
}

pub(crate) struct Previews {
    #[cfg(test)]
    before_recheck: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    store: Arc<ProjectStore>,
    users: Arc<SecurityStore>,
    browser: Arc<BrowserCapabilitySource>,
    approvals: Arc<ExecApprovalManager>,
    config: Arc<RwLock<crate::config::Config>>,
    sessions: Arc<dyn SessionStore>,
    trees: Mutex<HashMap<WorktreeId, Arc<Mutex<State>>>>,
}

fn authorized(
    store: &ProjectStore,
    users: &SecurityStore,
    actor: &str,
    id: &WorktreeId,
) -> Result<WorktreeSnapshot, WorktreeError> {
    if !authz::is_active_principal(users, actor) {
        return Err(WorktreeError::Forbidden);
    }
    let (tree, workspace) = terminal_workspace(store, actor, id, authz::WorktreeAction::Read)?;
    checkout_directory(&workspace, &tree)?;
    Ok(tree)
}

impl Previews {
    pub(crate) fn new(
        store: Arc<ProjectStore>,
        users: Arc<SecurityStore>,
        browser: Arc<BrowserCapabilitySource>,
        approvals: Arc<ExecApprovalManager>,
        config: Arc<RwLock<crate::config::Config>>,
        sessions: Arc<dyn SessionStore>,
    ) -> Self {
        Self {
            store,
            users,
            browser,
            approvals,
            config,
            sessions,
            #[cfg(test)]
            before_recheck: Mutex::default(),
            trees: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn pause_before_recheck(&self, barrier: Arc<tokio::sync::Barrier>) {
        *self.before_recheck.lock().await = Some(barrier);
    }

    fn access(&self, actor: &str, id: &WorktreeId) -> Result<WorktreeSnapshot, WorktreeError> {
        authz::require_worktree_execution()?;
        authorized(&self.store, &self.users, actor, id)
    }

    async fn state(&self, id: &WorktreeId) -> Arc<Mutex<State>> {
        self.trees
            .lock()
            .await
            .entry(id.clone())
            .or_default()
            .clone()
    }

    // No asynchronous work may separate this final membership check from delivery.
    async fn verified_for_delivery(
        &self,
        actor: &str,
        tree: &WorktreeSnapshot,
        run: &Running,
    ) -> Result<bool, WorktreeError> {
        let verified = run.verified().await;
        self.access(actor, &tree.id)?;
        Ok(verified)
    }

    #[cfg(test)]
    pub(in crate::projects::worktrees) async fn assert_revoked_during_verification(
        &self,
        tree: &WorktreeSnapshot,
        process_id: &str,
    ) {
        let state = self.state(&tree.id).await;
        let locked = state.lock().await;
        let run = &locked.running[process_id];
        let actor = &tree.creator_id;
        self.access(actor, &tree.id).unwrap();
        let check = self.verified_for_delivery(actor, tree, run);
        tokio::pin!(check);
        // Poll through the lsof spawn, then remove the active user's membership
        // while the verification is suspended on the child process.
        tokio::select! {
            biased;
            _ = &mut check => panic!("expected pending socket verification"),
            _ = std::future::ready(()) => (),
        }
        assert!(self.store.remove_member(&tree.project_id.0, actor).unwrap());
        assert_eq!(check.await.unwrap_err(), WorktreeError::Forbidden);
        self.store.add_member(&tree.project_id.0, actor).unwrap();
    }

    async fn check_policy(
        &self,
        command: &PreviewCommand,
        ports: &[u16],
    ) -> Result<String, WorktreeError> {
        use crate::sandbox::{command_policy::normalize::normalize_complete, CommandPolicy};
        let config = self.config.read().await;
        let policy = config
            .sandbox
            .command_policy
            .clone()
            .into_policy()
            .map_err(|_| WorktreeError::Forbidden)?
            .unwrap_or_else(CommandPolicy::hardline_only);
        let kernel = SecurityKernel::from_config(&config.security);
        let mut choices = Vec::new();
        for port in ports {
            let (argv, env) = super::arguments(command, *port);
            let text = std::iter::once(&command.executable)
                .chain(&argv)
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let view = normalize_complete(&text).ok_or(WorktreeError::InvalidRequest)?;
            if !policy.evaluate(&text).blocked.is_empty()
                || (config.security.enable_custom_patterns
                    && matches!(kernel.assess_custom(&view), Some(RiskLevel::Blocked)))
            {
                return Err(WorktreeError::Forbidden);
            }
            choices
                .push(json!({"executable":command.executable,"argv":argv,"env":env,"port":port}));
        }
        Ok(json!({"preview":choices,"readiness_path":command.readiness_path}).to_string())
    }

    async fn approval_session(&self, tree: &WorktreeSnapshot) -> Result<String, WorktreeError> {
        use crate::gateway::{router::SessionKey, session_manager::SessionState};
        let attribution = crate::scope::ScopeAttribution::personal(&tree.creator_id);
        let scope = attribution.scope.render();
        let mut missing = None;
        let mut stopped = None;
        for resource in &tree.resources {
            let WorktreeResource::Session(session) = resource else {
                continue;
            };
            if self.store.session_worktree(&session.0)?.as_ref() != Some(&tree.id) {
                return Err(WorktreeError::Forbidden);
            }
            let key = SessionKey::from_key_string(&session.0).ok_or(WorktreeError::Conflict)?;
            let Some(meta) = self
                .sessions
                .get_metadata(&key)
                .await
                .map_err(|_| WorktreeError::Storage)?
            else {
                missing.get_or_insert((session, key));
                continue;
            };
            if meta.owner_user_id.as_ref() != Some(&tree.creator_id)
                || meta.scope_id.as_ref() != Some(&scope)
            {
                return Err(WorktreeError::Forbidden);
            }
            if meta.state != Some(SessionState::Stopped) {
                return Ok(session.0.clone());
            }
            stopped.get_or_insert(session.0.clone());
        }
        // Approval visibility only reads ownership. Never resume a stopped chat.
        let Some((session, key)) = missing else {
            return stopped.ok_or(WorktreeError::Conflict);
        };
        let meta = crate::scope::with_scope(Some(attribution), self.sessions.get_or_create(&key))
            .await
            .map_err(|_| WorktreeError::Storage)?;
        if meta.owner_user_id.as_ref() != Some(&tree.creator_id)
            || meta.scope_id.as_ref() != Some(&scope)
        {
            return Err(WorktreeError::Forbidden);
        }
        Ok(session.0.clone())
    }

    fn request_approval(
        &self,
        tree: &WorktreeSnapshot,
        session: String,
        cwd: PathBuf,
        command: String,
        request: StartPreview,
        ports: Vec<u16>,
    ) -> Pending {
        let card = ExecApprovalRequest {
            id: Uuid::new_v4().to_string(),
            command: command.clone(),
            cwd: Some(cwd.display().to_string()),
            analysis: CommandAnalysis::not_a_command(),
            agent_id: "main".into(),
            session_key: session,
            reason: Some("Start a worktree preview (alternate ports only on bind conflict)".into()),
            originator_user_id: Some(tree.creator_id.clone()),
            grant_key: None,
            allowed_decisions: allowed_decisions::once_only(),
        };
        let manager = self.approvals.clone();
        let (id, rx, timeout) = manager.register_pending(
            manager.create(&card, crate::exec::manager::DEFAULT_APPROVAL_TIMEOUT_MS),
        );
        let status = PreviewStatus::ApprovalRequired {
            approval_id: id.clone(),
            command,
            cwd: cwd.display().to_string(),
        };
        let (sender, decision) = watch::channel(None);
        tokio::spawn(async move {
            let result = manager.await_registered(id, rx, timeout).await;
            sender.send_replace(Some(matches!(
                result.decision,
                Some(ApprovalDecisionType::AllowOnce)
            )));
        });
        Pending {
            request,
            status,
            decision,
            ports,
            cwd,
            created: std::time::Instant::now(),
        }
    }

    pub(crate) async fn start(
        &self,
        service: &WorktreeService,
        actor: &str,
        input: StartPreview,
    ) -> Result<Value, WorktreeError> {
        let root = service.task_directory(actor, &input.id).await?.cwd;
        let state = self.state(&input.id).await;
        let mut locked = state.lock().await;
        let tree = self.access(actor, &input.id)?;
        let cwd = directory(&root, &input.command)?;
        service.check_private_path(actor, &cwd)?;
        let op = &input.operation_id;
        // Abandoned cards cannot launch without a second authorized call.
        locked.pending.retain(|key, pending| {
            key == op || pending.created.elapsed() < Duration::from_secs(180)
        });
        let Some(pending) = locked.pending.get(op) else {
            let ports = match input.command.port {
                CommandPort::Fixed(port) => vec![port],
                _ => (0..3)
                    .map(|_| free_port().map_err(|_| WorktreeError::Storage))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            let command = self.check_policy(&input.command, &ports).await?;
            let mut session = None;
            let receipt = match self.store.preview_receipt(&tree, op, &input, false) {
                Err(WorktreeError::NotFound) => {
                    session = Some(self.approval_session(&tree).await?);
                    self.access(actor, &tree.id)?;
                    self.store.preview_receipt(&tree, op, &input, true)?
                }
                other => other?,
            };
            if let Some(result) = receipt {
                if let Some(id) = result["process_id"].as_str() {
                    if let Some(run) = locked.running.get_mut(id) {
                        if self.verified_for_delivery(actor, &tree, run).await? {
                            return Ok(json!(run.status));
                        }
                        retire(&self.browser, &tree, run).await;
                    }
                    self.access(actor, &tree.id)?;
                    return Ok(json!(PreviewStatus::Exited {
                        process_id: id.into()
                    }));
                }
                self.access(actor, &tree.id)?;
                return Ok(result);
            }
            let pending = self.request_approval(
                &tree,
                session.expect("fresh reservation"),
                cwd,
                command,
                input.clone(),
                ports,
            );
            let status = json!(pending.status);
            locked.pending.insert(op.clone(), pending);
            return Ok(status);
        };
        if pending.request != input || pending.cwd != cwd {
            return Err(WorktreeError::Conflict);
        }
        let decision = *pending.decision.borrow();
        let Some(allowed) = decision else {
            return Ok(json!(pending.status));
        };
        if !allowed || pending.created.elapsed() > Duration::from_secs(180) {
            locked.pending.remove(op);
            let status = json!(PreviewStatus::Denied);
            self.store.finish_preview(&tree, op, &status)?;
            return Ok(status);
        }
        // Lifecycle takes the checkout lease before this mutex. Never invert that order.
        let decision = pending.decision.clone();
        drop(locked);
        #[cfg(test)]
        if let Some(barrier) = self.before_recheck.lock().await.take() {
            barrier.wait().await;
            barrier.wait().await;
        }
        if service.task_directory(actor, &input.id).await?.cwd != root {
            return Err(WorktreeError::Conflict);
        }
        let mut locked = state.lock().await;
        let pending = locked.pending.get(op).ok_or(WorktreeError::Conflict)?;
        self.check_policy(&input.command, &pending.ports).await?;
        if !pending.decision.same_channel(&decision)
            || *pending.decision.borrow() != Some(true)
            || pending.request != input
            || pending.cwd != directory(&root, &input.command)?
            || pending.created.elapsed() > Duration::from_secs(180)
            || self.access(actor, &tree.id)?.revision != tree.revision
        {
            return Err(WorktreeError::Conflict);
        }
        service.check_private_path(actor, &pending.cwd)?;
        let pending = locked.pending.remove(op).ok_or(WorktreeError::Conflict)?;
        let mut ports = pending.ports.into_iter();
        let (process, proxy) = match launch(&root, &input.command, || {
            ports
                .next()
                .ok_or_else(|| std::io::Error::other("no approved port"))
        })
        .await
        {
            Ok(ready) => ready,
            Err(failure) => {
                let status = json!(PreviewStatus::Failed {
                    attempts: failure.attempts,
                    reason: failure.reason.into()
                });
                self.store.finish_preview(&tree, op, &status)?;
                return Ok(status);
            }
        };
        self.access(actor, &tree.id)?;
        let url = format!(
            "http://127.0.0.1:{}{}",
            proxy.port, input.command.readiness_path
        );
        let id = Uuid::new_v4();
        let process_id = id.to_string();
        // Publish cleanup responsibility before dispatch. If the caller goes
        // away mid-open, the monitor sees a retiring run as soon as it unlocks.
        let running = locked.running.entry(process_id.clone()).or_insert(Running {
            id,
            process,
            proxy,
            provider_generation: None,
            status: PreviewStatus::Exited {
                process_id: process_id.clone(),
            },
            retiring: true,
        });
        self.monitor(tree.clone(), state.clone(), process_id.clone());
        let (tab, warning) = match self
            .browser
            .preview_with_dispatch(
                &tree,
                Some((id, running.proxy.port)),
                None,
                WorkspaceRequest::Open { url: url.clone() },
                &mut running.provider_generation,
            )
            .await
        {
            Ok(WorkspaceReply::Tab { tab }) if tab.warning.is_none() && tab.url == url => {
                (Some(tab), None)
            }
            Ok(WorkspaceReply::Tab { tab }) => (
                Some(tab),
                Some("Automatic navigation unconfirmed. Check the address manually.".into()),
            ),
            Err(WorktreeError::Conflict) => (
                None,
                Some("Preview navigation rejected by browser policy.".into()),
            ),
            _ => (
                None,
                Some("Browser isolation unavailable. Automatic preview disabled.".into()),
            ),
        };
        let unconfirmed = warning.is_some();
        running.status = PreviewStatus::Ready {
            process_id: process_id.clone(),
            attempts: running.process.attempts,
            port: running.process.port,
            url,
            tab,
            warning,
        };
        let ready = (!unconfirmed || close_bound(&self.browser, &tree, running).await)
            && running.process.alive()
            && running.process.owns_listener().await;
        let result = if !ready {
            retire(&self.browser, &tree, running).await;
            json!(PreviewStatus::Exited { process_id })
        } else {
            json!(running.status)
        };
        if let Err(error) = self.access(actor, &tree.id) {
            retire(&self.browser, &tree, running).await;
            return Err(error);
        }
        if let Err(error) = self.store.finish_preview(&tree, op, &result) {
            retire(&self.browser, &tree, running).await;
            return Err(error);
        }
        running.retiring = !ready;
        Ok(result)
    }

    fn monitor(&self, tree: WorktreeSnapshot, state: Arc<Mutex<State>>, id: String) {
        let store = self.store.clone();
        let users = self.users.clone();
        let browser = self.browser.clone();
        let state = Arc::downgrade(&state);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(state) = state.upgrade() else {
                    return;
                };
                let mut state = state.lock().await;
                let Some(running) = state.running.get_mut(&id) else {
                    return;
                };
                if running.verified().await
                    && authorized(&store, &users, &tree.creator_id, &tree.id).is_ok()
                {
                    continue;
                }
                if retire(&browser, &tree, running).await {
                    state.running.remove(&id);
                    return;
                }
            }
        });
    }

    pub(crate) async fn stop_worktree(&self, tree: &WorktreeSnapshot) -> bool {
        let state = self.state(&tree.id).await;
        let mut state = state.lock().await;
        state.pending.clear();
        if let Some((group, Some(generation))) = state.manual_group {
            if !self.browser.revoke_preview(tree, group, generation).await {
                return false;
            }
        }
        state.manual_group = None;
        for id in state.running.keys().cloned().collect::<Vec<_>>() {
            if let Some(running) = state.running.get_mut(&id) {
                if !retire(&self.browser, tree, running).await {
                    return false;
                }
                state.running.remove(&id);
            }
        }
        true
    }

    pub(crate) async fn stop(
        &self,
        actor: &str,
        input: StopPreview,
    ) -> Result<Value, WorktreeError> {
        self.access(actor, &input.id)?;
        let state = self.state(&input.id).await;
        let mut state = state.lock().await;
        let tree = self.access(actor, &input.id)?;
        if let Some(result) = self.store.preview_receipt(
            &tree,
            &input.operation_id,
            &input,
            state.running.contains_key(&input.process_id),
        )? {
            return Ok(result);
        }
        let running = state
            .running
            .get_mut(&input.process_id)
            .ok_or(WorktreeError::NotFound)?;
        let stopped = retire(&self.browser, &tree, running).await;
        if stopped {
            state.running.remove(&input.process_id);
        }
        let result = json!({"stopped":stopped,"process_id":input.process_id});
        self.store
            .finish_preview(&tree, &input.operation_id, &result)?;
        Ok(result)
    }

    pub(crate) async fn list(&self, actor: &str, id: &WorktreeId) -> Result<Value, WorktreeError> {
        self.access(actor, id)?;
        let state = self.state(id).await;
        let mut state = state.lock().await;
        let tree = self.access(actor, id)?;
        self.refresh(&tree, &mut state).await;
        self.access(actor, id)?;
        Ok(json!(state
            .running
            .values()
            .filter(|run| !run.retiring)
            .map(|run| &run.status)
            .collect::<Vec<_>>()))
    }

    async fn refresh(&self, tree: &WorktreeSnapshot, state: &mut State) {
        for run in state.running.values_mut() {
            if !run.verified().await {
                retire(&self.browser, tree, run).await;
            }
        }
    }

    pub(crate) async fn viewer(
        &self,
        actor: &str,
        input: PreviewViewer,
    ) -> Result<Value, WorktreeError> {
        self.access(actor, &input.id)?;
        let state = self.state(&input.id).await;
        // Serialize the provider call and generation publication with stop.
        let mut state = state.lock().await;
        let tree = self.access(actor, &input.id)?;
        let bound = match &input.operation {
            WorkspaceRequest::Tab { tab, .. } => state
                .running
                .values_mut()
                .find(|run| run.tab().is_some_and(|t| t.id == *tab)),
            WorkspaceRequest::List => {
                self.refresh(&tree, &mut state).await;
                None
            }
            WorkspaceRequest::Open { .. } => None,
        };
        let Some(run) = bound else {
            // Manual tabs have no loopback grant, even for a known URL.
            let mut reply = if matches!(&input.operation, WorkspaceRequest::Open { .. }) {
                let (group, generation) = state
                    .manual_group
                    .get_or_insert_with(|| (Uuid::new_v4(), None));
                self.browser
                    .preview_with_dispatch(&tree, None, Some(*group), input.operation, generation)
                    .await?
            } else {
                self.browser.preview(&tree, None, input.operation).await?
            };
            self.access(actor, &input.id)?;
            if let WorkspaceReply::Tabs { tabs } = &mut reply {
                tabs.retain(|tab| {
                    !state
                        .running
                        .values()
                        .any(|r| r.retiring && r.tab().is_some_and(|t| t.id == tab.id))
                });
            }
            return Ok(json!(reply));
        };
        if !run.verified().await {
            retire(&self.browser, &tree, run).await;
            return Err(WorktreeError::Conflict);
        }
        let reply = self
            .browser
            .preview(&tree, Some((run.id, run.proxy.port)), input.operation)
            .await?;
        if let PreviewStatus::Ready { tab, .. } = &mut run.status {
            match &reply {
                WorkspaceReply::Tab { tab: next } | WorkspaceReply::Frame { tab: next, .. } => {
                    *tab = Some(next.clone())
                }
                WorkspaceReply::Closed => {
                    *tab = None;
                    run.provider_generation = None;
                }
                _ => return Err(WorktreeError::Conflict),
            }
        }
        if !self.verified_for_delivery(actor, &tree, run).await? {
            retire(&self.browser, &tree, run).await;
            return Err(WorktreeError::Conflict);
        }
        Ok(json!(reply))
    }
}

async fn close_bound(
    browser: &BrowserCapabilitySource,
    tree: &WorktreeSnapshot,
    running: &mut Running,
) -> bool {
    if let Some(generation) = running.provider_generation {
        if !browser.revoke_preview(tree, running.id, generation).await {
            return false;
        }
        running.provider_generation = None;
    }
    if let PreviewStatus::Ready { tab, .. } = &mut running.status {
        *tab = None;
    }
    true
}

async fn retire(
    browser: &BrowserCapabilitySource,
    tree: &WorktreeSnapshot,
    running: &mut Running,
) -> bool {
    running.retiring = true;
    running.proxy.revoke().await;
    let closed = close_bound(browser, tree, running).await;
    running.process.stop().await && closed
}
