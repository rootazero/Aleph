//! Capability ownership — the owner vocabulary and the ownership authority.
//!
//! The base types ([`OwnerRef`], [`OwnerGeneration`], [`LifetimeScope`],
//! [`VisibilityScope`]) are behaviour-free data so a descriptor can name its
//! owner, generation, lifetime and visibility without depending on the engine.
//! [`OwnershipTree`] is the single runtime authority over them: it registers
//! owners, bumps generations, fences effect claims, and revokes or disposes by
//! capability and lifetime scope. `BackendLease.owner_generation` is checked
//! against [`OwnershipTree::generation`]; no other map holds owner state.

use crate::acp::manager::SessionKey;
use crate::capability::descriptor::CapabilityId;
use crate::sync_primitives::{Arc, AtomicBool, Mutex, Ordering as AtomicOrdering, PoisonError};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use tokio::sync::broadcast;

/// Per-binding owner generation.
///
/// A lease is valid only while its recorded generation equals the binding's
/// current generation. Re-issuing ownership or bumping the binding's lifetime
/// scope changes that generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnerGeneration(pub u64);

/// How long a capability's owner binding lives, from the longest to the
/// shortest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LifetimeScope {
    /// Bound to the process — lives for the whole runtime.
    Runtime,
    /// Bound to one session.
    Session,
    /// Bound to one run.
    Run,
    /// Bound to one task.
    Task,
    /// Owned externally, outside this process's lifetime model.
    External,
}

/// A run identifier.
///
/// Defined here as a plain newtype because the codebase has no single
/// canonical run-id type yet (the only `RunId` in-tree is a deserialization
/// params struct in `gateway::handlers::agent`). Align this to an existing
/// type the moment one is introduced — see the module-level note.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct RunId(pub String);

/// A task identifier.
///
/// Same reasoning as [`RunId`]: no canonical task-id type exists yet (the
/// domain-layer `TaskId` lives behind `#[cfg(test)]`), so this is a plain
/// newtype until one is introduced.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct TaskId(pub String);

/// Who owns a capability binding.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum OwnerRef {
    /// Owned by the runtime itself (process-global, unowned-by-any-scope).
    Runtime,
    /// Owned by a specific session.
    Session(SessionKey),
    /// Owned by a specific run.
    Run(RunId),
    /// Owned by a specific task.
    Task(TaskId),
}

/// The visibility envelope a capability may be described under.
///
/// Every field is `Option`; `None` means "unrestricted" on that dimension, so
/// `VisibilityScope::default()` (all `None`) is "visible everywhere". The
/// "allowed kinds/ids" dimensions are spelled as `String` on purpose: this
/// module must not depend on [`crate::capability::descriptor::CapabilityKind`]
/// (that would make `descriptor` ↔ `ownership` a cycle), and the strings are
/// compared against the kind/name spellings at describe time, not here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize)]
pub struct VisibilityScope {
    /// The principal / agent allowed. `None` = unrestricted.
    pub principal: Option<String>,
    /// The workspace or channel allowed. `None` = unrestricted.
    pub workspace: Option<String>,
    /// The session allowed. `None` = unrestricted.
    pub session: Option<SessionKey>,
    /// Allowed capability kinds, by name. `None` = unrestricted.
    pub allowed_kinds: Option<Vec<String>>,
    /// Allowed capability ids, by name. `None` = unrestricted.
    pub allowed_ids: Option<Vec<String>>,
    /// Permission / approval context required to see this. `None` = unrestricted.
    pub approval: Option<String>,
}

impl VisibilityScope {
    pub(crate) fn permits(&self, kind: &str, name: &str) -> bool {
        self.allowed_kinds
            .as_ref()
            .is_none_or(|kinds| kinds.iter().any(|value| value == kind))
            && self
                .allowed_ids
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|value| value == name))
    }
}

/// Opaque fence token, issued by the owner layer.
///
/// The field is deliberately private and `Copy`: a fence is an unforgeable
/// marker, and every `claim` mints a fresh one so a stale lease can never
/// present an old fence as live. Only the owner layer constructs these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FencingToken(u64);

impl FencingToken {
    /// Mint a fresh token from the owner layer's fencing counter. This is the
    /// *only* constructor; counter monotonicity is the owner layer's contract.
    #[must_use]
    pub(crate) fn new(nonce: u64) -> Self {
        Self(nonce)
    }
}

/// A recorded effect claim: one request's ownership assertion over a fence.
///
/// Pure data — the claim's enforcement (who may revoke, what a stale fence
/// means) lives in Task 2's ownership tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectClaim {
    pub request_id: String,
    pub fence: FencingToken,
    pub owner: OwnerRef,
}

/// An invalidation notification emitted by [`OwnershipTree`] under its own
/// mutex, in the same critical section that mutates ownership state.
///
/// This enum is the *only* observer-visible side of [`OwnershipTree`]'s
/// mutation methods. Each variant identifies which operation committed, and
/// carries the minimal payload needed by downstream consumers
/// (e.g. [`crate::capability::projection_host`]) to reconcile their view:
///
/// - [`OwnershipChange::Bumped`]: the owner nonce was bumped; every binding
///   at or below `scope` was rewritten to `generation` and its claims were
///   cleared.
/// - [`OwnershipChange::Rotated`]: all bindings for one capability were
///   rewritten to `generation` and their claims were cleared.
/// - [`OwnershipChange::Revoked`]: every binding for `capability` was
///   removed and the id was added to the irreversibly-revoked set.
/// - [`OwnershipChange::Disposed`]: every binding at or below `scope` was
///   removed and the scope was added to the irreversibly-disposed set.
///
/// The sender lives entirely inside `OwnershipInner`; the change stream does
/// not route through any global bus, session event store, or approval
/// authority. Observers subscribe through [`OwnershipTree::subscribe_changes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnershipChange {
    /// The owner nonce was bumped.
    Bumped {
        generation: OwnerGeneration,
        scope: LifetimeScope,
    },
    /// One capability's bindings were rotated across all visibility scopes.
    Rotated {
        capability: CapabilityId,
        generation: OwnerGeneration,
    },
    /// A capability id was irreversibly revoked.
    Revoked { capability: CapabilityId },
    /// A lifetime scope was irreversibly disposed.
    Disposed { scope: LifetimeScope },
    /// A live source committed or withdrew its binding snapshot.
    SourceBindingsChanged,
}

// =============================================================================
// Task 2 (Gate B): OwnershipTree behaviour — bump / revoke / dispose.
// =============================================================================
//
// The pure types above were Task 1's deliverable. Task 2 layers a five-deep
// tree (Runtime → Session → Run → Task → EffectClaim) on top, with these
// orthogonal axes:
//
//   * LifetimeScope  — the RAII axis: how long an owner binding lives.
//   * VisibilityScope — the ACL axis: who can see the binding.
//
// `bump` raises the owner nonce once and rewrites the generation of every binding
// at `scope` and below; every active EffectClaim attached to an affected
// binding is reclassified `Unknown`. `revoke` / `dispose` are irreversible —
// once flipped they cannot be undone, and any subsequent `resolve` / `claim`
// is rejected.

/// Lifetime ordering: Runtime is the outermost / longest-lived container;
/// Task is innermost / shortest-lived; External sits outside the process model.
///
/// `bump(scope)` rewrites the generation of every binding whose `lifetime` is
/// at-or-below `scope` in this order, so a child binding's recorded
/// generation is older than its parent's and any claim made against it is
/// `Unknown`.
impl PartialOrd for LifetimeScope {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LifetimeScope {
    fn cmp(&self, other: &Self) -> Ordering {
        rank(*self).cmp(&rank(*other))
    }
}

fn rank(scope: LifetimeScope) -> u8 {
    match scope {
        LifetimeScope::External => 0,
        LifetimeScope::Task => 1,
        LifetimeScope::Run => 2,
        LifetimeScope::Session => 3,
        LifetimeScope::Runtime => 4,
    }
}

/// Observable state of an `EffectClaim`.
///
/// `Active` means the binding the claim was made against is live, not revoked,
/// not disposed, and has not been re-issued since the claim. `Unknown` covers
/// every reason a claim may stop being authoritative: revoked id, disposed
/// lifetime, parent-bump invalidation, or no such claim exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimState {
    Active,
    Unknown,
}

/// Why an ownership generation mutation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OwnershipError {
    /// The owner generation counter reached its terminal value.
    #[error("ownership generation exhausted")]
    GenerationExhausted,
}

/// A complete binding capture used by a synchronous source-local commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapturedBinding {
    pub capability: CapabilityId,
    pub visibility: VisibilityScope,
    pub generation: OwnerGeneration,
    pub owner: OwnerRef,
    pub lifetime: LifetimeScope,
}

/// Why a live ownership binding cannot authorize a source-local commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BindingValidationError {
    #[error("ownership binding missing")]
    MissingBinding,
    #[error("capability ownership revoked")]
    Revoked,
    #[error("ownership lifetime disposed")]
    Disposed,
    #[error("ownership generation mismatch")]
    GenerationMismatch,
    #[error("ownership binding mismatch")]
    BindingMismatch,
}

/// Why `register` refused to install a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    /// The id has been revoked in this tree; new bindings for it are refused
    /// permanently.
    Revoked,
    /// The owner generation counter is exhausted; registering would reuse
    /// `u64::MAX` and is therefore refused.
    GenerationExhausted,
    /// The requested lifetime has been disposed; new bindings at it (or below)
    /// are refused permanently.
    Disposed,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SourceBindingError {
    #[error("Resource already has an owner or required binding is stale: {0:?}")]
    Conflict(CapabilityId),
    #[error("Resource ownership rejected for {0:?}: {1:?}")]
    Rejected(CapabilityId, RegisterError),
    #[error("Resource ownership generation exhausted")]
    Exhausted,
    #[error("Resource expired during publication")]
    Expired,
}

/// Why a runtime-owned group could not be bound atomically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RuntimeGroupBindingError {
    #[error("runtime group registration refused: {0:?}")]
    Registration(RegisterError),
    #[error("runtime group conflicts with an incompatible incumbent")]
    IncompatibleIncumbent,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BindingKey {
    capability: CapabilityId,
    visibility: VisibilityScope,
}

#[derive(Debug, Clone, Default)]
struct TreeIdentity(Arc<()>);

