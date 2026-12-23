use super::{
    domain::{Binding, BindingRecord, DelegationError, Grant, Result},
    registration::{input_schema, Registration, TOOL},
    store::load,
    transition::{Attempt, Change, Due, Outcome, Row},
};
use crate::{
    gateway::{
        caller_identity::current_session_control_user,
        handoff::{DelegationTurn, HandoffService},
        router::SessionKey,
    },
    mcp::manager::{McpBinding, McpManagerHandle},
    scope::{current_scope, ScopeAttribution, ScopeId},
    sync_primitives::Arc,
};
use aleph_mcp_provider_ipc::CatalogSnapshot;
use aleph_protocol::pr_delegation::AttemptKind;
use rusqlite::Connection;

#[derive(Clone, Copy)]
pub(crate) enum Action<'a> {
    View(&'a str),
    Stop(&'a str),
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

pub(crate) struct Authority<'a> {
    registration: Arc<Registration>,
    manager: McpManagerHandle,
    handoff: &'a HandoffService,
}

struct Lease {
    turn: DelegationTurn,
    binding: Binding,
    source: McpBinding,
    catalog: Arc<CatalogSnapshot>,
}

pub(crate) struct Permit {
    registration: Arc<Registration>,
    manager: McpManagerHandle,
    due: Due,
    grant: Grant,
    original: Binding,
    dispatch_kind: Option<AttemptKind>,
    lease: Option<Lease>,
}

impl<'a> Authority<'a> {
    pub(crate) async fn new(
        registration: Registration,
        manager: &McpManagerHandle,
        handoff: &'a HandoffService,
    ) -> Result<Self> {
        registration.attach(manager).await?;
        Ok(Self {
            registration: Arc::new(registration),
            manager: manager.clone(),
            handoff,
        })
    }

    async fn lease(
        &self,
        principal: &str,
        grant: &Grant,
        original: Option<&Binding>,
    ) -> Result<Lease> {
        let draft = grant.draft();
        let m = &self.registration.manifest;
        if draft.source != m.definition.id
            || draft.account != m.account
            || principal != m.recipient
            || !m.locations.contains(&draft.destination)
        {
            return Err(DelegationError::ScopeMismatch);
        }
        let key = SessionKey::from_key_string(&draft.session)
            .filter(|key| key.to_key_string() == draft.session)
            .ok_or(DelegationError::InvalidTarget)?;
        let turn = self
            .handoff
            .delegation_turn(&key, original.map(|b| &b.record().handoff))
            .await
            .map_err(|_| DelegationError::ScopeMismatch)?;
        let binding = Binding::restore(BindingRecord {
            principal: principal.into(),
            scope: ScopeId::Personal(principal.into()),
            session: draft.session.clone(),
            handoff: turn.turn.run_handoff(),
            source_instance: m.source_instance.to_string(),
            source_version: m.source_version,
            recipient: m.recipient.clone(),
            destination_instance: m.destination_instance.to_string(),
            destination_version: m.destination_version,
        })?;
        if original.is_some_and(|b| b != &binding) {
            return Err(DelegationError::ScopeMismatch);
        }
        let (source, catalog) = self
            .manager
            .with_current_catalog(
                &draft.source,
                &m.provider_revision,
                |source, catalog, _provider| {
                    let expected = format!("{}:{TOOL}", draft.source);
                    let mut tools = catalog
                        .tools
                        .iter()
                        .filter(|tool| tool.name == expected || tool.name == TOOL);
                    let tool = tools.next()?;
                    (tool.name == expected
                        && tool.input_schema == input_schema()
                        && !tool.requires_confirmation
                        && tools.next().is_none())
                    .then(|| (source.clone(), catalog.clone()))
                },
            )
            .flatten()
            .ok_or(DelegationError::ScopeMismatch)?;
        let conn = self.registration.store.connect()?;
        self.registration.check(&conn)?;
        if !turn.valid() {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(Lease {
            turn,
            binding,
            source,
            catalog,
        })
    }

    pub(crate) async fn bind(&self, principal: &str, grant: &Grant) -> Result<Binding> {
        owner(principal)?;
        Ok(self.lease(principal, grant, None).await?.binding)
    }

    pub(crate) async fn authorize(&self, row: &Row, action: Action<'_>) -> Result<Permit> {
        let principal = &row.binding.record().principal;
        if let Action::Stop(user) | Action::View(user) | Action::Resume(user) = action {
            owner(user)?;
            if user != principal {
                return Err(DelegationError::ScopeMismatch);
            }
        }
        let lease = match action {
            Action::Stop(_) => None,
            Action::Read | Action::Send => Some(
                self.lease(principal, &row.grant, Some(&row.binding))
                    .await?,
            ),
            Action::View(_) | Action::Resume(_) => {
                let current = self.lease(principal, &row.grant, None).await?;
                if !row.binding.can_resume_with(&current.binding)
                    || matches!(action, Action::View(_)) && current.binding != row.binding
                {
                    return Err(DelegationError::ScopeMismatch);
                }
                Some(current)
            }
        };
        let dispatch_kind = match action {
            Action::Read => Some(AttemptKind::Read),
            Action::Send => Some(AttemptKind::Send),
            _ => None,
        };
        let permit = Permit {
            registration: self.registration.clone(),
            manager: self.manager.clone(),
            due: row.due(),
            grant: row.grant.clone(),
            original: row.binding.clone(),
            dispatch_kind,
            lease,
        };
        permit.validate()?;
        Ok(permit)
    }
}

impl Permit {
    pub(crate) fn binding(&self) -> Option<&Binding> {
        self.lease.as_ref().map(|lease| &lease.binding)
    }

    /// Prepare the scoped call on this exact connection. Dispatch will reject a changed catalog.
    pub(crate) fn read_target(&self) -> Result<(&McpBinding, u64, &Grant)> {
        let lease = self
            .lease
            .as_ref()
            .filter(|_| self.dispatch_kind == Some(AttemptKind::Read))
            .ok_or(DelegationError::ScopeMismatch)?;
        Ok((&lease.source, lease.catalog.revision, &self.grant))
    }

    fn current(&self, conn: &Connection) -> Result<()> {
        let row = load(conn, &self.due.id)?.ok_or(DelegationError::NotFound)?;
        if row.due() != self.due || row.grant != self.grant || row.binding != self.original {
            return Err(DelegationError::Conflict);
        }
        Ok(())
    }

    fn with_lease<T>(
        &self,
        lease: &Lease,
        f: impl FnOnce(
            &McpBinding,
            &mut Connection,
            tokio::sync::watch::Ref<'_, crate::gateway::mcp_provider::ProviderSnapshot>,
        ) -> Result<T>,
    ) -> Result<T> {
        let m = &self.registration.manifest;
        self.manager
            .with_current_catalog(
                &m.definition.id,
                &m.provider_revision,
                |binding, catalog, provider| {
                    if !Arc::ptr_eq(&lease.catalog, catalog) {
                        return Err(DelegationError::ScopeMismatch);
                    }
                    let mut conn = self.registration.store.connect()?;
                    self.registration.check(&conn)?;
                    self.current(&conn)?;
                    f(binding, &mut conn, provider)
                },
            )
            .ok_or(DelegationError::ScopeMismatch)?
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(lease) = &self.lease {
            if !lease.turn.valid() {
                return Err(DelegationError::ScopeMismatch);
            }
            self.with_lease(lease, |_, _, _| Ok(()))
        } else {
            let conn = self.registration.store.connect()?;
            self.current(&conn)
        }
    }

    /// The callback must transfer to a reserved executor slot synchronously. Await I/O after return.
    pub(crate) async fn dispatch<T>(
        self,
        attempt: &Attempt,
        clock: impl FnOnce() -> i64,
        enqueue: impl FnOnce(&McpBinding, &Grant) -> T,
    ) -> Result<T> {
        let lease = self.lease.as_ref().ok_or(DelegationError::ScopeMismatch)?;
        if attempt.delegation_id != self.due.id || self.dispatch_kind != Some(attempt.kind) {
            return Err(DelegationError::ScopeMismatch);
        }
        lease
            .turn
            .deliver(|| {
                self.with_lease(lease, |binding, conn, provider| {
                    let outcome = self.registration.store.apply_locked(
                        conn,
                        Change::Dispatched(attempt.clone()),
                        clock(),
                    )?;
                    if !matches!(outcome, Outcome::Projection(_)) {
                        return Err(DelegationError::Conflict);
                    }
                    // ProviderSession::fence holds client.state before writing status. Reads must
                    // enter that exact session without pinning status. Sends retain it through enqueue.
                    if attempt.kind == AttemptKind::Read {
                        drop(provider);
                    }
                    Ok(enqueue(binding, &self.grant))
                })
            })
            .await
            .map_err(|_| DelegationError::ScopeMismatch)?
    }
}
