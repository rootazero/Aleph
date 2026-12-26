//! One immutable, live Core call. Delegation history retains the public approval summary, never a native request.
use super::*;
use crate::approval::CallIdentity;
pub(crate) use crate::gateway::security::store::guided::Actor;
use crate::gateway::security::store::{BindingKey, Purpose, SecurityStore, ShellAccountGuard};
use aleph_desktop::shell_auth::{NativeRequest, NativeTarget};
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

pub(crate) type AttemptId = Uuid;
pub(crate) type Revision = u64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovedOutcome {
    Submission,
    VerifiedPreflight,
}

pub(crate) struct Receipt {
    pub attempt_id: AttemptId,
    pub decision: NativeStatus,
    pub submitted: bool,
    pub evidence: Option<String>,
}

/// Consume the grant on the live Core call before passing the restricted request to the host.
pub(crate) async fn dispatch(
    attempt: crate::gateway::execution_engine::shell_authority::NativeAttempt<'_>,
    grant: LiveGrant,
) -> Result<Receipt, GrantError> {
    let current = crate::approval::current_call_identity().ok_or(GrantError::Stale)?;
    let request = grant.consume(&current).ok_or(GrantError::Stale)?;
    if request.action_id != attempt.id.to_string() {
        return Err(GrantError::Unauthorized);
    }
    attempt.execute(request).await.map_err(GrantError::Dispatch)
}

#[derive(Clone, Copy)]
pub(crate) struct Delegation {
    pub uses: u8,
    pub ttl: Duration,
}

impl Default for Delegation {
    fn default() -> Self {
        Self {
            uses: 1,
            ttl: Duration::from_secs(3600),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Approve,
    Refuse,
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GrantError {
    Unauthorized,
    Refused,
    Stale,
    Storage,
    Dispatch(crate::sandbox::shell_lifecycle::ShellEffectDenied),
}

impl From<rusqlite::Error> for GrantError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

pub(crate) fn delegable(resource: &Resource, policy: Policy) -> bool {
    policy != Policy::Deny
        && (matches!(resource, Resource::Install(_))
            || (matches!(resource, Resource::Probe(_)) && policy == Policy::DelegableProbe))
}

pub(crate) struct Coordinator<'a> {
    store: &'a SecurityStore,
    intent: AuthorizationIntent,
    target: NativeTarget,
    call: CallIdentity,
    binding_generation: u64,
    provider_generation: u64,
    // Prevent a reconstructed coordinator from reusing approvals after reconnect.
    live: Uuid,
}

pub(crate) struct Facts<'a> {
    pub intent: &'a AuthorizationIntent,
    pub key: BindingKey,
    pub account: &'a str,
    pub binding_generation: u64,
    pub provider_generation: u64,
    pub live: Uuid,
    pub refusal: [u8; 32],
    pub scope: [u8; 32],
    pub impact: String,
}

impl<'a> Coordinator<'a> {
    pub(crate) fn new(
        store: &'a SecurityStore,
        intent: AuthorizationIntent,
        target: NativeTarget,
        call: CallIdentity,
        binding_generation: u64,
        provider_generation: u64,
    ) -> Self {
        Self {
            store,
            intent,
            target,
            call,
            binding_generation,
            provider_generation,
            live: Uuid::new_v4(),
        }
    }

    fn facts(&self) -> Result<Facts<'_>, GrantError> {
        self.facts_at(self.provider_generation)
    }