impl PartialEq for TreeIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TreeIdentity {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RegistrationToken {
    tree: TreeIdentity,
    capability: CapabilityId,
    visibility: VisibilityScope,
    owner: OwnerRef,
    lifetime: LifetimeScope,
    generation: OwnerGeneration,
    binding_nonce: u64,
}

impl RegistrationToken {
    pub(crate) fn capability(&self) -> &CapabilityId {
        &self.capability
    }
}

#[cfg(test)]
std::thread_local! {
    // One-shot interleaving after source preflight, scoped to this synchronous caller.
    pub(crate) static BEFORE_SOURCE_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// A source-owned retirement marker for an owned Resource publication.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnedResourceExpiry(Arc<AtomicBool>);

impl OwnedResourceExpiry {
    pub(crate) fn expire(&self) {
        self.0.store(true, AtomicOrdering::Release);
    }

    pub(crate) fn is_expired(&self) -> bool {
        self.0.load(AtomicOrdering::Acquire)
    }
}

impl PartialEq for OwnedResourceExpiry {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for OwnedResourceExpiry {}

/// Lifecycle callers tolerate independently replaced old entries. A resource
/// delta must also prove every retirement unless it is only cleaning up.
pub(crate) enum SourcePrerequisites<'a> {
    Lifecycle(Option<&'a RegistrationToken>),
    Retained(&'a [RegistrationToken], &'a [OwnedResourceExpiry]),
}

#[derive(Debug)]
struct Binding {
    owner: OwnerRef,
    lifetime: LifetimeScope,
    generation: OwnerGeneration,
    binding_nonce: u64,
    claims: HashMap<FencingToken, (OwnerGeneration, OwnerRef)>,
}

#[derive(Debug)]
struct OwnershipInner {
    identity: TreeIdentity,
    generation_nonce: u64,
    binding_nonce: u64,
    fencing_nonce: u64,
    revoked: HashSet<CapabilityId>,
    disposed: HashSet<LifetimeScope>,
    bindings: HashMap<BindingKey, Binding>,
    /// Local invalidation broadcast: every committed mutation sends under
    /// the same mutex that performed the mutation, so subscribers only ever
    /// observe post-mutation state.
    changes: broadcast::Sender<OwnershipChange>,
}

#[derive(Debug)]
pub struct OwnershipTree {
    inner: Mutex<OwnershipInner>,
}

impl OwnershipTree {
    #[must_use]
    pub fn new() -> Self {
        // Capacity 8 mirrors the codebase's other authority broadcasts
        // (`extension::lifecycle`, `tools::registry`); bumpers are infrequent
        // so lag is rare in practice.
        let (changes, _) = broadcast::channel(8);
        Self {
            inner: Mutex::new(OwnershipInner {
                identity: TreeIdentity::default(),
                generation_nonce: 0,
                binding_nonce: 0,
                fencing_nonce: 0,
                revoked: HashSet::new(),
                disposed: HashSet::new(),
                bindings: HashMap::new(),
                changes,
            }),
        }
    }

    /// Subscribe to ownership invalidation events.
    ///
    /// Each subscriber receives every subsequent [`OwnershipChange`] emitted
    /// by [`bump`](Self::bump), [`rotate_capability`](Self::rotate_capability),
    /// [`revoke`](Self::revoke), or [`dispose`](Self::dispose). Subscribing is pure observation: it does
    /// not mutate state, does not advance the owner nonce, and does not
    /// register a binding. The receiver may lag if it falls behind the
    /// channel capacity; the lagged count is reported so a consumer can
    /// reconcile against a fresh snapshot.
    #[must_use]
    pub fn subscribe_changes(&self) -> broadcast::Receiver<OwnershipChange> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .changes
            .subscribe()
    }

    fn key(capability: &CapabilityId, visibility: &VisibilityScope) -> BindingKey {
        BindingKey {
            capability: capability.clone(),
            visibility: visibility.clone(),
        }
    }

    fn lifetime_disposed(inner: &OwnershipInner, lifetime: LifetimeScope) -> bool {
        inner
            .disposed
            .iter()
            .any(|scope| rank(lifetime) <= rank(*scope))
    }

    /// Shared authority for the two refusal gates: a revoked id or a disposed
    /// lifetime is refused identically by `register` and `register_if_absent`.
    fn guard(
        inner: &OwnershipInner,
        capability: &CapabilityId,
        lifetime: LifetimeScope,
    ) -> Result<(), RegisterError> {
        if inner.revoked.contains(capability) {
            return Err(RegisterError::Revoked);
        }
        if Self::lifetime_disposed(inner, lifetime) {
            return Err(RegisterError::Disposed);
        }
        Ok(())
    }

    fn next_binding_nonce(inner: &mut OwnershipInner) -> Result<u64, RegisterError> {
        let nonce = inner.binding_nonce;
        inner.binding_nonce = nonce
            .checked_add(1)
            .ok_or(RegisterError::GenerationExhausted)?;
        Ok(nonce)
    }

    /// Register or replace an ownership binding.
    ///
    /// The owner generation is the TREE EPOCH, not a per-binding counter: a
    /// binding is born at the current epoch and stays there until a
    /// [`OwnershipTree::bump`] re-stamps it. Re-registering the same
    /// capability with the same owner and lifetime is the same authorization
    /// fact — it keeps the incumbent's generation AND its live effect claims.
    /// Re-registering with a DIFFERENT owner or lifetime replaces the binding
    /// (and clears its claims) but does not move the epoch: a transfer is
    /// detected by comparing the owner, not the generation.
    ///
    /// Callers must keep `owner` and `lifetime` aligned (for example, a Task
    /// owner must not be given a broader Runtime lifetime), because lifetime
    /// controls how long the authority remains valid.
    pub fn register(
        &self,
        capability: CapabilityId,
        owner: OwnerRef,
        lifetime: LifetimeScope,
        visibility: VisibilityScope,
    ) -> Result<(), RegisterError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::guard(&inner, &capability, lifetime)?;
        let key = Self::key(&capability, &visibility);
        if let Some(binding) = inner.bindings.get(&key) {
            if binding.owner == owner && binding.lifetime == lifetime {
                return Ok(());
            }
        }
        if inner.generation_nonce == u64::MAX {
            return Err(RegisterError::GenerationExhausted);
        }
        let generation = OwnerGeneration(inner.generation_nonce);
        let binding_nonce = Self::next_binding_nonce(&mut inner)?;
        inner.bindings.insert(
            key,
            Binding {
                owner,
                lifetime,
                generation,
                binding_nonce,
                claims: HashMap::new(),
            },
        );
        Ok(())
    }

    /// Insert a binding only when none exists for the `(capability, visibility)`
    /// key, preserving any incumbent's owner / lifetime / generation / claims.
    pub(crate) fn register_if_absent(
        &self,
        capability: CapabilityId,
        owner: OwnerRef,
        lifetime: LifetimeScope,
        visibility: VisibilityScope,
    ) -> Result<(), RegisterError> {
        self.register_if_absent_with_token(capability, owner, lifetime, visibility)
            .map(|_| ())
    }

    /// Insert only when absent and return an incarnation token for exact rollback.
    pub(crate) fn register_if_absent_with_token(
        &self,
        capability: CapabilityId,
        owner: OwnerRef,
        lifetime: LifetimeScope,
        visibility: VisibilityScope,
    ) -> Result<Option<RegistrationToken>, RegisterError> {
        self.register_if_absent_batch(std::iter::once((capability, owner, lifetime, visibility)))
            .map(|mut tokens| tokens.pop())
    }

    /// Atomically bind a runtime group, accepting only live incumbents that
    /// already have the exact Runtime owner and lifetime. Newly inserted
    /// bindings are returned as incarnation tokens; compatible incumbents are
    /// left untouched, including their generations and claims.
    pub(crate) fn register_runtime_group_if_compatible(
        &self,
        capabilities: impl IntoIterator<Item = CapabilityId>,
    ) -> Result<Vec<RegistrationToken>, RuntimeGroupBindingError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        for capability in capabilities {
            Self::guard(&inner, &capability, LifetimeScope::Runtime)
                .map_err(RuntimeGroupBindingError::Registration)?;
            let key = Self::key(&capability, &VisibilityScope::default());
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(binding) = inner.bindings.get(&key) {
                if binding.owner != OwnerRef::Runtime || binding.lifetime != LifetimeScope::Runtime
                {
                    return Err(RuntimeGroupBindingError::IncompatibleIncumbent);
                }
            } else {
                pending.push(capability);
            }
        }
        if inner.generation_nonce == u64::MAX && !pending.is_empty() {
            return Err(RuntimeGroupBindingError::Registration(
                RegisterError::GenerationExhausted,
            ));
        }
        let missing = pending.len() as u64;
        if inner.binding_nonce.checked_add(missing).is_none() {
            return Err(RuntimeGroupBindingError::Registration(
                RegisterError::GenerationExhausted,
            ));
        }
        let generation = OwnerGeneration(inner.generation_nonce);
        let mut tokens = Vec::with_capacity(pending.len());
        for capability in pending {
            let binding_nonce = inner.binding_nonce;
            inner.binding_nonce += 1;
            let visibility = VisibilityScope::default();
            inner.bindings.insert(
                Self::key(&capability, &visibility),
                Binding {
                    owner: OwnerRef::Runtime,
                    lifetime: LifetimeScope::Runtime,
                    generation,
                    binding_nonce,
                    claims: HashMap::new(),
                },
            );
            tokens.push(RegistrationToken {
                tree: inner.identity.clone(),
                capability,
                visibility,
                owner: OwnerRef::Runtime,
                lifetime: LifetimeScope::Runtime,
                generation,
                binding_nonce,
            });
        }
        Ok(tokens)
    }

    /// Atomically insert every absent binding after validating every refusal gate.
    /// No caller can observe a partial multi-capability registration.
    pub(crate) fn register_if_absent_batch(
        &self,
        registrations: impl IntoIterator<
            Item = (CapabilityId, OwnerRef, LifetimeScope, VisibilityScope),
        >,
    ) -> Result<Vec<RegistrationToken>, RegisterError> {
        let registrations: Vec<_> = registrations.into_iter().collect();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (capability, owner, lifetime, visibility) in &registrations {
            Self::guard(&inner, capability, *lifetime)?;
            let key = Self::key(capability, visibility);
            if inner.bindings.contains_key(&key) || !seen.insert(key) {
                continue;
            }
            pending.push((
                capability.clone(),
                owner.clone(),
                *lifetime,
                visibility.clone(),
            ));
        }
        if inner.generation_nonce == u64::MAX && !pending.is_empty() {
            return Err(RegisterError::GenerationExhausted);
        }
        let missing = pending.len() as u64;
        if inner.binding_nonce.checked_add(missing).is_none() {
            return Err(RegisterError::GenerationExhausted);
        }
        let generation = OwnerGeneration(inner.generation_nonce);
        let mut tokens = Vec::with_capacity(pending.len());
        for (capability, owner, lifetime, visibility) in pending {
            let binding_nonce = inner.binding_nonce;
            inner.binding_nonce += 1;
            inner.bindings.insert(
                Self::key(&capability, &visibility),
                Binding {
                    owner: owner.clone(),
                    lifetime,
                    generation,
                    binding_nonce,
                    claims: HashMap::new(),
                },
            );
            tokens.push(RegistrationToken {
                tree: inner.identity.clone(),
                capability,
                visibility,
                owner,
                lifetime,
                generation,
                binding_nonce,
            });
        }
        Ok(tokens)
    }

    /// Replace source-owned bindings in one transaction. Incarnations that
    /// were independently replaced are preserved. A new binding may only
    /// occupy an absent key or an incarnation owned by this source.
    ///
    /// Like revoke/dispose, removing a binding also invalidates its claims.
    /// Reissuing a key advances its generation so an old lease cannot regain
    /// authority. The caller publishes its single source change afterward.
    pub(crate) fn replace_source_bindings(
        &self,
        previous: &[RegistrationToken],
        required: Option<&RegistrationToken>,
        registrations: impl IntoIterator<
            Item = (CapabilityId, OwnerRef, LifetimeScope, VisibilityScope),
        >,
    ) -> Result<Option<Vec<RegistrationToken>>, RegisterError> {
        match self.replace_source_bindings_checked(
            previous.iter(),
            SourcePrerequisites::Lifecycle(required),
            registrations,
            |_| {},
        ) {
            Ok((tokens, _)) => Ok(Some(tokens)),
            Err(SourceBindingError::Conflict(_) | SourceBindingError::Expired) => Ok(None),
            Err(SourceBindingError::Rejected(_, error)) => Err(error),
            Err(SourceBindingError::Exhausted) => Err(RegisterError::GenerationExhausted),
        }
    }

