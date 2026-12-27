use super::{
    domain::{valid_identifier, Binding, BindingRecord, DelegationError, Grant, Result},
    registration::{input_schema, Registration, TOOL},
    store::{load, Store},
    transition::{Attempt, Change, Due, Outcome, Row},
};
use crate::{
    gateway::{
        caller_identity::current_session_control_user,
        handoff::{DelegationAccess, DelegationTurn, HandoffError, HandoffService},
        mcp_provider::ProviderSnapshot,
        router::SessionKey,
    },
    mcp::manager::{McpBinding, McpManagerHandle},
    scope::{current_scope, ScopeAttribution, ScopeId},
    session::events::RunHandoff,
    sync_primitives::Arc,
};
use aleph_mcp_provider_ipc::CatalogSnapshot;
use aleph_protocol::pr_delegation::{AttemptKind, Preset};
use rusqlite::Connection;

#[derive(Clone, Copy)]
pub(crate) enum Action<'a> {
    View(&'a str),
    Resume(&'a str),
    Read,
    Send,
}

fn owner(principal: &str) -> Result<()> {
    if current_session_control_user().as_deref() != Some(principal)
        || current_scope() != Some(ScopeAttribution::personal(principal))
    {
        return Err(DelegationError::ScopeMismatch);
    }
    Ok(())
}

impl From<HandoffError> for DelegationError {
    fn from(error: HandoffError) -> Self {
        match error {
            HandoffError::Unavailable => Self::Unavailable,
            _ => Self::ScopeMismatch,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Authority {
    source: Arc<Source>,
}

struct Source {
    handoff: HandoffService,
    registration: Registration,
    manager: McpManagerHandle,
}

struct Lease {
    turn: DelegationTurn,
    binding: Binding,
    connection: McpBinding,
    catalog: Arc<CatalogSnapshot>,
}

enum Access {
    Control,
    History(Arc<Source>, DelegationAccess),
    Live(Arc<Source>, Lease, Option<AttemptKind>),
}

pub(crate) struct Permit {
    store: Store,
    due: Due,
    grant: Grant,
    original: Binding,
    access: Access,
    read_entry: Option<crate::tools::scoped::McpReadEntry>,
    pipe: Option<uuid::Uuid>,
    pub(super) stop: Option<Arc<super::runtime::Stop>>,
}

impl Source {
    fn target(&self, principal: &str, grant: &Grant) -> Result<SessionKey> {
        let draft = grant.draft();
        let m = &self.registration.manifest;
        if draft.source != m.definition.id
            || draft.account != m.account
            || principal != m.recipient
            || !m.locations.contains(&draft.destination)
        {
            return Err(DelegationError::ScopeMismatch);
        }
        SessionKey::from_key_string(&draft.session)
            .filter(|key| key.to_key_string() == draft.session)
            .ok_or(DelegationError::InvalidTarget)
    }

    fn binding(
        &self,
        principal: &str,
        grant: &Grant,
        handoff: RunHandoff,
        agent_stamp: uuid::Uuid,
    ) -> Result<Binding> {
        let m = &self.registration.manifest;
        Binding::restore(BindingRecord {
            principal: principal.into(),
            scope: ScopeId::Personal(principal.into()),
            session: grant.draft().session.clone(),
            handoff,
            agent_stamp,
            source_instance: m.source_instance.to_string(),
            source_version: m.source_version,
            recipient: m.recipient.clone(),
            destination_instance: m.destination_instance.to_string(),
            destination_version: m.destination_version,
        })
    }

    fn saved_target(&self, grant: &Grant, original: &Binding) -> Result<SessionKey> {
        let saved = original.record();
        let key = self.target(&saved.principal, grant)?;
        let expected = self.binding(
            &saved.principal,
            grant,
            saved.handoff.clone(),
            saved.agent_stamp,
        )?;
        if &expected != original {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(key)
    }

    async fn handoff_conflict(&self, grant: &Grant, original: Option<&Binding>) -> DelegationError {
        let Some(original) = original else {
            return DelegationError::ScopeMismatch;
        };
        let Ok(key) = self.saved_target(grant, original) else {
            return DelegationError::ScopeMismatch;
        };
        let saved = original.record();
        // Watch invalidation alone also covers deletion, replacement and unrelated registry edits.
        if self
            .handoff
            .delegation_binding_changed(&key, &saved.handoff, saved.agent_stamp)
            .await
            && self.with_definition(|_, _| Ok(())).is_ok()
        {
            DelegationError::BindingChanged
        } else {
            DelegationError::ScopeMismatch
        }
    }

    fn with_definition<T>(
        &self,
        check: impl FnOnce(
            Option<&McpBinding>,
            tokio::sync::watch::Ref<'_, ProviderSnapshot>,
        ) -> Result<T>,
    ) -> Result<T> {
        let m = &self.registration.manifest;
        self.registration.check_files()?;
        self.manager
            .with_active_definition(
                &m.definition.id,
                &m.provider_revision,
                |binding, provider| {
                    // Retirement outranks a transient disconnect, including after a failed config write.
                    {
                        let conn = self.registration.store.connect()?;
                        self.registration.check(&conn)?;
                    }
                    check(binding, provider)
                },
            )
            .ok_or(DelegationError::ScopeMismatch)?
    }

    fn check_tool(&self, catalog: &CatalogSnapshot) -> Result<()> {
        let expected = format!("{}:{TOOL}", self.registration.manifest.definition.id);
        let mut tools = catalog
            .tools
            .iter()
            .filter(|tool| tool.name == expected || tool.name == TOOL);
        let tool = tools.next().ok_or(DelegationError::ScopeMismatch)?;
        if tool.name != expected
            || tool.input_schema != input_schema()
            || tool.requires_confirmation
            || tools.next().is_some()
        {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(())
    }

    fn with_catalog<T>(
        &self,
        check: impl FnOnce(
            &McpBinding,
            &Arc<CatalogSnapshot>,
            tokio::sync::watch::Ref<'_, ProviderSnapshot>,
        ) -> Result<T>,
    ) -> Result<T> {
        self.with_definition(|binding, provider| {
            let binding = binding.ok_or(DelegationError::Unavailable)?;
            binding
                .with_ready_catalog(|catalog| {
                    self.check_tool(catalog)?;
                    check(binding, catalog, provider)
                })
                .ok_or(DelegationError::Unavailable)?
        })
    }
}

impl Authority {
    pub(crate) async fn new(
        registration: Registration,
        manager: &McpManagerHandle,
        handoff: &HandoffService,
    ) -> Result<Self> {
        registration.attach(manager).await?;
        Ok(Self {
            source: Arc::new(Source {
                registration,
                manager: manager.clone(),
                handoff: handoff.clone(),
            }),
        })
    }

    pub(super) async fn check_catalog(&self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut waiting_for = None;
        loop {
            // Revalidate the registration and exact connection after each refresh.
            let pending = self.source.with_definition(|binding, _| {
                let binding = binding.ok_or(DelegationError::Unavailable)?;
                if waiting_for.as_ref().is_some_and(|key| key != binding.key()) {
                    return Err(DelegationError::Unavailable);
                }
                match binding.with_ready_catalog(|catalog| self.source.check_tool(catalog)) {
                    Some(result) => result.map(|()| None),
                    None => Ok(Some(binding.clone())),
                }
            })?;
            let Some(binding) = pending else {
                return Ok(());
            };
            waiting_for = Some(binding.key().clone());
            match tokio::time::timeout_at(deadline, binding.wait_for_catalog_refresh()).await {
                Ok(true) if tokio::time::Instant::now() < deadline => {}
                _ => return Err(DelegationError::Unavailable),
            }
        }
    }

    pub(super) fn presets(&self, user: &str) -> Result<Vec<Preset>> {
        owner(user)?;
        let m = &self.registration().manifest;
        if m.recipient != user
            || !valid_identifier(&m.definition.id)
            || !valid_identifier(&m.account)
        {
            return Err(DelegationError::ScopeMismatch);
        }
        self.source.with_catalog(|_, _, _| Ok(()))?;
        Ok(m.locations
            .iter()
            .filter(|location| valid_identifier(location))
            .map(|destination| Preset {
                source: m.definition.id.clone(),
                account: m.account.clone(),
                destination: destination.clone(),
            })
            .collect())
    }

    pub(super) fn registration(&self) -> &Registration {
        &self.source.registration
    }

    pub(super) fn source_id(&self, store: &Store) -> Result<&str> {
        let registration = &self.source.registration;
        if !store.shares_connection(&registration.store) {
            return Err(DelegationError::Conflict);
        }
        Ok(&registration.manifest.definition.id)
    }

    async fn lease(
        &self,
        principal: &str,
        grant: &Grant,
        original: Option<&Binding>,
    ) -> Result<Lease> {
        let key = self.source.target(principal, grant)?;
        let turn = match self
            .source
            .handoff
            .delegation_turn(&key, original.map(|b| &b.record().handoff))
            .await
        {
            Err(HandoffError::Conflict) => {
                return Err(self.source.handoff_conflict(grant, original).await)
            }
            result => result?,
        };
        let binding = self
            .source
            .binding(principal, grant, turn.turn.run_handoff(), turn.stamp)?;
        if original.is_some_and(|b| b != &binding) {
            return Err(DelegationError::ScopeMismatch);
        }
        let (connection, catalog) = self
            .source
            .with_catalog(|binding, catalog, _| Ok((binding.clone(), catalog.clone())))?;
        if !turn.access.valid() {
            return Err(self.source.handoff_conflict(grant, original).await);
        }
        Ok(Lease {
            turn,
            binding,
            connection,
            catalog,
        })
    }

    pub(crate) async fn bind(&self, principal: &str, grant: &Grant) -> Result<Binding> {
        owner(principal)?;
        Ok(self.lease(principal, grant, None).await?.binding)
    }

    // Keep the handoff, definition, live catalog and registration current through commit.
    pub(super) async fn confirm<T>(
        &self,
        grant: &Grant,
        expected: &Binding,
        commit: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> Result<T> {
        let user = &expected.record().principal;
        owner(user)?;
        let lease = self.lease(user, grant, None).await?;
        if &lease.binding != expected {
            return Err(DelegationError::BindingChanged);
        }
        lease
            .turn
            .deliver(|| {
                self.source.with_catalog(|_, catalog, _| {
                    if !Arc::ptr_eq(&lease.catalog, catalog) {
                        return Err(DelegationError::Unavailable);
                    }
                    let mut conn = self.source.registration.store.connect()?;
                    self.source.registration.check(&conn)?;
                    commit(&mut conn)
                })
            })
            .await?
    }

    pub(crate) async fn authorize(&self, row: &Row, action: Action<'_>) -> Result<Permit> {
        let store = &self.source.registration.store;
        let principal = &row.binding.record().principal;
        let access = match action {
            Action::View(user) => {
                verify_owner(row, user)?;
                let key = self.source.saved_target(&row.grant, &row.binding)?;
                let proof = &row.binding.record().handoff;
                let saved = store.get(&row.id)?;
                let access = self
                    .source
                    .handoff
                    .delegation_history(
                        &key,
                        proof,
                        &saved.progress.history_agents,
                        saved.binding.record().agent_stamp,
                    )
                    .await?;
                Access::History(self.source.clone(), access)
            }
            Action::Resume(user) => {
                verify_owner(row, user)?;
                let current = self.lease(principal, &row.grant, None).await?;
                if !row.binding.can_resume_with(&current.binding) {
                    return Err(DelegationError::ScopeMismatch);
                }
                Access::Live(self.source.clone(), current, None)
            }
            Action::Read | Action::Send => {
                let lease = self
                    .lease(principal, &row.grant, Some(&row.binding))
                    .await?;
                let kind = if matches!(action, Action::Read) {
                    AttemptKind::Read
                } else {
                    AttemptKind::Send
                };
                Access::Live(self.source.clone(), lease, Some(kind))
            }
        };
        Permit::issue(store, row, access)
    }
}

fn verify_owner(row: &Row, user: &str) -> Result<()> {
    owner(user)?;
    let binding = row.binding.record();
    if binding.principal != user || binding.scope != ScopeId::Personal(user.into()) {
        return Err(DelegationError::ScopeMismatch);
    }
    Ok(())
}

impl Permit {
    /// Authorizes only owner control state and stopping, even when no runtime is mounted.
    pub(crate) fn control(store: &Store, row: &Row, user: &str) -> Result<Self> {
        verify_owner(row, user)?;
        Self::issue(store, row, Access::Control)
    }

    fn issue(store: &Store, row: &Row, access: Access) -> Result<Self> {
        let permit = Self {
            store: store.clone(),
            due: row.due(),
            grant: row.grant.clone(),
            original: row.binding.clone(),
            read_entry: None,
            pipe: None,
            stop: None,
            access,
        };
        permit.validate()?;
        Ok(permit)
    }

    pub(crate) fn binding(&self) -> Option<&Binding> {
        match &self.access {
            Access::Live(_, lease, None) => Some(&lease.binding),
            _ => None,
        }
    }

    pub(crate) fn read_target(&self) -> Result<(&McpBinding, u64, &Grant)> {
        match &self.access {
            Access::Live(_, lease, Some(AttemptKind::Read)) => {
                Ok((&lease.connection, lease.catalog.revision, &self.grant))
            }
            _ => Err(DelegationError::ScopeMismatch),
        }
    }

    pub(super) fn principal(&self) -> &str {
        &self.original.record().principal
    }

    pub(super) fn read_unavailable(&self) -> DelegationError {
        // A stale mount can also mean the live catalog removed the granted tool.
        // Validate the original lease only. Never acquire a replacement permit.
        self.validate()
            .err()
            .unwrap_or(DelegationError::Unavailable)
    }

    pub(super) fn read_entry_error(
        &self,
        error: crate::tools::service::ToolError,
    ) -> DelegationError {
        match error {
            crate::tools::service::ToolError::Execution { .. } => self.read_unavailable(),
            _ => DelegationError::ScopeMismatch,
        }
    }

    pub(super) fn with_read_entry(mut self, entry: crate::tools::scoped::McpReadEntry) -> Self {
        self.read_entry = Some(entry);
        self
    }

    fn current(&self, conn: &Connection) -> Result<()> {
        let row = load(conn, &self.due.id)?.ok_or(DelegationError::NotFound)?;
        if row.control_version != self.due.control_version
            || matches!(self.access, Access::Live(_, _, Some(_)))
                && row.observation_seq != self.due.observation_seq
            || row.grant != self.grant
            || row.binding != self.original
        {
            return Err(DelegationError::Conflict);
        }
        Ok(())
    }

    fn with_lease<T>(
        &self,
        source: &Source,
        lease: &Lease,
        f: impl FnOnce(
            &McpBinding,
            &mut Connection,
            tokio::sync::watch::Ref<'_, ProviderSnapshot>,
        ) -> Result<T>,
    ) -> Result<T> {
        source.with_catalog(|binding, catalog, provider| {
            if !Arc::ptr_eq(&lease.catalog, catalog) {
                return Err(DelegationError::Unavailable);
            }
            let mut conn = self.store.connect()?;
            source.registration.check(&conn)?;
            self.current(&conn)?;
            f(binding, &mut conn, provider)
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match &self.access {
            Access::Control => self.current(&*self.store.connect()?),
            Access::History(source, access) if access.valid() => {
                source.with_definition(|_, _| self.current(&*self.store.connect()?))
            }
            Access::Live(source, lease, _) if lease.turn.access.valid() => {
                self.with_lease(source, lease, |_, _, _| Ok(()))
            }
            _ => Err(DelegationError::ScopeMismatch),
        }
    }

    pub(super) fn until_stop(mut self, stop: &Arc<super::runtime::Stop>) -> Self {
        self.stop = Some(stop.clone());
        self
    }

    pub(super) fn for_pipe(mut self, pipe: uuid::Uuid) -> Self {
        self.pipe = Some(pipe);
        self
    }

    pub(super) async fn admit(self, clock: impl FnOnce() -> i64) -> Result<Attempt> {
        self.commit(|kind, _, conn, _| {
            let change = match kind {
                AttemptKind::Read if self.read_entry.is_some() => {
                    Change::ClaimRead(self.due.clone())
                }
                AttemptKind::Send => Change::ClaimSend(self.due.clone()),
                _ => return Err(DelegationError::ScopeMismatch),
            };
            match self
                .store
                .apply_guarded(conn, change, clock, self.stop.as_deref())?
            {
                Outcome::Attempt(attempt) => Ok(attempt),
                _ => Err(DelegationError::Conflict),
            }
        })
        .await
    }

    /// The callback must transfer to a reserved executor slot synchronously. Await I/O after return.
    pub(crate) async fn dispatch<T>(
        self,
        attempt: &Attempt,
        clock: impl FnOnce() -> i64,
        enqueue: impl FnOnce(&McpBinding, &Grant) -> T,
    ) -> Result<T> {
        self.commit(|kind, binding, conn, provider| {
            if attempt.delegation_id != self.due.id || kind != attempt.kind {
                return Err(DelegationError::ScopeMismatch);
            }
            let change = match self.pipe {
                Some(pipe) => Change::PipeDispatch(attempt.clone(), pipe),
                None => Change::Dispatched(attempt.clone()),
            };
            let outcome = self
                .store
                .apply_guarded(conn, change, clock, self.stop.as_deref())?;
            if !matches!(outcome, Outcome::Projection(_)) {
                return Err(DelegationError::Conflict);
            }
            // ProviderSession::fence holds client.state before writing status. Reads must
            // enter that exact session without pinning status. Sends retain it through enqueue.
            if kind == AttemptKind::Read {
                drop(provider);
            }
            if let Some(stop) = &self.stop {
                stop.before_transfer(attempt)?;
            }
            Ok(enqueue(binding, &self.grant))
        })
        .await
    }

    async fn commit<T>(
        &self,
        f: impl FnOnce(
            AttemptKind,
            &McpBinding,
            &mut Connection,
            tokio::sync::watch::Ref<'_, ProviderSnapshot>,
        ) -> Result<T>,
    ) -> Result<T> {
        let Access::Live(source, lease, Some(kind)) = &self.access else {
            return Err(DelegationError::ScopeMismatch);
        };
        match lease
            .turn
            .deliver(|| {
                let submit = || {
                    self.with_lease(source, lease, |binding, conn, provider| {
                        if let Some(stop) = &self.stop {
                            stop.check()?;
                        }
                        f(*kind, binding, conn, provider)
                    })
                };
                match &self.read_entry {
                    Some(entry) => entry
                        .commit(
                            &lease.turn.tool_permissions,
                            &self.grant.read_arguments(),
                            submit,
                        )
                        .map_err(|error| self.read_entry_error(error))?,
                    None => submit(),
                }
            })
            .await
        {
            Err(HandoffError::Conflict) => Err(source
                .handoff_conflict(&self.grant, Some(&self.original))
                .await),
            result => result?,
        }
    }
}