    fn facts_at(&self, provider_generation: u64) -> Result<Facts<'_>, GrantError> {
        let i = &self.intent;
        let (installation, account) = self
            .target
            .binding
            .identity()
            .ok_or(GrantError::Unauthorized)?;
        let purpose = Purpose::for_target(&self.target);
        let matches = match (&i.key.resource, &self.target.operation) {
            (Resource::Install(name), NativeRequest::Install(plan)) => {
                name == plan.package.name.as_str()
            }
            (
                Resource::Ssh { host, account },
                NativeRequest::SshConnect {
                    host: h,
                    account: a,
                },
            ) => host == h.as_str() && account == a.as_str(),
            (Resource::Unlock(name), NativeRequest::Unlock { purpose }) => name == purpose.as_str(),
            (
                Resource::Login { service, account },
                NativeRequest::GitHubLogin {
                    host,
                    account: login,
                    ..
                },
            ) => service == host.as_str() && account == &login.as_str().to_ascii_lowercase(),
            _ => false,
        };
        if !matches
            || installation != i.key.device
            || self.call.call_id != i.call
            || i.call.is_empty()
            || !i.available
            || i.policy == Policy::Deny
            || i.refused_key.as_ref() == Some(&i.key)
            || i.requester_choice != Consent::Pending
            || i.operator_choice != Consent::Pending
        {
            return Err(GrantError::Unauthorized);
        }
        let impact = self
            .target
            .approval_summary()
            .ok_or(GrantError::Unauthorized)?;
        let refusal = serde_json::to_vec(&(
            &i.tenant,
            &i.key.root,
            &i.key.requester,
            installation,
            &i.key.resource,
        ))
        .map_err(|_| GrantError::Storage)?;
        let scope = serde_json::to_vec(&(
            &i.tenant,
            &i.key.requester,
            &i.operator,
            installation,
            account,
            &i.key.resource,
            &i.purpose,
            &i.scope,
            i.target_digest,
            &impact,
            i.policy as u8,
            i.ingress as u8,
            &i.tool,
            self.binding_generation,
            provider_generation,
        ))
        .map_err(|_| GrantError::Storage)?;
        Ok(Facts {
            intent: i,
            key: BindingKey {
                installation,
                requester: i.key.requester.clone(),
                purpose,
            },
            account,
            binding_generation: self.binding_generation,
            provider_generation: self.provider_generation,
            live: self.live,
            refusal: Sha256::digest(refusal).into(),
            scope: Sha256::digest(scope).into(),
            impact,
        })
    }

    #[cfg(test)]
    pub(crate) fn issue(&self, actor: &Actor, limits: Delegation) -> Result<Uuid, GrantError> {
        self.issue_checked(actor, limits, None)
    }
    pub(crate) fn issue_for_card(
        &self,
        actor: &Actor,
        id: Uuid,
        revision: u64,
        limits: Delegation,
    ) -> Result<Uuid, GrantError> {
        self.issue_checked(actor, limits, Some((id, revision)))
    }
    pub(crate) fn project_view(
        &self,
        actor: &Actor,
        id: Uuid,
    ) -> Result<AuthorizationView, GrantError> {
        self.store.guided_view(&self.facts()?, actor, id)
    }
    pub(crate) fn intent(&self) -> &AuthorizationIntent {
        &self.intent
    }
    pub(crate) fn store(&self) -> &SecurityStore {
        self.store
    }
    fn issue_checked(
        &self,
        actor: &Actor,
        limits: Delegation,
        card: Option<(Uuid, u64)>,
    ) -> Result<Uuid, GrantError> {
        if !(1..=10).contains(&limits.uses)
            || limits.ttl.as_millis() == 0
            || limits.ttl > Duration::from_secs(86400)
            || !delegable(&self.intent.key.resource, self.intent.policy)
        {
            return Err(GrantError::Unauthorized);
        }
        self.store.issue_guided(&self.facts()?, actor, limits, card)
    }
    #[cfg(test)]
    pub(crate) fn revoke(&self, actor: &Actor, id: Uuid) -> Result<(), GrantError> {
        self.store.revoke_guided(actor, id)
    }
    pub(crate) fn begin(
        &self,
        origin: &VerifiedOrigin,
        deadline_ms: Option<i64>,
        delegations: &[Uuid],
    ) -> Result<AttemptId, GrantError> {
        if prepare(&self.intent, origin) != Decision::AwaitingConsent
            || delegations.len() > 2
            || (!delegations.is_empty()
                && !delegable(&self.intent.key.resource, self.intent.policy))
        {
            return Err(GrantError::Unauthorized);
        }
        self.store
            .begin_guided(&self.facts()?, deadline_ms, delegations, None, None)
            .map(|(id, _)| id)
    }
    // Rebuild the original scope with the recorded provider generation. A
    // replacement host can observe the result but receives no execution grant.
    pub(crate) fn matches_submission(
        &self,
        origin: &VerifiedOrigin,
        id: AttemptId,
    ) -> Result<bool, GrantError> {
        if prepare(&self.intent, origin) != Decision::AwaitingConsent {
            return Ok(false);
        }
        self.store.guided_tx(|db, _| {
            let (generation, scope): (u64, [u8; 32]) = db.query_row(
                "SELECT a.provider_generation,i.scope FROM guided_attempts a JOIN guided_intents i ON i.id=a.intent
                 WHERE a.id=?1 AND i.id=?2 AND a.phase='SubmissionRecorded' AND a.refused=0 AND a.cancelled=0",
                rusqlite::params![id.to_string(), self.intent.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok(self.facts_at(generation)?.scope == scope)
        })
    }
    pub(crate) fn resume_interrupted(
        &self,
        origin: &VerifiedOrigin,
        deadline_ms: i64,
        previous: AttemptId,
    ) -> Result<AttemptId, GrantError> {
        if prepare(&self.intent, origin) != Decision::AwaitingConsent {
            return Err(GrantError::Unauthorized);
        }
        let generation = self.store.guided_tx(|db, _| {
            Ok(db.query_row(
                "SELECT provider_generation FROM guided_attempts WHERE id=?1",
                [previous.to_string()],
                |r| r.get(0),
            )?)
        })?;
        let prior = self.facts_at(generation)?;
        self.store
            .begin_guided(
                &self.facts()?,
                Some(deadline_ms),
                &[],
                None,
                Some((previous, prior.scope)),
            )
            .map(|(id, _)| id)
    }
    pub(crate) fn refused_card(&self, card: AttemptId) -> Result<AuthorizationView, GrantError> {
        let f = self.facts()?;
        self.store.guided_tx(|db,now| {
            let (revision,until):(u64,i64) = db.query_row("SELECT a.revision,a.expires_at_ms FROM guided_attempts a
                JOIN guided_intents i ON a.intent=i.id JOIN guided_intent_context c ON c.intent=i.id
                JOIN guided_refusals r ON r.refusal=i.refusal AND r.intent=i.id
                WHERE a.id=?1 AND i.id=?2 AND a.live=?3 AND i.scope=?4 AND a.phase='Observed'
                AND a.refused=1 AND a.cancelled=0 AND a.status='Denied' AND a.expires_at_ms>?5
                AND c.original_card IS NULL AND EXISTS(SELECT 1 FROM guided_decisions WHERE attempt=a.id AND choice='Refused')",
                rusqlite::params![card.to_string(),self.intent.id,f.live.to_string(),f.scope,now],|r| Ok((r.get(0)?,r.get(1)?)))?;
            Ok(AuthorizationView{id:card.to_string(),revision,status:NativeStatus::Denied,device:f.key.installation,
                ingress:self.intent.ingress,impact:f.impact,remaining_ms:(until-now) as u64,can_decide:false})
        })
    }

    pub(crate) fn reapply_from_card(
        &self,
        card: AttemptId,
        actor: &Actor,
        origin: &VerifiedOrigin,
        deadline_ms: Option<i64>,
    ) -> Result<(Self, AttemptId), GrantError> {
        // SQLite verifies the refused card and actor atomically with the new attempt.
        let mut original = self.intent.clone();
        original.refused_key = Some(original.key.clone());
        let intent = original
            .reapply_from_card(&original.id, origin)
            .ok_or(GrantError::Unauthorized)?;
        if prepare(&intent, origin) != Decision::AwaitingConsent {
            return Err(GrantError::Unauthorized);
        }
        let mut next = Self::new(
            self.store,
            intent,
            self.target.clone(),
            self.call.clone(),
            self.binding_generation,
            self.provider_generation,
        );
        let (id, intent_id) = self.store.begin_guided(
            &next.facts()?,
            deadline_ms,
            &[],
            Some((card, &original.id, actor)),
            None,
        )?;
        next.intent.id = intent_id;
        Ok((next, id))
    }

    pub(crate) fn decide(
        &self,
        id: AttemptId,
        revision: Revision,
        actor: &Actor,
        choice: Choice,
    ) -> Result<AuthorizationView, GrantError> {
        self.store
            .decide_guided(&self.facts()?, id, revision, actor, choice)
    }
    #[cfg(test)]
    pub(crate) fn claim_for_test(
        &self,
        id: AttemptId,
        revision: Revision,
        origin: &VerifiedOrigin,
    ) -> Result<LiveGrant, GrantError> {
        let guard = self
            .store
            .try_shell_account_guard(
                "alice",
                "alice",
                "alice",
                crate::gateway::security::store::UserRole::Admin,
            )?
            .ok_or(GrantError::Unauthorized)?;
        self.claim(id, revision, origin, &guard)
    }

    pub(crate) fn record_approved_submission(
        &self,
        id: Uuid,
        account: &ShellAccountGuard<'_>,
    ) -> Result<(), GrantError> {
        self.store
            .record_approved_outcome(&self.facts()?, id, account, ApprovedOutcome::Submission)
    }
    pub(crate) fn record_verified_preflight(
        &self,
        id: Uuid,
        account: &ShellAccountGuard<'_>,
    ) -> Result<(), GrantError> {
        self.store.record_approved_outcome(
            &self.facts()?,
            id,
            account,
            ApprovedOutcome::VerifiedPreflight,
        )
    }
    pub(crate) fn ready_for_release(
        &self,
        id: Uuid,
        apply_delegations: bool,
    ) -> Result<bool, GrantError> {
        self.store
            .guided_ready(&self.facts()?, id, apply_delegations)
    }
    #[cfg(test)]
    pub(crate) fn record_native_submission(
        &self,
        id: AttemptId,
        account: &ShellAccountGuard<'_>,
    ) -> Result<(), GrantError> {
        self.store
            .record_native_submission(&self.facts()?, id, account)
    }

    #[cfg(test)]
    pub(crate) fn claim(
        &self,
        id: AttemptId,
        revision: Revision,
        origin: &VerifiedOrigin,
        account: &ShellAccountGuard<'_>,
    ) -> Result<LiveGrant, GrantError> {
        if !self.intent.matches_origin(origin) {
            return Err(GrantError::Unauthorized);
        }
        self.store
            .claim_guided(&self.facts()?, id, revision, account)?;
        Ok(LiveGrant::for_verified_origin(
            id,
            self.target.clone(),
            origin,
            self.call.clone(),
        ))
    }
}