    /// The commit callback must only swap prepared state. It runs under the
    /// tree mutex so revocation cannot interleave validation and publication.
    pub(crate) fn replace_source_bindings_checked<'a>(
        &self,
        previous: impl Iterator<Item = &'a RegistrationToken>,
        required: SourcePrerequisites<'_>,
        registrations: impl IntoIterator<
            Item = (CapabilityId, OwnerRef, LifetimeScope, VisibilityScope),
        >,
        commit: impl FnOnce(&[RegistrationToken]),
    ) -> Result<(Vec<RegistrationToken>, bool), SourceBindingError> {
        let pending: Vec<_> = registrations
            .into_iter()
            .map(|(capability, owner, lifetime, visibility)| {
                (
                    BindingKey {
                        capability,
                        visibility,
                    },
                    (owner, lifetime),
                )
            })
            .collect();
        let mut seen = HashSet::with_capacity(pending.len());
        for (key, _) in &pending {
            if !seen.insert(key) {
                return Err(SourceBindingError::Conflict(key.capability.clone()));
            }
        }
        let (required, check_retiring, expiries) = match required {
            SourcePrerequisites::Lifecycle(token) => {
                (token.map_or(&[][..], std::slice::from_ref), false, &[][..])
            }
            SourcePrerequisites::Retained(tokens, expiries) => {
                (tokens, !tokens.is_empty() || !pending.is_empty(), expiries)
            }
        };
        #[cfg(test)]
        if let Some(before_lock) = BEFORE_SOURCE_LOCK.take() {
            before_lock();
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for token in required {
            if Self::source_binding(&inner, token).is_none() {
                return Err(SourceBindingError::Conflict(token.capability.clone()));
            }
        }
        let mut retiring = HashSet::with_capacity(previous.size_hint().0);
        for token in previous {
            let key = Self::key(&token.capability, &token.visibility);
            if Self::matching_binding(&inner, &key, token).is_some() {
                retiring.insert(key);
            } else if check_retiring && !inner.revoked.contains(&key.capability) {
                // A permanent tombstone is already withdrawn and cannot be
                // reinstalled. Any other stale input must abort the batch.
                return Err(SourceBindingError::Conflict(key.capability));
            }
        }
        let withdrew = !retiring.is_empty();
        for (key, (_, lifetime)) in &pending {
            Self::guard(&inner, &key.capability, *lifetime)
                .map_err(|error| SourceBindingError::Rejected(key.capability.clone(), error))?;
            if !retiring.remove(key) && inner.bindings.contains_key(key) {
                return Err(SourceBindingError::Conflict(key.capability.clone()));
            }
        }
        // Source retirement is independent of the tree mutex. Recheck the
        // selected inputs after waiting for authority and before any mutation.
        if expiries.iter().any(OwnedResourceExpiry::is_expired) {
            return Err(SourceBindingError::Expired);
        }
        if !pending.is_empty() {
            let generation = inner
                .generation_nonce
                .checked_add(1)
                .ok_or(SourceBindingError::Exhausted)?;
            inner
                .binding_nonce
                .checked_add(pending.len() as u64)
                .ok_or(SourceBindingError::Exhausted)?;
            inner.generation_nonce = generation;
        }
        for key in retiring {
            inner.bindings.remove(&key);
        }
        let generation = OwnerGeneration(inner.generation_nonce);
        let mut tokens = Vec::with_capacity(pending.len());
        for (key, (owner, lifetime)) in pending {
            let binding_nonce = inner.binding_nonce;
            inner.binding_nonce += 1;
            tokens.push(RegistrationToken {
                tree: inner.identity.clone(),
                capability: key.capability.clone(),
                visibility: key.visibility.clone(),
                owner: owner.clone(),
                lifetime,
                generation,
                binding_nonce,
            });
            inner.bindings.insert(
                key,
                Binding {
                    owner,
                    lifetime,
                    generation,
                    binding_nonce,
                    claims: HashMap::new(),
                },
            );
        }
        commit(&tokens);
        Ok((tokens, withdrew))
    }

    /// Invalidate projections after a source has committed its matching snapshot.
    pub(crate) fn notify_source_bindings_changed(&self) {
        let changes = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .changes
            .clone();
        let _ = changes.send(OwnershipChange::SourceBindingsChanged);
    }

    /// Read the live generation of an exact source binding, provided its
    /// lifecycle binding also remains current.
    pub(crate) fn source_binding_generation(
        &self,
        token: &RegistrationToken,
        lifecycle: &RegistrationToken,
    ) -> Option<OwnerGeneration> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::source_binding(&inner, lifecycle)?;
        Self::source_binding(&inner, token).map(|binding| binding.generation)
    }

    /// Live generation of this exact registration incarnation.
    pub(crate) fn registration_generation(
        &self,
        token: &RegistrationToken,
    ) -> Option<OwnerGeneration> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::source_binding(&inner, token).map(|binding| binding.generation)
    }

    /// Commit admission against the exact registration under the tree lock.
    /// The callback only captures local data. Handler execution happens outside.
    pub(crate) fn with_current_registration<R>(
        &self,
        token: &RegistrationToken,
        generation: OwnerGeneration,
        commit: impl FnOnce() -> R,
    ) -> Option<R> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let binding = Self::source_binding(&inner, token)?;
        (binding.generation == generation).then(commit)
    }

    /// Revoke a source-owned registration without revoking a replacement binding.
    pub(crate) fn revoke_registration(&self, token: &RegistrationToken) -> BoundRevoke {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.revoked.contains(&token.capability) {
            return BoundRevoke::AlreadyRevoked;
        }
        if Self::source_binding(&inner, token).is_none() {
            return BoundRevoke::NotBound;
        }
        Self::revoke_locked(&mut inner, &token.capability);
        BoundRevoke::Revoked
    }

    fn source_binding<'a>(
        inner: &'a OwnershipInner,
        token: &RegistrationToken,
    ) -> Option<&'a Binding> {
        let key = Self::key(&token.capability, &token.visibility);
        Self::matching_binding(inner, &key, token)
    }

    fn matching_binding<'a>(
        inner: &'a OwnershipInner,
        key: &BindingKey,
        token: &RegistrationToken,
    ) -> Option<&'a Binding> {
        if inner.identity != token.tree {
            return None;
        }
        inner
            .bindings
            .get(key)
            .filter(|binding| binding.binding_nonce == token.binding_nonce)
    }

    /// Remove one binding only when the exact registration incarnation remains
    /// unclaimed and unrotated. Claims, replacement, and rotation all fail safe.
    pub(crate) fn rollback_if_matches(&self, token: &RegistrationToken) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Self::key(&token.capability, &token.visibility);
        let matches = Self::matching_binding(&inner, &key, token).is_some_and(|binding| {
            binding.owner == token.owner
                && binding.lifetime == token.lifetime
                && binding.generation == token.generation
                && binding.claims.is_empty()
        });
        if matches {
            inner.bindings.remove(&key);
        }
        matches
    }

    pub fn resolve(&self, capability: &CapabilityId, visibility: &VisibilityScope) -> Option<()> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Self::key(capability, visibility);
        inner.bindings.get(&key).map(|_| ())
    }

    /// Read the current owner generation of one `(CapabilityId, VisibilityScope)`
    /// binding without mutating it.
    ///
    /// Returns `None` when no such binding exists. Never bumps the nonce, never
    /// touches claims, never registers a binding. Generation is the tree EPOCH
    /// a binding was born in (`(CapabilityId, VisibilityScope)`-level), NOT a
    /// global registry revision: a binding keeps its epoch until a
    /// [`OwnershipTree::bump`] re-stamps it, and an ownership TRANSFER does not
    /// move the epoch — the transfer is visible in the OWNER, which
    /// [`OwnershipTree::owner_of`] reads.
    #[must_use]
    pub fn generation(
        &self,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> Option<OwnerGeneration> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Self::key(capability, visibility);
        inner.bindings.get(&key).map(|binding| binding.generation)
    }

    #[cfg(test)]
    pub(crate) fn exhaust_generation_for_test(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation_nonce = u64::MAX;
    }

    /// Read the owner of one `(CapabilityId, VisibilityScope)` binding.
    ///
    /// The generation alone cannot tell an ownership transfer apart from an
    /// unchanged binding: `register` may replace the owner without moving the
    /// epoch. A lease that must fail closed across a transfer compares THIS
    /// value against the owner it captured.
    #[must_use]
    pub fn owner_of(
        &self,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> Option<OwnerRef> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Self::key(capability, visibility);
        inner
            .bindings
            .get(&key)
            .map(|binding| binding.owner.clone())
    }

    /// Validate the complete live binding and commit under the same tree lock.
    ///
    /// Generation alone is insufficient: `register` can replace owner/lifetime
    /// without advancing the nonce. Identical re-registration remains the same
    /// authorization fact; explicit bump/revoke supplies invalidation semantics.
    ///
    /// Source gates precede this tree. Canonical Tool admission also holds its
    /// provider/publication gates before entering the tree. Channel admission
    /// uses a distinct, source-private channel provider after the tree. These
    /// provider authorities must not be shared. The synchronous callback only
    /// commits local state: no await, I/O, plugin code, or lock re-entry.
    #[allow(dead_code)] // Source-local Gateway admission/completion integrates in Task 5.
    pub(crate) fn with_current_binding<R>(
        &self,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
        expected: OwnerGeneration,
        owner: &OwnerRef,
        lifetime: &LifetimeScope,
        commit: impl FnOnce() -> R,
    ) -> Result<R, BindingValidationError> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::validate_binding(&inner, capability, visibility, expected, owner, *lifetime)?;
        Ok(commit())
    }

    /// Validate every captured binding before one local commit under one lock.
    /// An empty capture cannot authorize a commit.
    pub(crate) fn with_current_bindings<R>(
        &self,
        captures: &[CapturedBinding],
        commit: impl FnOnce() -> R,
    ) -> Result<R, BindingValidationError> {
        if captures.is_empty() {
            return Err(BindingValidationError::MissingBinding);
        }
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for capture in captures {
            Self::validate_binding(
                &inner,
                &capture.capability,
                &capture.visibility,
                capture.generation,
                &capture.owner,
                capture.lifetime,
            )?;
        }
        Ok(commit())
    }

    /// The only OS effect available through this gate is one already prepared
    /// nonblocking write or close on the captured Shell controller.
    #[cfg(target_os = "linux")]
    pub(crate) fn commit_shell_pipe_attempt(
        &self,
        capture: &CapturedBinding,
        attempt: crate::sandbox::shell_input::ShellPipeAttempt,
    ) -> Result<
        crate::sandbox::shell_input::ShellEffectResult,
        crate::sandbox::shell_input::ShellEffectDenied,
    > {
        use crate::sandbox::shell_input::ShellEffectDenied;
        let inner = self.inner.try_lock().map_err(|_| ShellEffectDenied::Busy)?;
        Self::validate_binding(
            &inner,
            &capture.capability,
            &capture.visibility,
            capture.generation,
            &capture.owner,
            capture.lifetime,
        )
        .map_err(|_| ShellEffectDenied::Stale)?;
        attempt.consume()
    }

    fn validate_binding(
        inner: &OwnershipInner,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
        expected: OwnerGeneration,
        owner: &OwnerRef,
        lifetime: LifetimeScope,
    ) -> Result<(), BindingValidationError> {
        if inner.revoked.contains(capability) {
            return Err(BindingValidationError::Revoked);
        }
        if Self::lifetime_disposed(inner, lifetime) {
            return Err(BindingValidationError::Disposed);
        }
        let binding = inner
            .bindings
            .get(&Self::key(capability, visibility))
            .ok_or(BindingValidationError::MissingBinding)?;
        if Self::lifetime_disposed(inner, binding.lifetime) {
            return Err(BindingValidationError::Disposed);
        }
        if binding.generation != expected {
            return Err(BindingValidationError::GenerationMismatch);
        }
        if &binding.owner != owner || binding.lifetime != lifetime {
            return Err(BindingValidationError::BindingMismatch);
        }
        Ok(())
    }

    /// Invalidate only one capability's bindings across all visibility scopes.
    /// Revoked ids and disposed lifetimes remain terminal.
    pub fn rotate_capability(&self, id: &CapabilityId) -> Result<(), OwnershipError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let next = inner
            .generation_nonce
            .checked_add(1)
            .ok_or(OwnershipError::GenerationExhausted)?;
        let generation = OwnerGeneration(next);
        inner.generation_nonce = next;
        for (key, binding) in &mut inner.bindings {
            if key.capability == *id {
                binding.generation = generation;
                binding.claims.clear();
            }
        }
        let _ = inner.changes.send(OwnershipChange::Rotated {
            capability: id.clone(),
            generation,
        });
        Ok(())
    }

    /// Read the current owner generation of many `(CapabilityId, VisibilityScope)`
    /// bindings under ONE mutex, without mutating them.
    ///
    /// Returns a map keyed by id containing only ids that have a binding under
    /// `visibility`; ids without a binding are omitted. Semantics are identical
    /// to [`Self::generation`] per-id, but the whole observation holds a single
    /// lock so a concurrent `bump` cannot mix generations across ids. No
    /// authority counters or mutation.
    #[must_use]
    pub(crate) fn generations_for(
        &self,
        capabilities: impl IntoIterator<Item = CapabilityId>,
        visibility: &VisibilityScope,
    ) -> HashMap<CapabilityId, OwnerGeneration> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        capabilities
            .into_iter()
            .filter_map(|capability| {
                let key = Self::key(&capability, visibility);
                inner
                    .bindings
                    .get(&key)
                    .map(|binding| (capability, binding.generation))
            })
            .collect()
    }

    pub fn claim(
        &self,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
        owner: OwnerRef,
        request_id: String,
    ) -> Option<EffectClaim> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.revoked.contains(capability) {
            return None;
        }
        let key = Self::key(capability, visibility);
        let lifetime = inner.bindings.get(&key)?.lifetime;
        if Self::lifetime_disposed(&inner, lifetime) {
            return None;
        }
        if inner.bindings.get(&key)?.owner != owner {
            return None;
        }
        inner.fencing_nonce = inner.fencing_nonce.checked_add(1)?;
        let fence = FencingToken::new(inner.fencing_nonce);
        let binding = inner.bindings.get_mut(&key)?;
        binding
            .claims
            .insert(fence, (binding.generation, binding.owner.clone()));
        Some(EffectClaim {
            request_id,
            fence,
            owner,
        })
    }

    pub fn claim_state(
        &self,
        claim: &EffectClaim,
        capability: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> ClaimState {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(binding) = inner.bindings.get(&Self::key(capability, visibility)) else {
            return ClaimState::Unknown;
        };
        if inner.revoked.contains(capability)
            || Self::lifetime_disposed(&inner, binding.lifetime)
            || binding
                .claims
                .get(&claim.fence)
                .is_none_or(|(generation, owner)| {
                    *generation != binding.generation || *owner != claim.owner
                })
        {
            ClaimState::Unknown
        } else {
            ClaimState::Active
        }
    }

    pub fn is_revoked(&self, capability: &CapabilityId) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.revoked.contains(capability)
    }

    pub fn is_disposed(&self, scope: LifetimeScope) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::lifetime_disposed(&inner, scope)
    }

    pub fn bump(&self, scope: LifetimeScope) -> Result<OwnerGeneration, OwnershipError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let next_nonce = inner
            .generation_nonce
            .checked_add(1)
            .ok_or(OwnershipError::GenerationExhausted)?;
        inner.generation_nonce = next_nonce;
        let generation = OwnerGeneration(inner.generation_nonce);
        for binding in inner.bindings.values_mut() {
            if rank(binding.lifetime) <= rank(scope) {
                binding.generation = generation;
                binding.claims.clear();
            }
        }
        // Emit AFTER the state mutation, still under the same mutex: a
        // subscriber that observes the event therefore reads the post-bump
        // state on its next lock acquisition.
        let _ = inner
            .changes
            .send(OwnershipChange::Bumped { generation, scope });
        Ok(generation)
    }

    /// Irreversibly tombstone `capability`, even when no binding exists.
    ///
    /// The return value reports whether a binding was removed, not whether the
    /// tombstone was created. Use [`revoke_bound`](Self::revoke_bound) when an
    /// unbound id must remain registerable.
    pub fn revoke(&self, capability: &CapabilityId) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Self::revoke_locked(&mut inner, capability)
    }

    /// Revoke `capability` ONLY when it currently has a live binding.
    ///
    /// Unlike [`revoke`](Self::revoke) (which tombstones unconditionally,
    /// including unknown ids), this never creates a tombstone for an id that
    /// has no binding: a mistyped or not-yet-bound name leaves the tree
    /// unchanged (no tombstone, no event), so a later registration of that
    /// name is NOT silently refused. Observation and mutation happen under
    /// the SAME mutex, so the answer cannot race a concurrent register/revoke.
    /// An existing binding is revoked with the identical irreversible
    /// transition as [`revoke`](Self::revoke).
    pub fn revoke_bound(&self, capability: &CapabilityId) -> BoundRevoke {
        self.revoke_bound_with_receipt(capability).0
    }

    /// Factual removal receipt from the SAME mutation critical section.
    /// Bindings are not source incarnations or human audience authority.
    pub(crate) fn revoke_bound_with_receipt(
        &self,
        capability: &CapabilityId,
    ) -> (BoundRevoke, Vec<CapturedBinding>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.revoked.contains(capability) {
            return (BoundRevoke::AlreadyRevoked, Vec::new());
        }
        let bindings = inner
            .bindings
            .iter()
            .filter(|(key, _)| &key.capability == capability)
            .map(|(key, binding)| Self::captured_binding(key, binding))
            .collect::<Vec<_>>();
        if bindings.is_empty() {
            return (BoundRevoke::NotBound, bindings);
        }
        let removed = Self::revoke_locked(&mut inner, capability);
        debug_assert!(removed, "a bound capability must lose its binding");
        (BoundRevoke::Revoked, bindings)
    }

    fn revoke_locked(inner: &mut OwnershipInner, capability: &CapabilityId) -> bool {
        let before = inner.bindings.len();
        inner
            .bindings
            .retain(|key, _| &key.capability != capability);
        let new_tombstone = inner.revoked.insert(capability.clone());
        let bindings_removed = before != inner.bindings.len();
        if new_tombstone || bindings_removed {
            // Emit on a real state transition: a binding was removed, or a
            // fresh tombstone was inserted (unknown-id revoke). A duplicate
            // revoke on an already-tombstoned id emits nothing.
            let _ = inner.changes.send(OwnershipChange::Revoked {
                capability: capability.clone(),
            });
        }
        bindings_removed
    }

    /// Irreversibly dispose `scope` and every shorter lifetime beneath it.
    /// Disposing `Runtime` removes every binding and permanently blocks all
    /// later registration in this tree.
    pub fn dispose(&self, scope: LifetimeScope) -> bool {
        !self.dispose_with_receipt(scope).is_empty()
    }

    fn captured_binding(key: &BindingKey, binding: &Binding) -> CapturedBinding {
        CapturedBinding {
            capability: key.capability.clone(),
            visibility: key.visibility.clone(),
            generation: binding.generation,
            owner: binding.owner.clone(),
            lifetime: binding.lifetime,
        }
    }

    /// Return precisely the facts removed by this dispose, including replacements
    /// that won before its lock. Empty Runtime dispose still creates a tombstone.
    pub(crate) fn dispose_with_receipt(&self, scope: LifetimeScope) -> Vec<CapturedBinding> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut removed = Vec::new();
        inner.bindings.retain(|key, binding| {
            if rank(binding.lifetime) > rank(scope) {
                return true;
            }
            removed.push(Self::captured_binding(key, binding));
            false
        });
        let new_tombstone = inner.disposed.insert(scope);
        let bindings_released = !removed.is_empty();
        if new_tombstone || bindings_released {
            // Emit on a real state transition: a binding was released, or a
            // fresh tombstone was inserted (empty-scope dispose). A duplicate
            // dispose on an already-tombstoned scope emits nothing.
            let _ = inner.changes.send(OwnershipChange::Disposed { scope });
        }
        removed
    }
}

/// Outcome of [`OwnershipTree::revoke_bound`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundRevoke {
    /// A live binding existed; it was removed and the id is now tombstoned.
    Revoked,
    /// The id was already tombstoned; nothing changed.
    AlreadyRevoked,
    /// No binding and no tombstone; nothing changed (no tombstone created).
    NotBound,
}

impl Default for OwnershipTree {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    //! Behaviour tests for `OwnershipTree`.
    //!
    //! The three tests pinned by Gate B:
    //!
    //! 1. `bump_invalidates_child_claims` — bumping a parent scope rewrites
    //!    the generation of every child binding, and any claim made against
    //!    such a binding transitions to `Unknown`.
    //! 2. `same_id_two_scopes_coexist` — the same `CapabilityId` may be
    //!    registered under two distinct `VisibilityScope`s; both resolve
    //!    independently.
    //! 3. `revoke_and_dispose_are_irreversible` — revoke disposes of every
    //!    binding for an id, makes its active claims `Unknown`, and refuses
    //!    subsequent claims; dispose wipes a lifetime and everything below it.

    use super::*;
    // `std::cmp::Ordering` reaches this module through the `use super::*` glob.
    // The atomic ordering imported here shadows it; this module only uses the
    // atomic one, and the explicit import keeps the glob from deciding which
    // `Ordering` a bare name means.
    use crate::sync_primitives::{mpsc, AtomicUsize, Barrier, Ordering};

    fn cap_id(name: &str) -> CapabilityId {
        CapabilityId {
            namespace: "aleph/test".to_string(),
            name: name.to_string(),
        }
    }

    fn full_vis() -> VisibilityScope {
        VisibilityScope::default()
    }

    fn restricted_vis(workspace: &str) -> VisibilityScope {
        VisibilityScope {
            workspace: Some(workspace.to_string()),
            ..VisibilityScope::default()
        }
    }

    #[test]
    fn runtime_group_binding_rejects_conflicts_without_partial_registration() {
        let tree = OwnershipTree::new();
        let absent = cap_id("group-absent");
        let conflict = cap_id("group-conflict");
        tree.register(
            conflict.clone(),
            OwnerRef::Session(SessionKey::new("test", ".")),
            LifetimeScope::Session,
            full_vis(),
        )
        .unwrap();
        let incumbent_generation = tree.generation(&conflict, &full_vis()).unwrap();

        assert_eq!(
            tree.register_runtime_group_if_compatible([absent.clone(), conflict.clone()]),
            Err(RuntimeGroupBindingError::IncompatibleIncumbent)
        );
        assert_eq!(tree.generation(&absent, &full_vis()), None);
        assert_eq!(
            tree.generation(&conflict, &full_vis()),
            Some(incumbent_generation)
        );
    }

    #[test]
    fn runtime_group_binding_rejects_revoked_and_disposed_ids_atomically() {
        let revoked_tree = OwnershipTree::new();
        let absent = cap_id("group-before-revoked");
        let revoked = cap_id("group-revoked");
        revoked_tree.revoke(&revoked);
        assert_eq!(
            revoked_tree.register_runtime_group_if_compatible([absent.clone(), revoked.clone()]),
            Err(RuntimeGroupBindingError::Registration(
                RegisterError::Revoked
            ))
        );
        assert_eq!(revoked_tree.generation(&absent, &full_vis()), None);

        let disposed_tree = OwnershipTree::new();
        disposed_tree.dispose(LifetimeScope::Runtime);
        let disposed_absent = cap_id("group-before-disposed");
        assert_eq!(
            disposed_tree.register_runtime_group_if_compatible([disposed_absent.clone()]),
            Err(RuntimeGroupBindingError::Registration(
                RegisterError::Disposed
            ))
        );
        assert_eq!(
            disposed_tree.generation(&disposed_absent, &full_vis()),
            None
        );
    }

    #[test]
    fn runtime_group_binding_accepts_live_runtime_incumbents_and_adds_missing_ids() {
        let tree = OwnershipTree::new();
        let incumbent = cap_id("group-incumbent");
        let added = cap_id("group-added");
        tree.register(
            incumbent.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            full_vis(),
        )
        .unwrap();
        let incumbent_generation = tree.generation(&incumbent, &full_vis()).unwrap();

        let tokens = tree
            .register_runtime_group_if_compatible([incumbent.clone(), added.clone()])
            .unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].capability(), &added);
        assert_eq!(
            tree.generation(&incumbent, &full_vis()),
            Some(incumbent_generation)
        );
        assert!(tree.generation(&added, &full_vis()).is_some());
        assert!(tree
            .register_runtime_group_if_compatible([incumbent.clone(), added.clone()])
            .unwrap()
            .is_empty());
        assert_eq!(
            tree.generation(&incumbent, &full_vis()),
            Some(incumbent_generation)
        );
    }

    #[test]
    fn mutation_receipts_preserve_public_tombstone_and_idempotence_semantics() {
        let tree = OwnershipTree::new();
        let id = cap_id("receipt");
        assert_eq!(
            tree.revoke_bound_with_receipt(&id),
            (BoundRevoke::NotBound, vec![])
        );
        assert!(!tree.is_revoked(&id));
        tree.register(
            id.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            full_vis(),
        )
        .unwrap();
        tree.register(
            id.clone(),
            OwnerRef::Task(TaskId("task".into())),
            LifetimeScope::Task,
            restricted_vis("private"),
        )
        .unwrap();
        let (outcome, removed) = tree.revoke_bound_with_receipt(&id);
        assert_eq!(outcome, BoundRevoke::Revoked);
        assert_eq!(removed.len(), 2);
        assert!(removed.iter().any(|binding| binding.owner
            == OwnerRef::Task(TaskId("task".into()))
            && binding.visibility == restricted_vis("private")));
        assert_eq!(
            tree.revoke_bound_with_receipt(&id),
            (BoundRevoke::AlreadyRevoked, vec![])
        );
        assert_eq!(tree.revoke_bound(&id), BoundRevoke::AlreadyRevoked);
        assert!(tree.dispose_with_receipt(LifetimeScope::Runtime).is_empty());
        assert!(tree.is_disposed(LifetimeScope::Runtime));
        assert!(!tree.dispose(LifetimeScope::Runtime));
        assert_eq!(
            tree.register(
                cap_id("late"),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                full_vis()
            ),
            Err(RegisterError::Disposed)
        );
    }

    #[test]
    fn dispose_receipt_tracks_the_actual_concurrent_replacement() {
        for _ in 0..32 {
            let tree = std::sync::Arc::new(OwnershipTree::new());
            let id = cap_id("replace-receipt");
            let before = OwnerRef::Task(TaskId("before".into()));
            let after = OwnerRef::Task(TaskId("after".into()));
            tree.register(id.clone(), before.clone(), LifetimeScope::Task, full_vis())
                .unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let worker_tree = tree.clone();
            let worker_barrier = barrier.clone();
            let worker_id = id.clone();
            let replacement = after.clone();
            let worker = std::thread::spawn(move || {
                worker_barrier.wait();
                worker_tree.register(worker_id, replacement, LifetimeScope::Task, full_vis())
            });
            barrier.wait();
            let removed = tree.dispose_with_receipt(LifetimeScope::Runtime);
            let result = worker.join().unwrap();
            assert_eq!(removed.len(), 1);
            assert_eq!(removed[0].capability, id);
            assert_eq!(
                removed[0].owner,
                if result.is_ok() { after } else { before }
            );
            assert!(tree.dispose_with_receipt(LifetimeScope::Runtime).is_empty());
            assert!(tree.generation(&id, &full_vis()).is_none());
        }
    }

    #[test]
    fn rotation_invalidates_all_memory_scopes_only() {
        let tree = OwnershipTree::new();
        let memory = CapabilityId {
            namespace: "aleph/resources".into(),
            name: "memory.runtime".into(),
        };
        let unrelated = cap_id("unrelated");
        let control = cap_id("memory_runtime_stop");
        let captures: Vec<_> = [
            (memory.clone(), full_vis()),
            (memory.clone(), restricted_vis("workspace-b")),
            (unrelated.clone(), full_vis()),
            (control.clone(), full_vis()),
        ]
        .into_iter()
        .map(|(capability, visibility)| {
            tree.register(
                capability.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                visibility.clone(),
            )
            .unwrap();
            CapturedBinding {
                generation: tree.generation(&capability, &visibility).unwrap(),
                capability,
                visibility,
                owner: OwnerRef::Runtime,
                lifetime: LifetimeScope::Runtime,
            }
        })
        .collect();
        let claims: Vec<_> = captures
            .iter()
            .map(|capture| {
                tree.claim(
                    &capture.capability,
                    &capture.visibility,
                    capture.owner.clone(),
                    "rotation".into(),
                )
                .unwrap()
            })
            .collect();
        let mut changes = tree.subscribe_changes();
        tree.rotate_capability(&memory).unwrap();
        assert_eq!(
            changes.try_recv().unwrap(),
            OwnershipChange::Rotated {
                capability: memory.clone(),
                generation: tree.generation(&memory, &full_vis()).unwrap(),
            }
        );
        assert!(changes.try_recv().is_err());
        for (index, capture) in captures.iter().enumerate() {
            let result = tree.with_current_bindings(std::slice::from_ref(capture), || 7);
            if index < 2 {
                assert_eq!(result, Err(BindingValidationError::GenerationMismatch));
                assert_eq!(
                    tree.claim_state(&claims[index], &capture.capability, &capture.visibility),
                    ClaimState::Unknown
                );
                assert_ne!(
                    tree.generation(&capture.capability, &capture.visibility),
                    Some(capture.generation)
                );
            } else {
                assert_eq!(result, Ok(7));
                assert_eq!(
                    tree.claim_state(&claims[index], &capture.capability, &capture.visibility),
                    ClaimState::Active
                );
                assert_eq!(
                    tree.generation(&capture.capability, &capture.visibility),
                    Some(capture.generation)
                );
            }
        }
        let third = restricted_vis("workspace-c");
        tree.register(
            memory.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            third.clone(),
        )
        .unwrap();
        assert_eq!(
            tree.generation(&memory, &third),
            tree.generation(&memory, &captures[0].visibility)
        );
        assert!(tree.generation(&memory, &third).unwrap() > captures[0].generation);
    }

    #[test]
    fn plural_validation_has_no_partial_commit() {
        for stale_index in 0..2 {
            let tree = OwnershipTree::new();
            let captures: Vec<_> = ["tool", "resource"]
                .into_iter()
                .map(|name| {
                    let capability = cap_id(name);
                    let visibility = full_vis();
                    tree.register(
                        capability.clone(),
                        OwnerRef::Runtime,
                        LifetimeScope::Runtime,
                        visibility.clone(),
                    )
                    .unwrap();
                    CapturedBinding {
                        generation: tree.generation(&capability, &visibility).unwrap(),
                        capability,
                        visibility,
                        owner: OwnerRef::Runtime,
                        lifetime: LifetimeScope::Runtime,
                    }
                })
                .collect();
            let commits = std::cell::Cell::new(0);
            assert_eq!(
                tree.with_current_bindings(&captures, || {
                    commits.set(commits.get() + 1);
                    7
                }),
                Ok(7)
            );
            assert_eq!(commits.get(), 1);
            tree.revoke(&captures[stale_index].capability);
            assert_eq!(
                tree.with_current_bindings(&captures, || commits.set(commits.get() + 1)),
                Err(BindingValidationError::Revoked)
            );
            assert_eq!(
                commits.get(),
                1,
                "no partial callback may run when either capture is stale"
            );
        }
    }

    #[test]
    fn rotation_exhaustion_preserves_bindings_claims_and_notifications() {
        let tree = OwnershipTree::new();
        let id = cap_id("exhausted-rotation");
        let visibility = full_vis();
        tree.register(
            id.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            visibility.clone(),
        )
        .unwrap();
        let generation = tree.generation(&id, &visibility).unwrap();
        let claim = tree
            .claim(
                &id,
                &visibility,
                OwnerRef::Runtime,
                "before-exhaustion".into(),
            )
            .unwrap();
        tree.inner.lock().unwrap().generation_nonce = u64::MAX;
        let mut changes = tree.subscribe_changes();
        assert_eq!(
            tree.rotate_capability(&id),
            Err(OwnershipError::GenerationExhausted)
        );
        assert_eq!(tree.generation(&id, &visibility), Some(generation));
        assert_eq!(
            tree.claim_state(&claim, &id, &visibility),
            ClaimState::Active
        );
        assert!(changes.try_recv().is_err());
    }

    #[test]
    fn rotation_never_revives_revoked_or_disposed_bindings() {
        for revoked in [true, false] {
            let tree = OwnershipTree::new();
            let id = cap_id("terminal-rotation");
            let visibility = full_vis();
            tree.register(
                id.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Task,
                visibility.clone(),
            )
            .unwrap();
            let capture = CapturedBinding {
                capability: id.clone(),
                visibility: visibility.clone(),
                generation: tree.generation(&id, &visibility).unwrap(),
                owner: OwnerRef::Runtime,
                lifetime: LifetimeScope::Task,
            };
            if revoked {
                tree.revoke(&id);
            } else {
                tree.dispose(LifetimeScope::Task);
            }
            tree.rotate_capability(&id).unwrap();
            assert_eq!(
                tree.with_current_bindings(&[capture], || panic!("terminal binding committed")),
                Err(if revoked {
                    BindingValidationError::Revoked
                } else {
                    BindingValidationError::Disposed
                })
            );
            assert!(tree
                .register(id, OwnerRef::Runtime, LifetimeScope::Task, visibility)
                .is_err());
        }
    }

    #[test]
    fn current_binding_commit_checks_generation_owner_and_lifetime() {
        let tree = OwnershipTree::new();
        let id = cap_id("current-binding");
        let visibility = full_vis();
        let owner = OwnerRef::Run(RunId("run-a".into()));
        let lifetime = LifetimeScope::Run;
        tree.register(id.clone(), owner.clone(), lifetime, visibility.clone())
            .unwrap();
        let generation = tree.generation(&id, &visibility).unwrap();
        let commits = std::cell::Cell::new(0);
        let commit = || {
            commits.set(commits.get() + 1);
            7
        };

        assert_eq!(
            tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, commit),
            Ok(7)
        );
        for wrong_owner in [OwnerRef::Runtime, OwnerRef::Run(RunId("run-b".into()))] {
            assert_eq!(
                tree.with_current_binding(
                    &id,
                    &visibility,
                    generation,
                    &wrong_owner,
                    &lifetime,
                    commit,
                ),
                Err(BindingValidationError::BindingMismatch)
            );
        }
        for wrong_lifetime in [
            LifetimeScope::Runtime,
            LifetimeScope::Session,
            LifetimeScope::Task,
            LifetimeScope::External,
        ] {
            assert_eq!(
                tree.with_current_binding(
                    &id,
                    &visibility,
                    generation,
                    &owner,
                    &wrong_lifetime,
                    commit,
                ),
                Err(BindingValidationError::BindingMismatch)
            );
        }
        assert_eq!(
            tree.with_current_binding(
                &id,
                &visibility,
                OwnerGeneration(generation.0 + 1),
                &owner,
                &lifetime,
                commit,
            ),
            Err(BindingValidationError::GenerationMismatch)
        );
        assert_eq!(commits.get(), 1);
        assert_eq!(tree.generation(&id, &visibility), Some(generation));

        // Only the ownership authority advances this generation; no provider or
        // source generation participates in this guard.
        let current = tree.bump(LifetimeScope::Run).unwrap();
        assert_ne!(current, generation);
        assert_eq!(
            tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, commit),
            Err(BindingValidationError::GenerationMismatch)
        );
        assert_eq!(commits.get(), 1);
        assert_eq!(
            tree.with_current_binding(&id, &visibility, current, &owner, &lifetime, commit),
            Ok(7)
        );
        assert_eq!(commits.get(), 2);
    }

    #[test]
    fn same_nonce_register_replacement_rejects_old_binding() {
        for (replacement_owner, replacement_lifetime) in [
            (OwnerRef::Run(RunId("run-b".into())), LifetimeScope::Run),
            (OwnerRef::Run(RunId("run-a".into())), LifetimeScope::Task),
            (OwnerRef::Task(TaskId("task-b".into())), LifetimeScope::Task),
        ] {
            let tree = OwnershipTree::new();
            let id = cap_id("same-nonce");
            let visibility = full_vis();
            let old_owner = OwnerRef::Run(RunId("run-a".into()));
            let old_lifetime = LifetimeScope::Run;
            tree.register(
                id.clone(),
                old_owner.clone(),
                old_lifetime,
                visibility.clone(),
            )
            .unwrap();
            let generation = tree.generation(&id, &visibility).unwrap();
            let commits = std::cell::Cell::new(0);
            let commit = || {
                commits.set(commits.get() + 1);
                7
            };

            // Identical re-registration is the same authorization fact, not an
            // implicit revocation or a newly allocated owner generation.
            tree.register(
                id.clone(),
                old_owner.clone(),
                old_lifetime,
                visibility.clone(),
            )
            .unwrap();
            assert_eq!(tree.generation(&id, &visibility), Some(generation));
            assert_eq!(
                tree.with_current_binding(
                    &id,
                    &visibility,
                    generation,
                    &old_owner,
                    &old_lifetime,
                    commit,
                ),
                Ok(7)
            );
            tree.register(
                id.clone(),
                replacement_owner.clone(),
                replacement_lifetime,
                visibility.clone(),
            )
            .unwrap();
            assert_eq!(tree.generation(&id, &visibility), Some(generation));
            assert_eq!(
                tree.with_current_binding(
                    &id,
                    &visibility,
                    generation,
                    &old_owner,
                    &old_lifetime,
                    commit,
                ),
                Err(BindingValidationError::BindingMismatch)
            );
            assert_eq!(commits.get(), 1);
            assert_eq!(
                tree.with_current_binding(
                    &id,
                    &visibility,
                    generation,
                    &replacement_owner,
                    &replacement_lifetime,
                    commit,
                ),
                Ok(7)
            );
            assert_eq!(commits.get(), 2);
            assert_eq!(tree.generation(&id, &visibility), Some(generation));
        }
    }

    #[test]
    fn binding_guard_fails_closed_for_visibility_missing_revoke_dispose() {
        let tree = OwnershipTree::new();
        let id = cap_id("exact-binding");
        let owner = OwnerRef::Runtime;
        let lifetime = LifetimeScope::Runtime;
        let visibility = VisibilityScope {
            principal: Some("agent-a".into()),
            workspace: Some("workspace-a".into()),
            session: Some(SessionKey::new("test", ".")),
            allowed_kinds: Some(vec!["Resource".into(), "Tool".into()]),
            allowed_ids: Some(vec!["first".into(), "second".into()]),
            approval: Some("approved-a".into()),
        };
        tree.register(id.clone(), owner.clone(), lifetime, visibility.clone())
            .unwrap();
        let generation = tree.generation(&id, &visibility).unwrap();
        let commits = std::cell::Cell::new(0);
        let commit = || {
            commits.set(commits.get() + 1);
            7
        };
        let mut wrong_scopes = vec![full_vis()];
        for dimension in 0..6 {
            for absent in [false, true] {
                let mut scope = visibility.clone();
                match dimension {
                    0 => scope.principal = (!absent).then(|| "agent-b".into()),
                    1 => scope.workspace = (!absent).then(|| "workspace-b".into()),
                    2 => {
                        scope.session =
                            (!absent).then(|| SessionKey::with_name("test", ".", Some("other")))
                    }
                    3 => {
                        scope.allowed_kinds =
                            (!absent).then(|| vec!["Tool".into(), "Resource".into()])
                    }
                    4 => {
                        scope.allowed_ids = (!absent).then(|| vec!["second".into(), "first".into()])
                    }
                    5 => scope.approval = (!absent).then(|| "approved-b".into()),
                    _ => unreachable!(),
                }
                wrong_scopes.push(scope);
            }
        }
        for scope in wrong_scopes {
            assert_eq!(
                tree.with_current_binding(&id, &scope, generation, &owner, &lifetime, commit),
                Err(BindingValidationError::MissingBinding),
                "scope must match exactly: {scope:?}"
            );
            assert_eq!(tree.generation(&id, &scope), None);
        }
        for missing in [
            cap_id("another-name"),
            CapabilityId {
                namespace: "another-namespace".into(),
                name: id.name.clone(),
            },
        ] {
            assert_eq!(
                tree.with_current_binding(
                    &missing,
                    &visibility,
                    generation,
                    &owner,
                    &lifetime,
                    commit
                ),
                Err(BindingValidationError::MissingBinding)
            );
        }
        assert_eq!(commits.get(), 0);
        assert_eq!(
            tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, commit),
            Ok(7)
        );
        assert!(tree.revoke(&id));
        for _ in 0..2 {
            assert_eq!(
                tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, commit),
                Err(BindingValidationError::Revoked)
            );
            assert_eq!(tree.resolve(&id, &visibility), None);
            assert_eq!(tree.generation(&id, &visibility), None);
            assert_eq!(
                tree.register(id.clone(), owner.clone(), lifetime, visibility.clone()),
                Err(RegisterError::Revoked)
            );
        }
        assert_eq!(commits.get(), 1);

        // Explicit expected coverage pins the existing lifetime ordering,
        // including External; do not rederive the answer with rank().
        for (disposed, affected) in [
            (LifetimeScope::External, vec![LifetimeScope::External]),
            (
                LifetimeScope::Task,
                vec![LifetimeScope::External, LifetimeScope::Task],
            ),
            (
                LifetimeScope::Run,
                vec![
                    LifetimeScope::External,
                    LifetimeScope::Task,
                    LifetimeScope::Run,
                ],
            ),
            (
                LifetimeScope::Session,
                vec![
                    LifetimeScope::External,
                    LifetimeScope::Task,
                    LifetimeScope::Run,
                    LifetimeScope::Session,
                ],
            ),
            (
                LifetimeScope::Runtime,
                vec![
                    LifetimeScope::External,
                    LifetimeScope::Task,
                    LifetimeScope::Run,
                    LifetimeScope::Session,
                    LifetimeScope::Runtime,
                ],
            ),
        ] {
            for lifetime in [
                LifetimeScope::External,
                LifetimeScope::Task,
                LifetimeScope::Run,
                LifetimeScope::Session,
                LifetimeScope::Runtime,
            ] {
                let tree = OwnershipTree::new();
                tree.register(id.clone(), owner.clone(), lifetime, visibility.clone())
                    .unwrap();
                let generation = tree.generation(&id, &visibility).unwrap();
                let commits = std::cell::Cell::new(0);
                let commit = || {
                    commits.set(commits.get() + 1);
                    7
                };
                assert_eq!(tree.dispose(disposed), affected.contains(&lifetime));
                for _ in 0..2 {
                    let result = tree.with_current_binding(
                        &id,
                        &visibility,
                        generation,
                        &owner,
                        &lifetime,
                        commit,
                    );
                    if affected.contains(&lifetime) {
                        assert_eq!(result, Err(BindingValidationError::Disposed));
                        assert_eq!(tree.resolve(&id, &visibility), None);
                        assert_eq!(tree.generation(&id, &visibility), None);
                        assert_eq!(
                            tree.register(id.clone(), owner.clone(), lifetime, visibility.clone()),
                            Err(RegisterError::Disposed)
                        );
                    } else {
                        assert_eq!(result, Ok(7));
                        assert_eq!(tree.generation(&id, &visibility), Some(generation));
                    }
                }
                assert_eq!(
                    commits.get(),
                    if affected.contains(&lifetime) { 0 } else { 2 }
                );
            }
        }
    }

    #[test]
    fn binding_guard_serializes_revoke_after_commit() {
        let tree = OwnershipTree::new();
        let id = cap_id("commit-before-revoke");
        let visibility = full_vis();
        let owner = OwnerRef::Runtime;
        let lifetime = LifetimeScope::Runtime;
        tree.register(id.clone(), owner.clone(), lifetime, visibility.clone())
            .unwrap();
        let generation = tree.generation(&id, &visibility).unwrap();
        let entered = Barrier::new(2);
        let release = Barrier::new(2);
        let commits = AtomicUsize::new(0);
        let (attempt_tx, attempt_rx) = mpsc::channel();
        let (revoked_tx, revoked_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let admission = scope.spawn(|| {
                tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, || {
                    entered.wait();
                    release.wait();
                    commits.fetch_add(1, Ordering::SeqCst);
                    7
                })
            });
            entered.wait();
            let revoke = scope.spawn(|| {
                attempt_tx.send(tree.inner.try_lock().is_err()).unwrap();
                let result = tree.revoke(&id);
                revoked_tx.send(commits.load(Ordering::SeqCst)).unwrap();
                result
            });
            let locked = attempt_rx.recv_timeout(TEST_WAIT);
            let pending = revoked_rx.try_recv();
            // Release before assertions so a failed assertion cannot strand a
            // callback that still owns the authority mutex.
            release.wait();
            assert_eq!(admission.join().unwrap(), Ok(7));
            assert!(revoke.join().unwrap());
            assert!(locked.unwrap());
            assert_eq!(pending, Err(mpsc::TryRecvError::Empty));
            assert_eq!(revoked_rx.recv_timeout(TEST_WAIT).unwrap(), 1);
        });
        assert_eq!(
            tree.with_current_binding(&id, &visibility, generation, &owner, &lifetime, || {
                commits.fetch_add(1, Ordering::SeqCst);
            }),
            Err(BindingValidationError::Revoked)
        );
        assert_eq!(commits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn owned_batch_checks_every_prerequisite_before_committing() {
        let tree = OwnershipTree::new();
        let batch = |name| {
            (
                cap_id(name),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                full_vis(),
            )
        };
        let old = tree
            .replace_source_bindings(&[], None, [batch("keep"), batch("stale"), batch("change")])
            .unwrap()
            .unwrap();
        assert!(tree.rollback_if_matches(&old[1]));
        let result = tree.replace_source_bindings_checked(
            old[2..].iter(),
            SourcePrerequisites::Retained(&old[..2], &[]),
            [batch("change")],
            |_| panic!("stale publication"),
        );
        assert!(matches!(result, Err(SourceBindingError::Conflict(id)) if id == cap_id("stale")));
        assert!(tree.registration_generation(&old[2]).is_some());
        assert!(tree
            .replace_source_bindings(&old[2..], Some(&old[1]), [])
            .unwrap()
            .is_none());
        assert!(tree.registration_generation(&old[2]).is_some());
    }

    #[test]
    fn source_replacement_uses_registration_nonce_across_bumps() {
        let tree = OwnershipTree::new();
        let id = cap_id("replace");
        let scope = VisibilityScope::default();
        let batch = || {
            [(
                id.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                scope.clone(),
            )]
        };
        let (old, withdrew) = tree
            .replace_source_bindings_checked(
                [].iter(),
                SourcePrerequisites::Retained(&[], &[]),
                batch(),
                |_| {},
            )
            .unwrap();
        assert!(!withdrew);
        tree.bump(LifetimeScope::Runtime).unwrap();
        let claim = tree
            .claim(&id, &scope, OwnerRef::Runtime, "reader".into())
            .unwrap();
        let (current, withdrew) = tree
            .replace_source_bindings_checked(
                old.iter(),
                SourcePrerequisites::Retained(&[], &[]),
                batch(),
                |_| {},
            )
            .unwrap();
        assert!(withdrew);
        assert_eq!(tree.claim_state(&claim, &id, &scope), ClaimState::Unknown);
        assert!(tree.registration_generation(&old[0]).is_none());
        let generation = tree.registration_generation(&current[0]).unwrap();
        assert!(matches!(
            tree.replace_source_bindings_checked(
                old.iter(),
                SourcePrerequisites::Retained(&[], &[]),
                batch(),
                |_| {}
            ),
            Err(SourceBindingError::Conflict(_))
        ));
        assert_eq!(tree.registration_generation(&current[0]), Some(generation));
        tree.inner.lock().unwrap().binding_nonce = u64::MAX;
        let changes = tree.subscribe_changes();
        assert!(tree
            .replace_source_bindings_checked(
                current.iter(),
                SourcePrerequisites::Retained(&[], &[]),
                batch(),
                |_| {}
            )
            .is_err());
        assert_eq!(tree.registration_generation(&current[0]), Some(generation));
        assert!(changes.is_empty());
    }

    #[test]
    fn bump_invalidates_child_claims() {
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Task(TaskId("t1".into())),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register succeeds");
        let claim = tree
            .claim(
                &cap,
                &vis,
                OwnerRef::Task(TaskId("t1".into())),
                "r1".to_string(),
            )
            .expect("claim succeeds");
        assert_eq!(
            tree.claim_state(&claim, &cap, &vis),
            ClaimState::Active,
            "freshly-minted claim is Active"
        );

        let new_gen = tree
            .bump(LifetimeScope::Session)
            .expect("session bump succeeds");
        assert!(
            new_gen.0 > 0,
            "bump returns the monotonic generation it just minted"
        );

        assert_eq!(
            tree.claim_state(&claim, &cap, &vis),
            ClaimState::Unknown,
            "bump(Session) invalidates the Task-bounded child binding"
        );
    }

    #[test]
    fn bump_overflow_fails_closed_without_reusing_generation() {
        let tree = OwnershipTree::new();
        let cap = cap_id("overflow");
        let vis = full_vis();
        let owner = OwnerRef::Runtime;
        tree.register(
            cap.clone(),
            owner.clone(),
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register succeeds");

        // Move the test fixture to the last two representable generation steps
        // without exercising the production mutation path under test.
        {
            let mut inner = tree.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.generation_nonce = u64::MAX - 1;
            inner.fencing_nonce = u64::MAX - 2;
            let binding = inner
                .bindings
                .get_mut(&OwnershipTree::key(&cap, &vis))
                .expect("binding exists");
            binding.generation = OwnerGeneration(u64::MAX - 2);
        }
        let old_lease = tree
            .claim(&cap, &vis, owner.clone(), "old-lease".into())
            .expect("claim succeeds before exhaustion");
        assert_eq!(tree.claim_state(&old_lease, &cap, &vis), ClaimState::Active);

        let mut changes = tree.subscribe_changes();
        let bumped = tree
            .bump(LifetimeScope::Runtime)
            .expect("the final representable bump succeeds");
        assert_eq!(bumped, OwnerGeneration(u64::MAX));
        assert!(bumped > OwnerGeneration(u64::MAX - 2));
        assert!(matches!(
            wait_for_change(&mut changes, TEST_WAIT),
            OwnershipChange::Bumped {
                generation: OwnerGeneration(u64::MAX),
                scope: LifetimeScope::Runtime,
            }
        ));
        assert_eq!(
            tree.claim_state(&old_lease, &cap, &vis),
            ClaimState::Unknown,
            "the old lease remains invalid after the final successful bump"
        );

        let old_lease_state_before_failed_bump = tree.claim_state(&old_lease, &cap, &vis);
        let generation_before = tree.generation(&cap, &vis);
        let binding_before = {
            let inner = tree.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let binding = inner
                .bindings
                .get(&OwnershipTree::key(&cap, &vis))
                .expect("binding exists");
            (
                binding.owner.clone(),
                binding.lifetime,
                binding.generation,
                binding.claims.clone(),
            )
        };
        assert_eq!(
            tree.bump(LifetimeScope::Runtime),
            Err(OwnershipError::GenerationExhausted)
        );
        assert_eq!(tree.generation(&cap, &vis), generation_before);
        assert_eq!(tree.resolve(&cap, &vis), Some(()));
        let binding_after = {
            let inner = tree.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let binding = inner
                .bindings
                .get(&OwnershipTree::key(&cap, &vis))
                .expect("binding exists");
            (
                binding.owner.clone(),
                binding.lifetime,
                binding.generation,
                binding.claims.clone(),
            )
        };
        assert_eq!(binding_after, binding_before);
        assert_eq!(
            tree.claim_state(&old_lease, &cap, &vis),
            old_lease_state_before_failed_bump,
            "a failed bump does not restore or otherwise change the old lease"
        );
        assert_no_change(&mut changes, TEST_QUIET);
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Task(TaskId("incumbent-retry".into())),
                LifetimeScope::Task,
                vis.clone(),
            ),
            Ok(()),
            "an exhausted generation still preserves an incumbent binding"
        );
        assert_eq!(tree.generation(&cap, &vis), generation_before);
        let new_cap = cap_id("new-after-exhaustion");
        assert_eq!(
            tree.register_if_absent(
                new_cap.clone(),
                OwnerRef::Task(TaskId("new-binding".into())),
                LifetimeScope::Task,
                vis.clone(),
            ),
            Err(RegisterError::GenerationExhausted),
            "an exhausted generation cannot create a new binding"
        );
        assert_eq!(tree.resolve(&new_cap, &vis), None);
        assert_eq!(
            tree.register(
                cap.clone(),
                OwnerRef::Task(TaskId("replacement".into())),
                LifetimeScope::Task,
                vis.clone(),
            ),
            Err(RegisterError::GenerationExhausted),
            "an exhausted generation cannot be reused by a replacement"
        );
        assert_eq!(tree.generation(&cap, &vis), generation_before);
    }

    #[test]
    fn same_id_two_scopes_coexist() {
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis_a = restricted_vis("ws-a");
        let vis_b = restricted_vis("ws-b");

        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis_a.clone(),
        )
        .expect("register under vis_a");
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis_b.clone(),
        )
        .expect("register under vis_b");

        assert!(
            tree.resolve(&cap, &vis_a).is_some(),
            "vis_a binding resolves"
        );
        assert!(
            tree.resolve(&cap, &vis_b).is_some(),
            "vis_b binding resolves"
        );
    }

    #[test]
    fn register_after_revoke_is_rejected() {
        let tree = OwnershipTree::new();
        let cap = cap_id("revoke");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");
        tree.revoke(&cap);
        assert_eq!(
            tree.register(cap, OwnerRef::Runtime, LifetimeScope::Runtime, vis),
            Err(RegisterError::Revoked)
        );
    }

    #[test]
    fn register_after_dispose_is_rejected() {
        let tree = OwnershipTree::new();
        let cap = cap_id("dispose");
        let vis = full_vis();
        tree.dispose(LifetimeScope::Run);
        assert_eq!(
            tree.register(cap, OwnerRef::Runtime, LifetimeScope::Run, vis),
            Err(RegisterError::Disposed)
        );
    }

    #[test]
    fn bump_task_does_not_affect_parent_claim() {
        let tree = OwnershipTree::new();
        let cap = cap_id("parent");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");
        let claim = tree
            .claim(&cap, &vis, OwnerRef::Runtime, "parent".into())
            .expect("claim");
        tree.bump(LifetimeScope::Task).expect("task bump succeeds");
        assert_eq!(tree.claim_state(&claim, &cap, &vis), ClaimState::Active);
    }

    #[test]
    fn bump_runtime_invalidates_child_claim() {
        let tree = OwnershipTree::new();
        let cap = cap_id("child");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Task(TaskId("t".into())),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register");
        let claim = tree
            .claim(
                &cap,
                &vis,
                OwnerRef::Task(TaskId("t".into())),
                "child".into(),
            )
            .expect("claim");
        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");
        assert_eq!(tree.claim_state(&claim, &cap, &vis), ClaimState::Unknown);
    }

    #[test]
    fn revoke_and_dispose_are_irreversible() {
        // ── revoke path ───────────────────────────────────────────────────
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");
        let claim = tree
            .claim(&cap, &vis, OwnerRef::Runtime, "r1".to_string())
            .expect("claim");

        assert!(
            tree.revoke(&cap),
            "first revoke actually removes the binding"
        );
        assert!(
            tree.resolve(&cap, &vis).is_none(),
            "resolve returns None after revoke"
        );
        assert_eq!(
            tree.claim_state(&claim, &cap, &vis),
            ClaimState::Unknown,
            "active claim transitions to Unknown on revoke"
        );
        assert!(tree.is_revoked(&cap), "id is marked revoked (irreversible)");

        // Second revoke: still unsuccessful at removing (nothing left to drop),
        // and the irreversibility is preserved.
        assert!(
            !tree.revoke(&cap),
            "second revoke is a no-op on the bindings"
        );
        assert!(
            tree.is_revoked(&cap),
            "id stays revoked after a second revoke"
        );

        // New claim after revoke is rejected.
        assert!(
            tree.claim(&cap, &vis, OwnerRef::Runtime, "r2".to_string())
                .is_none(),
            "no new claim against a revoked id"
        );

        // ── dispose path ──────────────────────────────────────────────────
        let tree2 = OwnershipTree::new();
        tree2
            .register(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Run,
                vis.clone(),
            )
            .expect("register on tree2");

        assert!(
            tree2.dispose(LifetimeScope::Run),
            "first dispose actually releases bindings"
        );
        assert!(
            tree2.is_disposed(LifetimeScope::Run),
            "scope is marked disposed (irreversible)"
        );
        assert!(
            tree2
                .claim(&cap, &vis, OwnerRef::Runtime, "r3".to_string())
                .is_none(),
            "no new claim against a disposed scope"
        );
        assert!(
            !tree2.dispose(LifetimeScope::Run),
            "second dispose is a no-op"
        );
    }

    #[test]
    fn generation_reads_binding_and_tracks_bump() {
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        assert_eq!(tree.generation(&cap, &vis), None);
        tree.register(
            cap.clone(),
            OwnerRef::Task(TaskId("t1".into())),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register succeeds");
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(0)));
        let bumped = tree
            .bump(LifetimeScope::Task)
            .expect("normal bump succeeds");
        assert_eq!(bumped, OwnerGeneration(1));
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(1)));
    }

    #[test]
    fn generation_is_none_after_revoke_or_dispose() {
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register succeeds");
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(0)));
        assert!(tree.revoke(&cap));
        assert_eq!(tree.generation(&cap, &vis), None);

        let cap2 = cap_id("bar");
        tree.register(
            cap2.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register succeeds");
        assert!(tree.dispose(LifetimeScope::Task));
        assert_eq!(tree.generation(&cap2, &vis), None);
    }

    #[test]
    fn generation_does_not_mutate() {
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register succeeds");
        let before = tree.generation(&cap, &vis);
        let again = tree.generation(&cap, &vis);
        assert_eq!(before, again);
        assert_eq!(tree.resolve(&cap, &vis), Some(()));
    }

    #[test]
    fn generations_for_holds_one_mutex_across_concurrent_bump() {
        use crate::sync_primitives::{mpsc, Arc};
        use std::thread;

        let tree = Arc::new(OwnershipTree::new());
        let vis = full_vis();
        // A sizable id set makes a mixed-generation observation likely if the
        // helper locked per-id instead of once for the whole map.
        let ids: Vec<CapabilityId> = (0..64).map(|i| cap_id(&format!("bulk{i}"))).collect();
        for id in &ids {
            tree.register(
                id.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            )
            .expect("register");
        }

        // The bumper advances the owner nonce in a tight loop while main
        // observes with `generations_for`. The single-mutex property holds for
        // EVERY interleaving, so the "no mixed generations" assertion below
        // can never flake — the test is deterministic, not sleep-only.
        let bumper_tree = Arc::clone(&tree);
        let (start_tx, start_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let bumper = thread::spawn(move || {
            start_rx.recv().expect("start");
            loop {
                bumper_tree
                    .bump(LifetimeScope::Runtime)
                    .expect("bump before overflow");
                if stop_rx.try_recv().is_ok() {
                    break;
                }
            }
        });

        start_tx.send(()).expect("go");
        let mut saw_advanced = false;
        for _ in 0..1_000_000 {
            let gens = tree.generations_for(ids.iter().cloned(), &vis);
            assert_eq!(gens.len(), ids.len(), "every id retains a binding");
            let mut gens_sorted: Vec<OwnerGeneration> = gens.values().copied().collect();
            gens_sorted.sort();
            gens_sorted.dedup();
            assert_eq!(
                gens_sorted.len(),
                1,
                "bulk observation must never mix generations across a bump"
            );
            if gens.values().next() != Some(&OwnerGeneration(0)) {
                saw_advanced = true;
                break;
            }
        }
        stop_tx.send(()).expect("stop");
        bumper.join().expect("bumper joins");
        assert!(
            saw_advanced,
            "bumper advanced the generation while observed"
        );
    }

    #[test]
    fn register_if_absent_creates_missing_binding() {
        let tree = OwnershipTree::new();
        let cap = cap_id("absent");
        let vis = full_vis();
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            ),
            Ok(())
        );
        // A newly-inserted binding is usable: it resolves and reads gen 0.
        assert_eq!(tree.resolve(&cap, &vis), Some(()));
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(0)));
        // The inserted owner is usable: claiming as Runtime succeeds.
        assert!(tree
            .claim(&cap, &vis, OwnerRef::Runtime, "r".to_string())
            .is_some());
    }

    #[test]
    fn register_if_absent_preserves_incumbent_owner_generation_claim_lifetime() {
        let tree = OwnershipTree::new();
        let cap = cap_id("incumbent");
        let vis = full_vis();
        let incumbent = OwnerRef::Task(TaskId("t1".into()));
        tree.register(
            cap.clone(),
            incumbent.clone(),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register incumbent");
        // `claim` bumps the nonce to 1 but leaves the binding generation at 0.
        let claim = tree
            .claim(&cap, &vis, incumbent.clone(), "r1".to_string())
            .expect("claim succeeds");
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(0)));

        // Re-insert-if-absent with a different owner/lifetime must be a no-op.
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            ),
            Ok(())
        );

        // Generation preserved as 0, NOT reset to the bumped nonce (1).
        assert_eq!(tree.generation(&cap, &vis), Some(OwnerGeneration(0)));
        // Active claim preserved.
        assert_eq!(tree.claim_state(&claim, &cap, &vis), ClaimState::Active);
        // Incumbent owner preserved: Task can still claim, Runtime cannot.
        assert!(tree
            .claim(&cap, &vis, incumbent, "r2".to_string())
            .is_some());
        assert!(tree
            .claim(&cap, &vis, OwnerRef::Runtime, "r3".to_string())
            .is_none());
        // Lifetime preserved as Task: dispose(Run) removes a Task binding
        // (rank 1 <= 2). A clobbering replace to Runtime (rank 4) would survive.
        assert!(tree.dispose(LifetimeScope::Run));
        assert_eq!(tree.generation(&cap, &vis), None);
    }

    #[test]
    fn register_if_absent_rejects_revoked_and_disposed_without_resurrecting() {
        // Revoked: refused, and no binding is resurrected.
        let tree = OwnershipTree::new();
        let cap = cap_id("revoked");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");
        assert!(tree.revoke(&cap));
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            ),
            Err(RegisterError::Revoked)
        );
        assert!(tree.is_revoked(&cap));
        assert_eq!(tree.resolve(&cap, &vis), None);

        // Disposed: refused for the disposed scope (and below).
        let tree2 = OwnershipTree::new();
        let cap2 = cap_id("disposed");
        let vis2 = full_vis();
        tree2.dispose(LifetimeScope::Run);
        assert_eq!(
            tree2.register_if_absent(
                cap2.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Run,
                vis2.clone(),
            ),
            Err(RegisterError::Disposed)
        );
        assert!(tree2.is_disposed(LifetimeScope::Run));
        assert_eq!(tree2.resolve(&cap2, &vis2), None);
    }

    #[test]
    fn register_if_absent_inserts_independently_per_visibility() {
        let tree = OwnershipTree::new();
        let cap = cap_id("samecap");
        let vis_a = restricted_vis("ws-a");
        let vis_b = restricted_vis("ws-b");

        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis_a.clone(),
            ),
            Ok(())
        );
        // Same capability under a different visibility is a distinct key: it
        // inserts independently.
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis_b.clone(),
            ),
            Ok(())
        );
        assert!(tree.resolve(&cap, &vis_a).is_some());
        assert!(tree.resolve(&cap, &vis_b).is_some());

        // Re-insert under vis_a is a no-op and leaves both generations intact.
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis_a.clone(),
            ),
            Ok(())
        );
        assert_eq!(tree.generation(&cap, &vis_a), Some(OwnerGeneration(0)));
        assert_eq!(tree.generation(&cap, &vis_b), Some(OwnerGeneration(0)));
    }

    #[test]
    fn register_replaces_owner_and_invalidates_old_claim() {
        let tree = OwnershipTree::new();
        let cap = cap_id("replace");
        let vis = full_vis();
        let old_owner = OwnerRef::Task(TaskId("old".into()));
        tree.register(
            cap.clone(),
            old_owner.clone(),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register old owner");
        let old_claim = tree
            .claim(&cap, &vis, old_owner.clone(), "old-claim".to_string())
            .expect("claim old owner");

        // Explicit `register` still REPLACES: the new owner takes over.
        let new_owner = OwnerRef::Runtime;
        tree.register(
            cap.clone(),
            new_owner.clone(),
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register new owner");

        // Old owner can no longer claim; the new owner can.
        assert!(tree.claim(&cap, &vis, old_owner, "x".to_string()).is_none());
        assert!(tree
            .claim(&cap, &vis, new_owner.clone(), "new-claim".to_string())
            .is_some());
        // The old claim is invalidated by replacement (claims were reset).
        assert_eq!(
            tree.claim_state(&old_claim, &cap, &vis),
            ClaimState::Unknown
        );
    }

    #[test]
    fn register_if_absent_is_atomic_under_stale_resolve_observation() {
        use crate::sync_primitives::{mpsc, Arc};
        use std::thread;

        let tree = Arc::new(OwnershipTree::new());
        let cap = cap_id("race");
        let vis = full_vis();
        let incumbent = OwnerRef::Task(TaskId("worker".into()));

        // Main observes the binding absent BEFORE the worker registers it —
        // the stale observation the old resolve-then-register path acts on.
        assert!(tree.resolve(&cap, &vis).is_none());

        let worker_tree = Arc::clone(&tree);
        let worker_cap = cap.clone();
        let worker_vis = vis.clone();
        let worker_owner = incumbent.clone();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            worker_tree
                .register(
                    worker_cap.clone(),
                    worker_owner.clone(),
                    LifetimeScope::Task,
                    worker_vis.clone(),
                )
                .expect("worker registers incumbent");
            let claim = worker_tree
                .claim(
                    &worker_cap,
                    &worker_vis,
                    worker_owner,
                    "worker-claim".to_string(),
                )
                .expect("worker claims");
            tx.send(claim).expect("worker signals main");
        });

        // Main acts on its stale observation only after the incumbent + claim
        // are observable.
        let claim = rx.recv().expect("receive worker claim");
        worker.join().expect("worker joins");

        // Atomic insert-if-absent must not clobber the incumbent.
        assert_eq!(
            tree.register_if_absent(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            ),
            Ok(())
        );

        assert_eq!(tree.claim_state(&claim, &cap, &vis), ClaimState::Active);
        assert!(tree
            .claim(&cap, &vis, incumbent, "post".to_string())
            .is_some());
        assert!(tree
            .claim(&cap, &vis, OwnerRef::Runtime, "racer".to_string())
            .is_none());
    }

    // ── Task 1 (H-pre) tests: atomic ownership invalidation notifications ──
    //
    // These exercise the `OwnershipChange` broadcast channel and
    // `OwnershipTree::subscribe_changes`. They are the RED phase of TDD:
    // before implementation, the type names referenced here do not exist.

    /// Wait up to `timeout` for the next event on `rx`. Panics on lag, close,
    /// or timeout. The bounded spin exists so a regression that stops
    /// emitting cannot hang the test forever; it does not give the producer
    /// any timing leniency beyond what `yield_now` already affords.
    fn wait_for_change(
        rx: &mut tokio::sync::broadcast::Receiver<OwnershipChange>,
        timeout: std::time::Duration,
    ) -> OwnershipChange {
        use std::time::Instant;
        use tokio::sync::broadcast::error::TryRecvError;
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(c) => return c,
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        panic!("wait_for_change: no event within {timeout:?}")
                    }
                    std::thread::yield_now();
                }
                Err(TryRecvError::Lagged(_)) => {
                    panic!("observer lagged behind broadcast")
                }
                Err(TryRecvError::Closed) => {
                    panic!("broadcast closed unexpectedly")
                }
            }
        }
    }

    /// Wait up to `timeout` for the absence of any event on `rx`. Panics on
    /// lag, close, or receipt of an event. Symmetric counterpart to
    /// [`wait_for_change`].
    fn assert_no_change(
        rx: &mut tokio::sync::broadcast::Receiver<OwnershipChange>,
        timeout: std::time::Duration,
    ) {
        use std::time::Instant;
        use tokio::sync::broadcast::error::TryRecvError;
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(c) => panic!("assert_no_change: unexpected event {c:?} within {timeout:?}"),
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        return;
                    }
                    std::thread::yield_now();
                }
                Err(TryRecvError::Lagged(_)) => {
                    panic!("observer lagged behind broadcast")
                }
                Err(TryRecvError::Closed) => {
                    panic!("broadcast closed unexpectedly")
                }
            }
        }
    }

    /// Standard bounded wait used by the tests below. The five-second budget
    /// is far above what the in-process broadcast needs in practice; its only
    /// job is to turn a regression-induced hang into a test failure with a
    /// readable message.
    const TEST_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Short bounded wait for the no-event assertion. The producer is a single
    /// in-process `send`, so a duplicate / no-op call must surface silence
    /// almost immediately.
    const TEST_QUIET: std::time::Duration = std::time::Duration::from_millis(150);

    #[test]
    fn ownership_changes_observe_committed_state() {
        // This test proves the observable contract: a subscriber that
        // receives an `OwnershipChange` event therefore observes the
        // post-mutation state on its next lock acquisition. It does NOT
        // attempt to prove the `send` happens inside the same critical
        // section that performed the mutation — that property is
        // established by static inspection of the implementation
        // (mutation, then `send`, both inside one `Mutex` guard). The
        // observer's only role here is to read the post-event state
        // through the same lock and confirm it matches what the event
        // payload asserts.
        use crate::sync_primitives::{mpsc, Arc};

        let tree = Arc::new(OwnershipTree::new());
        let cap_a = cap_id("a");
        let cap_b = cap_id("b");
        let vis = full_vis();
        tree.register(
            cap_a.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register a");
        tree.register(
            cap_b.clone(),
            OwnerRef::Task(TaskId("t".into())),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register b");

        // ── bump ────────────────────────────────────────────────────────
        let mut rx = tree.subscribe_changes();
        let tree_obs = Arc::clone(&tree);
        let cap_a_obs = cap_a.clone();
        let cap_b_obs = cap_b.clone();
        let vis_obs = vis.clone();
        let (tx, rx_chan) = mpsc::channel::<(
            OwnershipChange,
            Option<OwnerGeneration>,
            Option<OwnerGeneration>,
        )>();
        let observer = std::thread::spawn(move || {
            let change = wait_for_change(&mut rx, TEST_WAIT);
            // Read the protected state from a fresh lock acquisition
            // AFTER the event is delivered. If the event implies
            // post-mutation visibility, this state must match the event
            // payload.
            let gen_a = tree_obs.generation(&cap_a_obs, &vis_obs);
            let gen_b = tree_obs.generation(&cap_b_obs, &vis_obs);
            tx.send((change, gen_a, gen_b)).expect("send to main");
        });

        let new_gen = tree
            .bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");

        let (change, observed_gen_a, observed_gen_b) = rx_chan
            .recv_timeout(TEST_WAIT)
            .expect("observer delivers observation within TEST_WAIT");
        observer.join().expect("observer joins");

        match change {
            OwnershipChange::Bumped { generation, scope } => {
                assert_eq!(
                    generation, new_gen,
                    "event reports the generation bump produced"
                );
                assert_eq!(
                    scope,
                    LifetimeScope::Runtime,
                    "event reports the scope bumped"
                );
                assert_eq!(
                    observed_gen_a,
                    Some(new_gen),
                    "observer sees cap_a at the generation the event claims"
                );
                assert_eq!(
                    observed_gen_b,
                    Some(new_gen),
                    "observer sees cap_b at the generation the event claims"
                );
            }
            other => panic!("expected OwnershipChange::Bumped, got {other:?}"),
        }

        // ── revoke ──────────────────────────────────────────────────────
        let mut rx2 = tree.subscribe_changes();
        let tree_obs2 = Arc::clone(&tree);
        let cap_a_obs2 = cap_a.clone();
        let vis_obs2 = vis.clone();
        let (tx2, rx_chan2) = mpsc::channel::<(OwnershipChange, bool, bool)>();
        let observer2 = std::thread::spawn(move || {
            let change = wait_for_change(&mut rx2, TEST_WAIT);
            let resolved = tree_obs2.resolve(&cap_a_obs2, &vis_obs2).is_some();
            let revoked = tree_obs2.is_revoked(&cap_a_obs2);
            tx2.send((change, resolved, revoked)).expect("send to main");
        });

        assert!(
            tree.revoke(&cap_a),
            "revoke returns true on a real binding removal"
        );

        let (change2, resolved_after, revoked_after) = rx_chan2
            .recv_timeout(TEST_WAIT)
            .expect("observer delivers observation within TEST_WAIT");
        observer2.join().expect("observer joins");

        match change2 {
            OwnershipChange::Revoked { capability } => {
                assert_eq!(
                    capability, cap_a,
                    "event identifies the revoked capability id"
                );
                assert!(
                    !resolved_after,
                    "observer sees cap_a binding gone after event"
                );
                assert!(
                    revoked_after,
                    "observer sees cap_a marked revoked after event"
                );
            }
            other => panic!("expected OwnershipChange::Revoked, got {other:?}"),
        }

        // ── dispose ─────────────────────────────────────────────────────
        let mut rx3 = tree.subscribe_changes();
        let tree_obs3 = Arc::clone(&tree);
        let (tx3, rx_chan3) = mpsc::channel::<(OwnershipChange, bool)>();
        let observer3 = std::thread::spawn(move || {
            let change = wait_for_change(&mut rx3, TEST_WAIT);
            let disposed = tree_obs3.is_disposed(LifetimeScope::Task);
            tx3.send((change, disposed)).expect("send to main");
        });

        assert!(
            tree.dispose(LifetimeScope::Task),
            "dispose returns true on a real binding release"
        );

        let (change3, disposed_after) = rx_chan3
            .recv_timeout(TEST_WAIT)
            .expect("observer delivers observation within TEST_WAIT");
        observer3.join().expect("observer joins");

        match change3 {
            OwnershipChange::Disposed { scope } => {
                assert_eq!(
                    scope,
                    LifetimeScope::Task,
                    "event identifies disposed lifetime scope"
                );
                assert!(
                    disposed_after,
                    "observer sees Task marked disposed after event"
                );
            }
            other => panic!("expected OwnershipChange::Disposed, got {other:?}"),
        }
    }

    #[test]
    fn revoke_and_dispose_notifications_are_specific() {
        let tree = OwnershipTree::new();
        let cap_alpha = cap_id("alpha");
        let cap_beta = cap_id("beta");
        let vis_alpha = restricted_vis("ws-alpha");
        let vis_beta = restricted_vis("ws-beta");

        tree.register(
            cap_alpha.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis_alpha.clone(),
        )
        .expect("register alpha");
        tree.register(
            cap_beta.clone(),
            OwnerRef::Task(TaskId("t".into())),
            LifetimeScope::Task,
            vis_beta.clone(),
        )
        .expect("register beta");

        let mut rx = tree.subscribe_changes();

        // Revoke alpha: only alpha's binding is removed.
        assert!(
            tree.revoke(&cap_alpha),
            "first revoke of alpha returns true"
        );
        let change1 = wait_for_change(&mut rx, TEST_WAIT);
        match change1 {
            OwnershipChange::Revoked { capability } => {
                assert_eq!(
                    capability, cap_alpha,
                    "revoke event names the exact capability id passed in"
                );
            }
            other => panic!("expected Revoked(alpha), got {other:?}"),
        }
        assert!(
            tree.resolve(&cap_beta, &vis_beta).is_some(),
            "beta's binding is unaffected by alpha's revoke"
        );

        // Dispose Task: only the Task binding (beta) is removed.
        assert!(
            tree.dispose(LifetimeScope::Task),
            "first dispose of Task returns true"
        );
        let change2 = wait_for_change(&mut rx, TEST_WAIT);
        match change2 {
            OwnershipChange::Disposed { scope } => {
                assert_eq!(
                    scope,
                    LifetimeScope::Task,
                    "dispose event names the exact lifetime scope passed in"
                );
            }
            other => panic!("expected Disposed(Task), got {other:?}"),
        }
        assert!(
            tree.resolve(&cap_beta, &vis_beta).is_none(),
            "beta's binding is gone after Task dispose"
        );

        // Bump: the event carries the bumped generation and the scope bumped.
        let new_gen = tree
            .bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");
        let change3 = wait_for_change(&mut rx, TEST_WAIT);
        match change3 {
            OwnershipChange::Bumped { generation, scope } => {
                assert_eq!(
                    generation, new_gen,
                    "bumped event carries the generation just minted"
                );
                assert_eq!(
                    scope,
                    LifetimeScope::Runtime,
                    "bumped event names the scope that was bumped"
                );
            }
            other => panic!("expected Bumped, got {other:?}"),
        }
    }

    #[test]
    fn ownership_subscription_does_not_change_generation() {
        // Observable contract: subscribing to `subscribe_changes()` is a
        // pure observation. It MUST NOT mutate the generation nonce. The
        // event payload a subscriber receives must carry the generation
        // another (fresh-lock) reader sees after the event.
        //
        // The previous name (`_generation_or_session_seq`) implied a
        // session-fixture check that does not exist in this file. The
        // "session" half of that claim is established by static structural
        // decoupling, not by an in-test fixture: this module owns its own
        // `tokio::sync::broadcast::Sender<OwnershipChange>` channel and
        // does not import, reference, or construct any session event
        // store, global bus, or approval authority. The authority is
        // disconnected from the session layer by construction.
        let tree = OwnershipTree::new();
        let cap = cap_id("foo");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");

        // Subscription is a pure observation: generation must not change.
        let pre_gen = tree.generation(&cap, &vis);
        let _sub1 = tree.subscribe_changes();
        let _sub2 = tree.subscribe_changes();
        let _sub3 = tree.subscribe_changes();
        let post_gen = tree.generation(&cap, &vis);
        assert_eq!(
            pre_gen, post_gen,
            "subscription does not change binding generation"
        );

        // The authority stays local: two independent subscribers both observe
        // the same event from one mutation, and the post-mutation generation
        // matches the generation carried in the event payload.
        let mut rx1 = tree.subscribe_changes();
        let mut rx2 = tree.subscribe_changes();
        let new_gen = tree
            .bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");

        let change1 = match rx1.try_recv() {
            Ok(c) => c,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                panic!("rx1 received no event after bump")
            }
            Err(e) => panic!("rx1: {e:?}"),
        };
        let change2 = match rx2.try_recv() {
            Ok(c) => c,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                panic!("rx2 received no event after bump")
            }
            Err(e) => panic!("rx2: {e:?}"),
        };
        assert_eq!(
            change1, change2,
            "all subscribers see the same event from one mutation"
        );
        match change1 {
            OwnershipChange::Bumped { generation, scope } => {
                assert_eq!(generation, new_gen);
                assert_eq!(scope, LifetimeScope::Runtime);
            }
            other => panic!("expected Bumped, got {other:?}"),
        }

        // The post-bump generation is what the event reports — subscription
        // never side-effected the nonce.
        let post_bump_gen = tree.generation(&cap, &vis);
        assert_eq!(
            post_bump_gen,
            Some(new_gen),
            "bump emitted the generation it claimed; subscription never side-effected"
        );
    }

    #[test]
    fn revoke_unknown_id_emits_event_and_rejects_registration() {
        // Tombstone-only transition: revoking an id that has no binding is
        // still a state change (the id enters the `revoked` set), and that
        // change MUST be observable. A second revoke on the same id is a
        // no-op (the tombstone already exists, no binding to drop) and
        // MUST emit nothing. Registering the same id after revocation is
        // rejected because the authority has already tombstoned it.
        let tree = OwnershipTree::new();
        let cap = cap_id("ghost");
        let vis = full_vis();

        let mut rx = tree.subscribe_changes();

        // 1. Unknown-id revoke returns false (no bindings removed) but
        //    emits one event because a fresh tombstone was inserted.
        assert!(
            !tree.revoke(&cap),
            "revoke of an unknown id returns false (binding-removal-only contract)"
        );
        let change = wait_for_change(&mut rx, TEST_WAIT);
        match change {
            OwnershipChange::Revoked { capability } => {
                assert_eq!(
                    capability, cap,
                    "event identifies the unknown id we tombstoned"
                );
            }
            other => panic!("expected Revoked, got {other:?}"),
        }

        // 2. Duplicate revoke: tombstone already present, no bindings to
        //    drop -> emit nothing.
        assert!(
            !tree.revoke(&cap),
            "duplicate revoke of an already-tombstoned id returns false"
        );
        assert_no_change(&mut rx, TEST_QUIET);

        // 3. Registration of the tombstoned id is refused: the authority
        //    remembers the revoke forever.
        let reg_err = tree
            .register(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone(),
            )
            .expect_err("register after revoke must be rejected");
        assert!(
            matches!(reg_err, RegisterError::Revoked),
            "register error is Revoked, got {reg_err:?}"
        );
    }

    #[test]
    fn dispose_empty_scope_emits_event_and_rejects_registration() {
        // Tombstone-only transition: disposing a scope that holds no
        // bindings is still a state change (the scope enters `disposed`),
        // and that change MUST be observable. A second dispose on the same
        // scope is a no-op and MUST emit nothing. Registering into the
        // disposed scope is rejected.
        let tree = OwnershipTree::new();
        let cap = cap_id("alpha");
        let vis = full_vis();
        // Register a binding into Runtime so the tree is non-empty, then
        // dispose Session (which holds no bindings).
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register");

        let mut rx = tree.subscribe_changes();

        // 1. Dispose on an empty scope returns false (no bindings released)
        //    but emits one event because a fresh tombstone was inserted.
        assert!(
            !tree.dispose(LifetimeScope::Session),
            "dispose of an empty scope returns false (binding-release-only contract)"
        );
        let change = wait_for_change(&mut rx, TEST_WAIT);
        match change {
            OwnershipChange::Disposed { scope } => {
                assert_eq!(
                    scope,
                    LifetimeScope::Session,
                    "event identifies the empty scope we tombstoned"
                );
            }
            other => panic!("expected Disposed, got {other:?}"),
        }

        // 2. Duplicate dispose: tombstone already present, no bindings to
        //    release -> emit nothing.
        assert!(
            !tree.dispose(LifetimeScope::Session),
            "duplicate dispose of an already-tombstoned scope returns false"
        );
        assert_no_change(&mut rx, TEST_QUIET);

        // 3. Registration into the disposed scope is refused: the
        //    authority remembers the dispose forever.
        let reg_err = tree
            .register(
                cap_id("beta"),
                OwnerRef::Runtime,
                LifetimeScope::Session,
                vis.clone(),
            )
            .expect_err("register into disposed scope must be rejected");
        assert!(
            matches!(reg_err, RegisterError::Disposed),
            "register error is Disposed, got {reg_err:?}"
        );
    }

    #[test]
    fn revoke_after_dispose_emits_event() {
        // Regression: dispose releases a binding (Disposed event seen),
        // then revoke on the disposed scope's id must still emit a
        // Revoked event for the tombstone, even though the binding was
        // already gone. The returned bool is binding-removal-only.
        let tree = OwnershipTree::new();
        let cap = cap_id("doomed");
        let vis = full_vis();
        tree.register(
            cap.clone(),
            OwnerRef::Task(TaskId("t".into())),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register");

        let mut rx = tree.subscribe_changes();

        // Dispose Task: drops the binding AND tombstones the scope.
        assert!(
            tree.dispose(LifetimeScope::Task),
            "dispose of Task returns true (binding released)"
        );
        let change1 = wait_for_change(&mut rx, TEST_WAIT);
        match change1 {
            OwnershipChange::Disposed { scope } => {
                assert_eq!(scope, LifetimeScope::Task);
            }
            other => panic!("expected Disposed(Task), got {other:?}"),
        }

        // Revoke the id whose binding was already released by the
        // dispose. Binding count is unchanged -> returns false; the
        // tombstone is fresh -> emits one Revoked event.
        assert!(
            !tree.revoke(&cap),
            "revoke after dispose returns false (binding already gone)"
        );
        let change2 = wait_for_change(&mut rx, TEST_WAIT);
        match change2 {
            OwnershipChange::Revoked { capability } => {
                assert_eq!(
                    capability, cap,
                    "revoke after dispose emits a Revoked event for the id"
                );
            }
            other => panic!("expected Revoked after dispose, got {other:?}"),
        }
        // And no further event follows.
        assert_no_change(&mut rx, TEST_QUIET);
    }

    /// `revoke_bound` on an unknown / not-yet-registered id must NOT create a
    /// tombstone or emit an event, so a later registration still succeeds.
    #[test]
    fn revoke_bound_unknown_leaves_no_tombstone_and_allows_later_register() {
        let tree = OwnershipTree::new();
        let cap = cap_id("typo");
        let vis = full_vis();
        let mut rx = tree.subscribe_changes();
        assert_eq!(tree.revoke_bound(&cap), BoundRevoke::NotBound);
        assert!(!tree.is_revoked(&cap), "NotBound must not tombstone");
        assert_no_change(&mut rx, TEST_QUIET);
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register after NotBound must succeed");
        assert_eq!(tree.resolve(&cap, &vis), Some(()));
    }

    /// `revoke_bound` on a bound id performs the same irreversible transition
    /// as `revoke`: every binding (all owners / visibilities) is removed, the
    /// id is tombstoned, exactly one `Revoked` event is emitted, and a later
    /// register is refused. A repeat is `AlreadyRevoked` with no event.
    #[test]
    fn revoke_bound_existing_is_irreversible_and_repeat_is_already_revoked() {
        let tree = OwnershipTree::new();
        let cap = cap_id("bound");
        let vis = full_vis();
        let restricted = restricted_vis("ws");
        tree.register(
            cap.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            vis.clone(),
        )
        .expect("register runtime");
        tree.register(
            cap.clone(),
            OwnerRef::Task(TaskId("t".into())),
            LifetimeScope::Task,
            restricted.clone(),
        )
        .expect("register task-owned restricted");
        let claim = tree
            .claim(&cap, &vis, OwnerRef::Runtime, "c".into())
            .expect("claim");
        let mut rx = tree.subscribe_changes();

        assert_eq!(tree.revoke_bound(&cap), BoundRevoke::Revoked);
        assert!(tree.is_revoked(&cap));
        assert_eq!(tree.resolve(&cap, &vis), None);
        assert_eq!(tree.resolve(&cap, &restricted), None);
        assert_eq!(tree.claim_state(&claim, &cap, &vis), ClaimState::Unknown);
        match rx.try_recv() {
            Ok(OwnershipChange::Revoked { capability }) => assert_eq!(capability, cap),
            other => panic!("expected one Revoked event, got {other:?}"),
        }
        assert_no_change(&mut rx, TEST_QUIET);
        assert_eq!(
            tree.register(
                cap.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                vis.clone()
            ),
            Err(RegisterError::Revoked)
        );

        assert_eq!(tree.revoke_bound(&cap), BoundRevoke::AlreadyRevoked);
        assert_no_change(&mut rx, TEST_QUIET);
    }
}
