//! Continuous projection host — the long-lived consumer of the two live
//! authority sources.
//!
//! [`ProjectionHost`] is NOT another authority. `mount` reuses the SAME
//! [`ToolHandlerRegistry`] and [`OwnershipTree`] the [`crate::capability::zahir_facade::ZahirFacade`]
//! already reads: it subscribes to both live change streams, keeps a
//! per-subscriber bounded pending queue, and — for its default consumer —
//! APPLIES every delivered snapshot into run-loop-readable state rather than
//! mirroring the publisher's own state back at it.
//!
//! # Two source domains, one cut
//!
//! The registry broadcast (256 slots) is a *notification* tap, never a durable
//! recovery source: a lagged receiver resyncs from a fresh snapshot. Ownership
//! changes (`Bumped` / `Revoked` / `Disposed`) never touch the registry cursor
//! — owner generation, registry revision, and session sequence are three
//! independent domains. Any ownership change or any lag invalidates the
//! projection and pushes a fresh snapshot (without advancing the registry
//! cursor, which only the registry advances).
//!
//! # Ordering invariants (externally observable)
//!
//! * subscribe-before-snapshot — both live receivers are created before the
//!   first snapshot is read, so no mutation between subscribe and snapshot is
//!   lost (it is either reflected in the snapshot or delivered as a later
//!   event);
//! * the initial snapshot is visible before any post-subscribe change —
//!   `attach` enqueues it first, under the same `publish` boundary that
//!   fan-out uses;
//! * `Invalidated` always precedes the replacement `Snapshot`;
//! * a closed host never delivers later mutations — `close` publishes the
//!   closed bit and the source worker delivers a final closed snapshot.

use crate::capability::backend::{ToolBackendAdapter, TOOL_NAMESPACE};
use crate::capability::descriptor::CapabilityId;
use crate::capability::diagnostic_control::{
    DiagnosticError, DiagnosticLifecycle, DiagnosticStatus,
};
use crate::capability::facade::{CapabilityChange, Cursor, Scope};
use crate::capability::owned_resource::OwnedDelta;
use crate::capability::ownership::{
    OwnerGeneration, OwnershipChange, OwnershipTree, RegistrationToken,
};
use crate::capability::provider_registry::SkillPublication;
use crate::capability::special::{CapabilityHandlerRegistry, SpecialPublication};
use crate::capability::zahir_facade::{FacadeEntriesSnapshot, ZahirFacade};
use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::gateway::channel_registry::capability as channel_capability;
use crate::gateway::channel_registry::{
    ChannelInstanceGeneration, ChannelInstanceSnapshot, ChannelPublisher, ChannelRegistry,
};
use crate::sync_primitives::{Arc, AtomicBool, AtomicU64, Mutex, Ordering, PoisonError, Weak};
use crate::tools::registry::{
    RegistryEntry, RegistryPublication, RegistrySnapshot, ToolHandlerRegistry,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
static REGISTRATION_ROLLBACK_HOOK: std::sync::OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> =
    std::sync::OnceLock::new();

#[cfg(test)]
fn run_registration_rollback_hook() {
    let hook = REGISTRATION_ROLLBACK_HOOK
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
pub(crate) fn set_registration_rollback_hook(hook: Arc<dyn Fn() + Send + Sync>) {
    *REGISTRATION_ROLLBACK_HOOK
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
}

/// Per-consumer pending-event capacity (Ruling14). The default consumer
/// applies snapshots into run-loop-readable state and effectively never
/// backlogs, but the SAME bound applies uniformly so a stalled applier cannot
/// grow unbounded.
pub const DEFAULT_PENDING_CAPACITY: usize = 64;

/// Minimum representable capacity. `Invalidated` + replacement `Snapshot` are
/// delivered as ONE atomic pair, so a consumer needs room for at least two
/// events; a capacity of `1` cannot represent a valid invalidation and is
/// rejected (debug-asserted in `ConsumerState::new`).
pub const MIN_PENDING_CAPACITY: usize = 2;

/// Process-wide projection host installed by the real server bootstrap.
///
/// The slot retains the host beyond the local startup binding so every
/// post-mount exit still has one explicit lifecycle owner. It is intentionally
/// install-once, matching the process lifetime of the server registry.
static PROJECTION_HOST: CapabilitySlot<Arc<ProjectionHost>> =
    CapabilitySlot::new("capability/projection-host", MissingSemantics::FailsClosed);

/// Install the process-wide projection host. Called once by server startup.
pub fn set_projection_host(host: Arc<ProjectionHost>) {
    let _ = PROJECTION_HOST.install(host);
}

/// Return the installed projection host, if startup mounted one.
pub fn projection_host() -> Option<&'static Arc<ProjectionHost>> {
    PROJECTION_HOST.get()
}

/// Type-erased view for the process capability roster.
pub(crate) const fn projection_host_slot() -> &'static dyn SlotStatus {
    &PROJECTION_HOST
}

/// One projected cut of the live authorities.
///
/// `entries` and `owner_generations` share identical id membership (an entry
/// is exposed iff its id still has a live ownership binding under the scope's
/// visibility). The registry cut (`entries` + `registry_cursor` +
/// `registry_closed`) comes from ONE `RegistrySnapshot`
/// load; the owner cut (`owner_generations`) from ONE ownership-tree
/// acquisition. The two cuts are independent authority domains and are not
/// jointly atomic — callers needing cross-authority ordering use the
/// subscribe-before-snapshot path, not this type.
#[derive(Clone)]
pub struct HostSnapshot {
    /// Registry entries in scope, keyed by tool name, SHARED behind an [`Arc`]
    /// so cloning a snapshot is cheap.
    pub entries: Arc<HashMap<String, RegistryEntry>>,
    pub(crate) plugin_packages: Arc<crate::extension::visibility::PluginPackageVisibility>,
    /// Pure Resource descriptors, never callable registry entries.
    pub resources: Vec<crate::capability::descriptor::CapabilityDescriptor>,
    /// The registry revision `entries` were frozen from (registry cut).
    pub registry_cursor: Cursor,
    /// The registry close flag from the same frozen state (registry cut).
    pub registry_closed: bool,
    /// Owner generation for every id in `entries` (identical membership).
    pub owner_generations: HashMap<CapabilityId, OwnerGeneration>,
    /// Special capability descriptors projected by the same facade cut. These
    /// are callable capabilities, not ordinary Resource descriptors.
    pub specials: Vec<crate::capability::descriptor::CapabilityDescriptor>,
}

#[cfg(test)]
#[path = "projection_host_memory_tests.rs"]
mod memory_tests;

impl HostSnapshot {
    fn from_facade(f: FacadeEntriesSnapshot) -> Self {
        HostSnapshot {
            entries: f.entries,
            plugin_packages: f.plugin_packages,
            resources: f.resources,
            registry_cursor: f.registry_cursor,
            registry_closed: f.registry_closed,
            owner_generations: f.owner_generations,
            specials: f.specials,
        }
    }
}

/// A single event delivered to a subscriber.
///
/// `Invalidated` carries no payload: it means "the projection you hold is no
/// longer derivable from delivered deltas — the NEXT event is a full
/// replacement `Snapshot`". It is distinct from a registry `Lagged` (which is
/// an internal broadcast signal, not a projection event) and from a closed
/// source (which terminates the stream).
#[derive(Clone)]
pub enum ProjectionEvent {
    Snapshot(HostSnapshot),
    Change(CapabilityChange),
    Invalidated,
}

impl std::fmt::Debug for HostSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `RegistryEntry` has no Debug (it wraps `Arc<dyn ToolHandler>`), so
        // surface the entry names instead of the entries themselves.
        f.debug_struct("HostSnapshot")
            .field("entry_names", &self.entries.keys().collect::<Vec<_>>())
            .field("registry_cursor", &self.registry_cursor)
            .field("registry_closed", &self.registry_closed)
            .field("owner_generations", &self.owner_generations)
            .field(
                "special_ids",
                &self.specials.iter().map(|d| &d.id).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl std::fmt::Debug for ProjectionEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectionEvent::Snapshot(s) => f.debug_tuple("Snapshot").field(s).finish(),
            ProjectionEvent::Change(c) => f.debug_tuple("Change").field(c).finish(),
            ProjectionEvent::Invalidated => f.write_str("Invalidated"),
        }
    }
}

/// The bounded, replaceable pending queue of one subscriber.
///
/// This is a replaceable bounded buffer, NOT a `tokio::sync::mpsc`: an mpsc
/// `try_send` on a full channel only drops the NEWEST item and cannot remove
/// the stale backlog. Overflow therefore atomically clears the stale PENDING
/// backlog and enqueues `Invalidated` + a fresh `Snapshot` (or a fresh
/// `Snapshot`.
struct QueueState {
    items: VecDeque<ProjectionEvent>,
    last_cursor: Cursor,
    facet_members: Option<HashSet<String>>,
}
impl QueueState {
    fn push_snapshot(&mut self, snapshot: HostSnapshot) {
        if let Some(members) = &mut self.facet_members {
            members.clear();
            members.extend(snapshot.entries.keys().cloned());
        }
        self.last_cursor = snapshot.registry_cursor;
        self.items.push_back(ProjectionEvent::Snapshot(snapshot));
    }
}

/// The delivery state of one subscriber (default or attached handle).
struct ConsumerState {
    scope: Scope,
    capacity: usize,
    queue: Mutex<QueueState>,
    wake: Notify,
    closed: AtomicBool,
}

impl ConsumerState {
    fn new(scope: Scope, capacity: usize) -> Self {
        debug_assert!(
            capacity >= MIN_PENDING_CAPACITY,
            "capacity {capacity} cannot represent an Invalidated+Snapshot pair"
        );
        let facet_members = scope.facet.map(|_| HashSet::new());
        ConsumerState {
            scope,
            capacity,
            queue: Mutex::new(QueueState {
                items: VecDeque::new(),
                last_cursor: Cursor(0),
                facet_members,
            }),
            wake: Notify::new(),
            closed: AtomicBool::new(false),
        }
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn last_cursor(&self) -> Cursor {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last_cursor
    }

    /// Close this receipt endpoint and explicitly discard pending external
    /// delivery. The default consumer does not use this path: its captured
    /// queue is drained by the real applier before it joins.
    fn close_and_discard(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .clear();
        self.wake.notify_waiters();
    }

    fn try_pop(&self) -> Option<ProjectionEvent> {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .pop_front()
    }

    /// Enqueue a full snapshot. On overflow, atomically replace the stale
    /// backlog with `Invalidated` + the fresh replacement `Snapshot`.
    /// Returns `true` iff overflow fired and the backlog was cleared.
    fn enqueue_snapshot(&self, snapshot: HostSnapshot) -> bool {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let backlog_cleared = if q.items.len() >= self.capacity {
            q.items.clear();
            q.items.push_back(ProjectionEvent::Invalidated);
            true
        } else {
            false
        };
        q.push_snapshot(snapshot);
        drop(q);
        self.wake.notify_one();
        backlog_cleared
    }

    /// Enqueue an invalidation pair (`Invalidated` + replacement snapshot) as
    /// ONE atomic unit: the pair is guaranteed to fit together, clearing the
    /// stale backlog first when it would not.
    fn enqueue_invalidation(&self, snapshot: HostSnapshot) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.items.len() + 2 > self.capacity {
            q.items.clear();
        }
        q.items.push_back(ProjectionEvent::Invalidated);
        q.push_snapshot(snapshot);
        drop(q);
        self.wake.notify_one();
    }

    /// Enqueue one whole registry publication cohort. Cursor admission is
    /// checked once, and a cohort is never partially appended. If the complete
    /// vector cannot fit, stale pending deltas are replaced by exactly one
    /// `Invalidated` + truthful replacement `Snapshot` pair.
    fn enqueue_cohort(
        &self,
        changes: &[CapabilityChange],
        cursor: Cursor,
        replacement: HostSnapshot,
        is_visible: impl Fn(&CapabilityChange) -> bool,
    ) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if cursor <= q.last_cursor {
            return;
        }
        let visible: Vec<_> = changes
            .iter()
            .filter_map(|change| match &mut q.facet_members {
                Some(members) => project_facet_change(members, &replacement, change),
                None => is_visible(change).then(|| change.clone()),
            })
            .collect();
        if visible.len() > self.capacity.saturating_sub(q.items.len()) {
            q.items.clear();
            q.items.push_back(ProjectionEvent::Invalidated);
            q.push_snapshot(replacement);
        } else {
            q.items
                .extend(visible.into_iter().map(ProjectionEvent::Change));
            q.last_cursor = cursor;
        }
        drop(q);
        self.wake.notify_one();
    }
}
fn project_facet_change(
    members: &mut HashSet<String>,
    snapshot: &HostSnapshot,
    change: &CapabilityChange,
) -> Option<CapabilityChange> {
    let (id, revision) = match change {
        CapabilityChange::Unregistered { id, .. } => {
            return members.remove(&id.name).then(|| change.clone());
        }
        CapabilityChange::Registered { id, revision }
        | CapabilityChange::Replaced { id, revision } => (id, revision),
        CapabilityChange::Invalidated => return Some(change.clone()),
    };
    let entry = snapshot.entries.get(&id.name);
    if entry.is_some_and(|entry| {
        !ToolBackendAdapter::source_allowed(
            &entry.descriptor.source,
            &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
        )
    }) {
        return None;
    }
    match (members.contains(&id.name), entry.is_some()) {
        (true, true) => Some(change.clone()),
        (false, true) => {
            members.insert(id.name.clone());
            Some(CapabilityChange::Registered {
                id: id.clone(),
                revision: *revision,
            })
        }
        (true, false) => {
            members.remove(&id.name);
            Some(CapabilityChange::Unregistered {
                id: id.clone(),
                revision: *revision,
            })
        }
        (false, false) => None,
    }
}

/// Run-loop-readable applied state of the default consumer. The default
/// consumer's queue is drained by a long-lived applier task that writes
/// snapshots here — the publisher's own state is never presented AS the
/// delivered state.
///
/// # Replacement receipts (observational only)
///
/// The four receipt fields below are populated by the REAL default applier
/// (the long-lived task that drains the default consumer's queue) under the
/// same lock that writes `snapshot`. They are pure read-only observation;
/// no authority, dispatcher, resolver or session path ever consults them.
/// `awaiting_replacement` is internal: it gates whether the next consumed
/// `Snapshot` counts as a replacement (true) or as a normal apply (false).
/// `close` / `closed` transitions MUST NOT touch these fields (no
/// fabrication, no reset, no restore) so a `Closing` lifecycle never lies
/// about previously consumed invalidations / replacements.
struct AppliedState {
    snapshot: Option<HostSnapshot>,
    closed: bool,
    /// Real default-applier `Invalidated` consumption count. Bumped once
    /// per consumed `Invalidated` event (the default consumer's
    /// `Invalidated` arm under the applied lock). Plain Snapshot applies
    /// (initial mount; a plain terminal close snapshot delivered when the
    /// queue is empty and no preceding invalidation is queued) do NOT
    /// bump this counter. Note: a terminal close snapshot that follows
    /// an overflow-induced `Invalidated` (queue-full delivery at close
    /// time) IS a real replacement — see `applied_replacement_count`.
    applied_invalidation_count: u64,
    /// Real default-applier replacement `Snapshot` consumption count.
    /// Bumped once per consumed `Snapshot` that follows an
    /// `Invalidated`-cleared slot (i.e. `awaiting_replacement == true` on
    /// entry). Plain `Snapshot`s that are NOT replacement (initial mount;
    /// a plain terminal close snapshot when no preceding invalidation is
    /// queued; any direct `Snapshot` that races a non-invalidated apply)
    /// MUST NOT bump this counter. A terminal close snapshot delivered
    /// AFTER an overflow-induced `Invalidated` IS a real replacement and
    /// DOES bump — the close snapshot path (via `enqueue_snapshot`) can
    /// emit `[Invalidated, Snapshot]` when the queue is full, and the
    /// applier consumes that pair honestly. Behaviour is defensible
    /// because the `Snapshot` really followed a real `Invalidated`.
    applied_replacement_count: u64,
    /// Internal gate: `true` after consuming `Invalidated` (and clearing
    /// `snapshot`); cleared on the very next consumed `Snapshot` after the
    /// replacement receipt is recorded. `false` means a consumed `Snapshot`
    /// is a normal apply and must NOT be treated as a replacement.
    awaiting_replacement: bool,
    /// Registry cursor of the most recent replacement snapshot the
    /// default applier actually applied. `None` until the first consumed
    /// `Invalidated` is followed by a replacement `Snapshot`. Stays put
    /// across close / reset (no fabrication).
    last_replacement_registry_cursor: Option<Cursor>,
    /// Canon tool-id names (just the `name` half of the existing
    /// `applied_tool_ids` shape — same vector shape that the host already
    /// exposes, so no new namespace-keyed authority is introduced) carried
    /// by the most recent applied replacement. Cleared / overwritten only
    /// on the next replacement receipt; never on close. Memory: a single
    /// `Vec<String>` overwritten per replacement (no historical growth),
    /// length bounded by the most recent replacement snapshot's entry
    /// count (no hard cap, no claim of strictly-bounded memory).
    last_replacement_tool_ids: Vec<String>,
}

/// Non-default consumers, keyed by attach id (the default consumer lives in
/// its own field so its applier has a stable handle).
struct ConsumerMap {
    next_id: u64,
    by_id: HashMap<u64, Arc<ConsumerState>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionShutdownOutcome {
    /// Whether the source worker joined without a panic or cancellation.
    pub source_joined: bool,
    /// Whether the default applier joined without a panic or cancellation.
    pub applier_joined: bool,
    /// Whether the source worker returned a `JoinError`.
    pub source_failed: bool,
    /// Whether the default applier returned a `JoinError`.
    pub applier_failed: bool,
}

struct CompletionState {
    started: bool,
    outcome: Option<ProjectionShutdownOutcome>,
}

/// Diagnostic hold plane: which side of the host the hold gates.
///
/// * `SourceIntake` — pause the source worker (registry/ownership fan-out).
///   The default applier continues so delivered state keeps moving.
/// * `Delivery` — pause the default applier. The source continues so the
///   pending depth can be observed to grow (and trigger overflow
///   replacement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticPlane {
    SourceIntake,
    Delivery,
}

/// Active diagnostic hold installed by `ProjectionHost::diagnostic_hold`.
/// While installed, the worker for `plane` suspends event advancement
/// until the release time elapses, an explicit `release()` runs, or the
/// host is closed.
struct DiagnosticHold {
    /// Per-host monotonic id; every clear is conditional on it so a stale
    /// timer or holder can never clear a newer hold.
    id: u64,
    plane: DiagnosticPlane,
    release_at: tokio::time::Instant,
    /// Host-owned expiry alarm. It (not the caller's future) is responsible
    /// for clearing the slot at `release_at`; aborted on explicit release.
    timer: tokio::task::JoinHandle<()>,
}

/// The single hold slot plus its id allocator, guarded by one mutex so
/// install / release / close / timer expiry form one state machine.
#[derive(Default)]
struct DiagnosticHoldState {
    next_id: u64,
    active: Option<DiagnosticHold>,
}

/// Optional diagnostic-only state. Disabled hosts do not allocate the hold
/// mutex or notification primitive at all.
struct DiagnosticMachinery {
    hold: Mutex<DiagnosticHoldState>,
    notify: Notify,
}

impl DiagnosticHoldState {
    /// Clear the slot if (and only if) it still holds hold `id`.
    fn clear_if(&mut self, id: u64) -> bool {
        if self.active.as_ref().is_some_and(|h| h.id == id) {
            self.active = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
struct ApplierTestGate {
    entered: Notify,
    release: Notify,
    hold: AtomicBool,
}

#[cfg(test)]
impl ApplierTestGate {
    fn new() -> Self {
        Self {
            entered: Notify::new(),
            release: Notify::new(),
            hold: AtomicBool::new(false),
        }
    }
}

struct MountedChannels {
    mount: uuid::Uuid,
    registry: Arc<ChannelRegistry>,
    supported_types: Vec<CapabilityId>,
    bindings: HashMap<CapabilityId, (Option<ChannelInstanceGeneration>, RegistrationToken)>,
}

impl MountedChannels {
    fn publish_instances(
        &mut self,
        facade: &ZahirFacade,
        tree: &OwnershipTree,
        snapshots: Vec<ChannelInstanceSnapshot>,
    ) -> Result<(), String> {
        let mut next: HashMap<_, _> = snapshots
            .into_iter()
            .map(|row| (channel_capability::instance_id(&row.id), Some(row)))
            .collect();
        next.extend(self.supported_types.iter().cloned().map(|id| (id, None)));
        next.retain(|id, _| !tree.is_revoked(id));
        next.insert(channel_capability::channel_service_id(), None);
        let unchanged = |id: &CapabilityId, row: &Option<ChannelInstanceSnapshot>| {
            self.bindings.get(id).is_some_and(|(current, _)| {
                row.as_ref().map(|instance| instance.generation) == *current
            })
        };
        let (bindings, retiring) = loop {
            let (retained, retiring): (Vec<_>, Vec<_>) = self
                .bindings
                .values()
                .map(|(_, binding)| binding.clone())
                .partition(|binding| {
                    let id = binding.capability();
                    next.get(id).is_some_and(|row| unchanged(id, row))
                });
            if next.len() == retained.len() && retiring.is_empty() {
                return Ok(());
            }
            let registrations = next
                .iter()
                .filter(|(id, row)| !unchanged(id, row))
                .map(|(id, row)| match row {
                    Some(row) => channel_capability::instance_registration(
                        id.clone(),
                        row.generation,
                        row.expiry.clone(),
                    ),
                    None if id.namespace == channel_capability::CHANNEL_TYPE_NAMESPACE => {
                        channel_capability::type_registration(id.clone())
                    }
                    None => channel_capability::registration(),
                })
                .collect();
            let delta = OwnedDelta {
                retained: &retained,
                retiring: &retiring,
                installing: registrations,
            };
            match facade.replace_owned_resources(delta, |_, _| {}) {
                Ok(bindings) => break (bindings, retiring),
                Err(error) => {
                    // A permanent revocation can also invalidate a retained token.
                    // Reclassify the full snapshot, retrying only on strict progress.
                    let pending = next.len();
                    next.retain(|id, _| {
                        id.namespace == channel_capability::CHANNEL_NAMESPACE
                            || !tree.is_revoked(id)
                    });
                    if next.len() == pending {
                        return Err(error);
                    }
                }
            }
        };
        for binding in retiring {
            self.bindings.remove(binding.capability());
        }
        for binding in bindings {
            let id = binding.capability().clone();
            let generation = next
                .remove(&id)
                .expect("published Channel resource")
                .map(|row| row.generation);
            self.bindings.insert(id, (generation, binding));
        }
        Ok(())
    }
}

/// Shared host state, owned by [`ProjectionHost`] and the explicit lifecycle boundary.
struct HostInner {
    facade: Arc<ZahirFacade>,
    registry: ToolHandlerRegistry,
    /// The sole special-capability record source mounted with this host.
    specials: CapabilityHandlerRegistry,
    /// The owner authority this host is mounted on. Also exposed (by Arc
    /// identity) so diagnostic control can refuse a second authority.
    tree: Arc<OwnershipTree>,
    /// ONE explicit sync boundary: serializes `attach`'s consumer-insert +
    /// initial snapshot with the source worker's per-event fan-out, so the
    /// initial snapshot is visible before any post-cut mutation and every
    /// post-cut mutation is delivered or explicitly replaced.
    ///
    /// Lock order: `publish` → (facade/ownership mutexes reached via
    /// `build_snapshot`) AND `publish` → `consumers` → a consumer's `queue`.
    /// Never held across an `.await`. Authority mutation (register / replace /
    /// unregister / close / bump / revoke / dispose) never takes `publish`, so
    /// no authority mutation can block on a consumer.
    publish: Mutex<()>,
    consumers: Mutex<ConsumerMap>,
    default_consumer: Arc<ConsumerState>,
    applied: Mutex<AppliedState>,
    /// Private notification-only readiness seam: notified by the default
    /// applier whenever it mutates `applied` (first apply, replacement apply,
    /// invalidated clear). Tests (and Task5's future boot gate) await this to
    /// observe ACTUAL delivery rather than a fabricated publisher-state seed.
    /// No production diagnostic or public control surface.
    readiness: Notify,
    cancel: CancellationToken,
    /// Explicit host-local close state. It is independent of both authority
    /// close bits: closing this projection never closes a shared authority.
    closed: AtomicBool,
    /// Task-control for the cancellation-safe shared completion boundary.
    source_task: Mutex<Option<JoinHandle<()>>>,
    applier_task: Mutex<Option<JoinHandle<()>>>,
    channel_task: Mutex<Option<JoinHandle<()>>>,
    channels: Mutex<Option<MountedChannels>>,
    gateway_resources: Mutex<Option<Vec<RegistrationToken>>>,
    completion: Mutex<CompletionState>,
    completion_notify: Notify,
    #[cfg(test)]
    applier_test_gate: ApplierTestGate,
    /// Diagnostic-only hold/timer machinery. `None` is the production
    /// disabled mode and allocates neither the hold mutex nor its notifier.
    diagnostics: Option<DiagnosticMachinery>,
    /// Total `Invalidated` enqueues on the default consumer (overflow
    /// recovery). Counts both `enqueue_snapshot` overflow and explicit
    /// `invalidate_all` invalidations on the default.
    replacement_count: AtomicU64,
    /// Total `Lagged` recvs observed by the source worker on either
    /// registry or ownership channel.
    lag_count: AtomicU64,
}

/// The live, long-lived projection of the two authority sources.
pub struct ProjectionHost {
    pub(crate) workbench: Arc<tokio::sync::Mutex<()>>,
    // Deletion and shutdown take workbench first, then drain answer commits.
    pub(crate) answer_commits: Arc<tokio::sync::RwLock<()>>,
    pub(crate) trade_views: Mutex<crate::gateway::handlers::workbench::TradeViews>,
    inner: Arc<HostInner>,
    modes: super::mode::ModeHost,
}

impl ProjectionHost {
    /// Mount the projection host on the SAME registry + ownership tree the
    /// facade already reads. Never creates a second authority: `ZahirFacade`
    /// is constructed from the passed registry (it owns no copy), and both
    /// live change streams are subscribed before the first snapshot.
    #[must_use]
    pub fn mount(registry: ToolHandlerRegistry, tree: Arc<OwnershipTree>) -> Arc<Self> {
        Self::mount_internal(registry, tree, DEFAULT_PENDING_CAPACITY, true)
    }

    /// Mount the canonical projection host with startup-scoped diagnostics.
    /// `false` leaves the ordinary source/delivery path unchanged while
    /// omitting all diagnostic hold/timer machinery.
    ///
    #[cfg(test)]
    #[must_use]
    pub fn mount_with_diagnostics(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        diagnostics_enabled: bool,
    ) -> Arc<Self> {
        Self::mount_internal(
            registry,
            tree,
            DEFAULT_PENDING_CAPACITY,
            diagnostics_enabled,
        )
    }

    /// Mount the canonical Tool sources plus the concrete Memory Resource.
    #[must_use]
    pub fn mount_with_memory(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<crate::memory::runtime::MemoryRuntime>,
        diagnostics_enabled: bool,
    ) -> Arc<Self> {
        let facade = ZahirFacade::new_with_memory(registry.clone(), tree.clone(), memory);
        Self::mount_sources(
            registry,
            tree,
            facade,
            DEFAULT_PENDING_CAPACITY,
            diagnostics_enabled,
        )
    }

    /// Mount the startup Policy on the same canonical Tool and Memory sources.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn mount_with_policy(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<crate::memory::runtime::MemoryRuntime>,
        policy: Arc<crate::capability::policy::PolicyEngine>,
        diagnostics_enabled: bool,
    ) -> Arc<Self> {
        let facade =
            ZahirFacade::new_with_memory_and_policy(registry.clone(), tree.clone(), memory, policy);
        Self::mount_sources(
            registry,
            tree,
            facade,
            DEFAULT_PENDING_CAPACITY,
            diagnostics_enabled,
        )
    }

    /// Mount the actual startup event source, shared by facade subscriptions and audit.
    #[must_use]
    pub fn mount_with_runtime_and_events(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<crate::memory::runtime::MemoryRuntime>,
        specials: CapabilityHandlerRegistry,
        policy: Arc<crate::capability::policy::PolicyEngine>,
        events: Arc<crate::capability::events::InMemoryEventStream>,
        diagnostics_enabled: bool,
        sandbox: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    ) -> Arc<Self> {
        Self::mount_with_runtime_sources(
            registry,
            tree,
            memory,
            specials,
            policy,
            events,
            diagnostics_enabled,
            None,
            None,
            sandbox,
        )
    }

    /// Compose externally managed provider registrations before the initial projection.
    #[must_use]
    pub fn mount_with_runtime_sources(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<crate::memory::runtime::MemoryRuntime>,
        specials: CapabilityHandlerRegistry,
        policy: Arc<crate::capability::policy::PolicyEngine>,
        events: Arc<crate::capability::events::InMemoryEventStream>,
        diagnostics_enabled: bool,
        browser: Option<&crate::capability::browser_source::BrowserCapabilitySource>,
        voice: Option<&Arc<crate::gateway::voice::provider::VoiceProviderSupervisor>>,
        sandbox: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    ) -> Arc<Self> {
        let facade = ZahirFacade::new_with_runtime_sources(
            registry.clone(),
            tree.clone(),
            memory,
            policy,
            specials,
            events,
            browser,
            voice,
        );
        if let Some(sandbox) = sandbox {
            facade.mount_sandbox(sandbox);
        }
        Self::mount_sources(
            registry,
            tree,
            facade,
            DEFAULT_PENDING_CAPACITY,
            diagnostics_enabled,
        )
    }

    fn mount_internal(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        capacity: usize,
        diagnostics_enabled: bool,
    ) -> Arc<Self> {
        let facade = ZahirFacade::new(registry.clone(), tree.clone());
        Self::mount_sources(registry, tree, facade, capacity, diagnostics_enabled)
    }

    fn mount_sources(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        facade: Arc<ZahirFacade>,
        capacity: usize,
        diagnostics_enabled: bool,
    ) -> Arc<Self> {
        let specials = facade.special_registry();
        // Subscribe to the live sources before reading the initial snapshot.
        let registry_rx = registry.subscribe_publications();
        let ownership_rx = tree.subscribe_changes();
        let special_rx = specials.subscribe();
        let skill_rx = facade.subscribe_skill_changes();

        let default_scope = Scope::default();
        let initial = HostSnapshot::from_facade(facade.snapshot_entries_in_scope(&default_scope));
        let default_consumer = Arc::new(ConsumerState::new(
            default_scope,
            capacity.max(MIN_PENDING_CAPACITY),
        ));
        // Enqueue the initial snapshot into the DEFAULT delivery queue BEFORE
        // the source/applier tasks spawn, so the REAL default applier applies
        // it (Ruling16). `applied` starts `None`; no publisher state may
        // masquerade as delivered.
        default_consumer.enqueue_snapshot(initial);

        let inner = Arc::new(HostInner {
            facade,
            registry: registry.clone(),
            specials,
            tree,
            publish: Mutex::new(()),
            consumers: Mutex::new(ConsumerMap {
                next_id: 1,
                by_id: HashMap::new(),
            }),
            default_consumer: Arc::clone(&default_consumer),
            applied: Mutex::new(AppliedState {
                snapshot: None,
                closed: false,
                applied_invalidation_count: 0,
                applied_replacement_count: 0,
                awaiting_replacement: false,
                last_replacement_registry_cursor: None,
                last_replacement_tool_ids: Vec::new(),
            }),
            readiness: Notify::new(),
            cancel: CancellationToken::new(),
            closed: AtomicBool::new(false),
            source_task: Mutex::new(None),
            applier_task: Mutex::new(None),
            channel_task: Mutex::new(None),
            channels: Mutex::new(None),
            gateway_resources: Mutex::new(None),
            completion: Mutex::new(CompletionState {
                started: false,
                outcome: None,
            }),
            completion_notify: Notify::new(),
            #[cfg(test)]
            applier_test_gate: ApplierTestGate::new(),
            diagnostics: diagnostics_enabled.then(|| DiagnosticMachinery {
                hold: Mutex::new(DiagnosticHoldState::default()),
                notify: Notify::new(),
            }),
            replacement_count: AtomicU64::new(0),
            lag_count: AtomicU64::new(0),
        });

        let host = Arc::new(ProjectionHost {
            workbench: Arc::new(tokio::sync::Mutex::new(())),
            answer_commits: Arc::new(tokio::sync::RwLock::new(())),
            trade_views: Mutex::default(),
            modes: super::mode::ModeHost::attached(inner.facade.clone()),
            inner: Arc::clone(&inner),
        });

        // Long-lived tasks. The source worker observes both live streams plus
        // the registry close signal; the applier drains the default consumer
        // queue into run-loop-readable applied state. JoinHandles are retained
        // for `close_and_await` (Task4 completes the drain proof).
        let source = tokio::spawn(source_worker(
            Arc::downgrade(&inner),
            inner.cancel.clone(),
            registry_rx,
            ownership_rx,
            special_rx,
            skill_rx,
        ));
        let applier = tokio::spawn(applier_worker(
            Arc::clone(&default_consumer),
            Arc::downgrade(&inner),
            inner.cancel.clone(),
        ));
        *inner
            .source_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(source);
        *inner
            .applier_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(applier);

        host
    }

    /// Mount the projection host with a custom default-consumer capacity.
    /// Used by diagnostic tests that need a small pending queue to exercise
    /// overflow replacement semantics. The capacity is clamped to
    /// `MIN_PENDING_CAPACITY` because `Invalidated` + replacement `Snapshot`
    /// must fit as one atomic pair.
    ///
    #[cfg(test)]
    #[must_use]
    pub fn mount_with_capacity(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        capacity: usize,
    ) -> Arc<Self> {
        Self::mount_internal(registry, tree, capacity, true)
    }

    /// Wait until the default consumer has actually applied a snapshot.
    ///
    /// This observes the same applied state used by `current_snapshot`, never
    /// the publisher's initial snapshot. `false` means the host or its source
    /// closed before a usable applied snapshot existed.
    pub async fn wait_until_ready(&self) -> bool {
        self.wait_for_registry_revision(Cursor(0)).await.is_some()
    }

    /// Wait for the default consumer to apply at least the registry revision
    /// captured by the caller. A closed projection cannot satisfy the fence.
    pub(crate) async fn wait_for_registry_revision(&self, minimum: Cursor) -> Option<HostSnapshot> {
        loop {
            let notified = self.inner.readiness.notified();
            if let Some(snapshot) = self.current_snapshot() {
                if snapshot.registry_cursor.0 >= minimum.0 {
                    return Some(snapshot);
                }
            }
            if self.inner.closed.load(Ordering::SeqCst)
                || self.inner.registry.is_closed()
                || self.inner.default_consumer.is_closed()
            {
                return None;
            }
            notified.await;
        }
    }

    /// The run-loop-readable applied snapshot, or `None` when the projection
    /// has failed closed (the installed source is closed, or the default
    /// applier observed a closed snapshot). Never returns stale entries for a
    /// closed source.
    #[must_use]
    pub fn current_snapshot(&self) -> Option<HostSnapshot> {
        // Fail closed on an installed-but-closed source.
        if self.inner.closed.load(Ordering::SeqCst) || self.inner.registry.is_closed() {
            return None;
        }
        let applied = self
            .inner
            .applied
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if applied.closed {
            return None;
        }
        applied.snapshot.clone()
    }

    /// The exact owner tree this host was mounted on. Crate-visible so
    /// diagnostic control can verify authority identity with `Arc::ptr_eq`.
    #[must_use]
    pub(crate) fn owner_tree(&self) -> &Arc<OwnershipTree> {
        &self.inner.tree
    }

    /// The existing facade mounted with this host. This is a handle-only
    /// bridge; the host does not expose any callable registry or owner state.
    #[must_use]
    pub fn facade(&self) -> Arc<ZahirFacade> {
        Arc::clone(&self.inner.facade)
    }

    /// Publish only phase-two handlers, retaining the Gateway as their owner.
    pub async fn mount_collaboration(
        &self,
        handlers: &mut crate::gateway::handlers::HandlerRegistry,
        subagents: &crate::gateway::subagents::SubagentsCapability,
        config: &crate::config::types::ExecutionConfig,
    ) -> Result<(), crate::capability::provider_registry::ProviderRegistryError> {
        use super::collaboration::{ingress, set_enabled};
        let facade = self.facade();
        let _change = facade.collaboration.change.lock().await;
        facade.prepare_replacement().await?;
        let _publish = self
            .inner
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(crate::capability::provider_registry::ProviderRegistryError::CollaborationMountRequired);
        }
        handlers.bind_collaboration_facade(&facade);
        for (registration, enabled) in [
            (
                crate::tasks::coordination::capability::registration(ingress("tasks")),
                config.tasks_enabled,
            ),
            (
                crate::group_chat::capability::registration(ingress("group_chat")),
                config.group_chat_enabled,
            ),
            (
                crate::teams::capability::registration(ingress("teams")),
                config.teams_enabled,
            ),
            (
                crate::workflow::capability::registration(ingress("workflow")),
                config.workflow_enabled,
            ),
            (
                crate::swarm::capability::registration(ingress("swarm")),
                config.swarm_enabled,
            ),
            (subagents.provider_registration(), config.subagents_enabled),
        ] {
            if !enabled {
                set_enabled(&registration.provider, false);
            }
            facade.publish_collaboration(handlers, registration)?;
        }
        facade.restore_collaboration()?;
        Ok(())
    }

    /// The mounted facade's one bounded observation source (not metadata changes).
    pub fn event_stream(&self) -> Arc<crate::capability::events::InMemoryEventStream> {
        self.inner.facade.event_stream()
    }

    /// Mount the Channel service already wired to Gateway dispatch and settings.
    pub async fn mount_channels(&self, registry: Arc<ChannelRegistry>) -> Result<(), String> {
        let changes = registry.subscribe_channel_instances();
        let supported_types = channel_capability::supported_types();
        let publisher = registry
            .mount_instances()
            .map_err(|_| "Channel instance publisher unavailable")?;
        registry.refresh_instance_declarations().await;
        let (revision, instances) = registry.instance_batch().await;
        let target = revision
            .ok()
            .flatten()
            .ok_or("Channel publisher closed during mount")?;
        let _publish = self
            .inner
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut mounted = self
            .inner
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.inner.closed.load(Ordering::Acquire) || mounted.is_some() {
            return Err("Channel service already mounted or host closed".into());
        }
        let mut channels = MountedChannels {
            mount: publisher.mount,
            registry: Arc::clone(&registry),
            supported_types,
            bindings: HashMap::new(),
        };
        if !publisher.commit(target, || {
            channels.publish_instances(&self.inner.facade, &self.inner.tree, instances)
        })? {
            return Err("Channel source changed during mount".into());
        }
        *mounted = Some(channels);
        let task = tokio::spawn(project_channel_instances(
            Arc::downgrade(&self.inner),
            self.inner.cancel.clone(),
            publisher,
            changes,
        ));
        *self
            .inner
            .channel_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(task);
        Ok(())
    }

    /// A missing row cannot distinguish a filtered resource from an unpublished insert.
    /// Fence only the queries that can see instance resources, even on an empty catalog.
    pub(crate) async fn describe_owned_consistent(
        &self,
        scope: &Scope,
        audience: crate::capability::owned_resource::ResourceAudience,
        deadline: tokio::time::Instant,
    ) -> Result<
        Vec<crate::capability::owned_resource::ResourceDescription>,
        crate::gateway::channel_registry::ChannelPublishError,
    > {
        use crate::gateway::channel_registry::ChannelPublishError as Error;
        if !Self::includes_instances(scope, audience) {
            return Ok(self.describe_owned_resources(scope, audience).await);
        }
        let mounted = self
            .inner
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|entry| (entry.mount, entry.registry.clone()));
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let Some((mount, registry)) = mounted else {
            return Ok(self.describe_owned_resources(scope, audience).await);
        };
        let current = || {
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(Error::Closed);
            }
            let target = registry.publication_target()?.ok_or(Error::Closed)?;
            if target.mount != mount {
                return Err(Error::Superseded);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            Ok(target)
        };
        loop {
            let target = current()?;
            registry.wait_published(target, deadline).await?;
            // A coalesced acknowledgement may cover several generations. Recheck
            // before authorizing rows, and again after the async status join.
            if current()? != target {
                continue;
            }
            let rows =
                tokio::time::timeout_at(deadline, self.describe_owned_resources(scope, audience))
                    .await
                    .map_err(|_| Error::Timeout)?;
            if current()? == target {
                return Ok(rows);
            }
        }
    }

    fn includes_instances(
        scope: &Scope,
        audience: crate::capability::owned_resource::ResourceAudience,
    ) -> bool {
        use crate::capability::descriptor::CapabilityKind;
        use crate::capability::owned_resource::ResourceAudience;
        audience == ResourceAudience::Operator
            && scope.visibility == Default::default()
            && scope.facet.is_none()
            && scope
                .kind
                .is_none_or(|kind| kind == CapabilityKind::Resource)
            && scope
                .namespace
                .as_deref()
                .is_none_or(|ns| ns == channel_capability::CHANNEL_INSTANCE_NAMESPACE)
    }

    pub(crate) async fn describe_owned_resources(
        &self,
        scope: &Scope,
        audience: crate::capability::owned_resource::ResourceAudience,
    ) -> Vec<crate::capability::owned_resource::ResourceDescription> {
        use crate::capability::owned_resource::ResourceSource;
        if self.inner.closed.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let snapshots = if Self::includes_instances(scope, audience) {
            let registry = self
                .inner
                .channels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|channels| Arc::clone(&channels.registry));
            match registry {
                Some(registry) => registry.instance_batch().await.1,
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        use crate::capability::descriptor::{CapabilityFacet, CapabilityKind};
        use crate::capability::owned_resource::ResourceAudience;
        let mut community = if audience == ResourceAudience::Operator
            && scope.visibility == Default::default()
            && scope
                .kind
                .is_none_or(|kind| kind == CapabilityKind::Resource)
            && scope
                .namespace
                .as_deref()
                .is_none_or(|ns| ns == "aleph/resources")
            && scope
                .facet
                .is_none_or(|facet| facet == CapabilityFacet::ProviderLifecycle)
            && self.inner.facade.sandbox_owner().is_some()
        {
            let facade = self.facade();
            match tokio::task::spawn_blocking(move || facade.refresh_community()).await {
                Ok(Ok(statuses)) => statuses,
                _ => {
                    tracing::warn!("community sandbox catalog unavailable");
                    Default::default()
                }
            }
        } else {
            Default::default()
        };
        // Authorize after the last await. Revocation need not change the source revision.
        let mut rows = self.inner.facade.describe_owned_resources(scope, audience);
        let mut live: HashMap<_, _> = snapshots
            .into_iter()
            .map(|instance| (channel_capability::instance_id(&instance.id), instance))
            .collect();
        rows.retain_mut(|row| match &row.source {
            ResourceSource::Static | ResourceSource::Status(_) => true,
            ResourceSource::Channel(generation) => {
                row.status = live
                    .remove(&row.descriptor.id)
                    .filter(|instance| instance.generation == *generation);
                row.status.is_some()
            }
            ResourceSource::Community(_) => {
                let Some((token, status)) = community.remove(&row.descriptor.id) else {
                    return false;
                };
                if row.token.as_deref() != Some(&token) {
                    return false;
                }
                row.source = ResourceSource::Status(Arc::new(status));
                true
            }
            ResourceSource::Sandbox(owner) => {
                let Some(token) = row.token.as_deref() else {
                    return false;
                };
                let Some(status) = self.inner.facade.sample_sandbox_status(token, owner) else {
                    return false;
                };
                row.source = ResourceSource::Status(Arc::new(serde_json::json!(status)));
                true
            }
        });
        if self.inner.closed.load(Ordering::SeqCst) {
            rows.clear();
        }
        rows
    }

    /// Mount the owned Gateway resource contracts.
    pub fn mount_gateway_resources(&self) -> Result<(), String> {
        let _publish = self
            .inner
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut mounted = self
            .inner
            .gateway_resources
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.inner.closed.load(Ordering::Acquire) || mounted.is_some() {
            return Err("Gateway resources already mounted or host closed".into());
        }
        self.modes.mount(&self.inner.tree)?;
        *mounted = Some(self.inner.facade.replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![
                    crate::gateway::network_access::registration(),
                    crate::gateway::security::authorization::registration(),
                    crate::builtin_tools::scratchpad::version::registration(),
                    #[cfg(unix)]
                    super::recovery::registration(),
                    super::research::registration(),
                    super::workbench::registration(),
                    crate::gateway::thinking::registration(),
                ],
            },
            |_, _| {},
        )?);
        Ok(())
    }

    /// Lifecycle controls for trusted, in-process mode providers.
    pub fn modes(&self) -> &super::mode::ModeHost {
        &self.modes
    }

    /// The single special-capability registry mounted with this host.
    #[must_use]
    pub fn specials(&self) -> CapabilityHandlerRegistry {
        self.inner.specials.clone()
    }

    /// Register the host-owned canonical adapters. Domain owners are not
    /// mounted in Task3, so their handlers remain typed `Unavailable`.
    ///
    /// Test fixture: production registers the terminal source through
    /// `register_special_tool_adapters_with_terminal_source`, so the
    /// source-less variant stays out of the runtime surface (severed-wire
    /// audit 2026-11-20).
    #[cfg(test)]
    pub fn register_special_tool_adapters(
        &self,
        tools: &ToolHandlerRegistry,
    ) -> Result<Vec<crate::capability::descriptor::CapabilityId>, String> {
        self.register_special_tool_adapters_with_terminal_source(tools, None)
    }

    pub fn register_special_tool_adapters_with_terminal_source(
        &self,
        tools: &ToolHandlerRegistry,
        terminal_source: Option<&Arc<crate::capability::tool_adapters::TerminalCapabilitySource>>,
    ) -> Result<Vec<crate::capability::descriptor::CapabilityId>, String> {
        if !self.inner.facade.is_backed_by_registry(tools) {
            return Err("special adapters must use the mounted canonical Tool registry".into());
        }
        self.inner
            .specials
            .bind_domain_facade(&self.inner.facade)
            .map_err(|error| error.to_string())?;
        let bundle =
            crate::capability::tool_adapters::register_canonical_adapters_with_tools_bundle(
                &self.inner.specials,
                Some(tools),
                terminal_source,
            )
            .map_err(|error| error.to_string())?;
        let ids = bundle.ids.clone();
        if let Err(error) = self.bind_runtime_specials(&ids) {
            #[cfg(test)]
            run_registration_rollback_hook();
            bundle.dispose();
            return Err(error);
        }
        Ok(ids)
    }

    pub fn mount_worktrees(
        &self,
        source: Arc<super::worktrees::WorktreeCapabilitySource>,
    ) -> Result<(), String> {
        self.mount_runtime_specials(vec![source.registration()?])
    }

    /// Mount a host-owned group of special providers with runtime ownership.
    pub(crate) fn mount_runtime_specials(
        &self,
        registrations: Vec<crate::capability::special::SpecialRegistration>,
    ) -> Result<(), String> {
        let mut handles = Vec::with_capacity(registrations.len());
        let result = (|| {
            for registration in registrations {
                handles.push(
                    self.inner
                        .specials
                        .register_with_handle(registration)
                        .map_err(|error| error.to_string())?,
                );
            }
            let ids = handles
                .iter()
                .map(|handle| handle.id().clone())
                .collect::<Vec<_>>();
            self.bind_runtime_specials(&ids)
        })();
        if result.is_err() {
            for handle in handles {
                let _ = handle.dispose();
            }
        }
        result
    }

    fn bind_runtime_specials(
        &self,
        ids: &[crate::capability::descriptor::CapabilityId],
    ) -> Result<(), String> {
        self.inner
            .tree
            .register_runtime_group_if_compatible(ids.iter().cloned())
            .map_err(|error| format!("ownership registration failed: {error:?}"))?;
        // Registration happens after mount in the production startup seam. Queue
        // a fresh snapshot so the real applier, not publisher state, observes it.
        let _publish = self
            .inner
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = build_snapshot(&self.inner, &Scope::default());
        self.inner.default_consumer.enqueue_snapshot(snapshot);
        Ok(())
    }

    /// `true` once the host has been requested to close or has reached its
    /// shared completion boundary. The diagnostic control uses this gate to
    /// refuse further mutations on a closed host.
    #[must_use]
    pub fn is_closing(&self) -> bool {
        if self.inner.closed.load(Ordering::Acquire) {
            return true;
        }
        self.inner
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .outcome
            .is_some()
    }

    /// Attach a new subscriber with its own independent bounded queue, scoped
    /// by `scope`. The initial snapshot is enqueued FIRST, under the same
    /// `publish` boundary fan-out uses, so it is visible before any
    /// post-attach change.
    #[must_use]
    pub fn attach(&self, scope: Scope) -> ProjectionHandle {
        let _publish = self
            .inner
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let consumer = Arc::new(ConsumerState::new(scope, DEFAULT_PENDING_CAPACITY));
        let mut id = 0;
        if !self.inner.closed.load(Ordering::SeqCst) {
            let snapshot = build_snapshot(&self.inner, &consumer.scope);
            consumer.enqueue_snapshot(snapshot);
            let mut map = self
                .inner
                .consumers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            id = map.next_id;
            map.next_id += 1;
            map.by_id.insert(id, Arc::clone(&consumer));
        } else {
            consumer.close_and_discard();
        }
        drop(_publish);

        ProjectionHandle {
            host: Arc::clone(&self.inner),
            id,
            consumer,
            cancel: CancellationToken::new(),
        }
    }

    /// Close the host and await the one shared, cancellation-safe teardown.
    ///
    /// Local close is linearized under `publish`, stops source intake, and
    /// closes attached receipt queues without closing either shared authority.
    /// A separately authority-driven registry close still wakes the source
    /// worker and follows the same completion boundary. The teardown task owns
    /// both real worker joins, so dropping one waiter cannot detach them.
    pub async fn close_and_await(self: Arc<Self>) -> ProjectionShutdownOutcome {
        start_shutdown(&self.inner);
        {
            let _guard = self.workbench.lock().await;
            let _answers = self.answer_commits.write().await;
            *self.trade_views.lock().unwrap() = Default::default();
        }
        loop {
            let notified = self.inner.completion_notify.notified();
            tokio::pin!(notified);
            if let Some(outcome) = self
                .inner
                .completion
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .outcome
                .clone()
            {
                return outcome;
            }
            notified.await;
        }
    }

    /// Read-only diagnostic snapshot of the host's current state. Never
    /// mutates host state. The host-local `closed` bit drives `Closing` /
    /// `Closed` lifecycle; the shared completion outcome drives `Closed` for
    /// callers that awaited `close_and_await`.
    #[must_use]
    pub fn diagnostic_status(&self) -> DiagnosticStatus {
        let completion = self
            .inner
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let lifecycle = if completion.outcome.is_some() {
            DiagnosticLifecycle::Closed
        } else if self.inner.closed.load(Ordering::Acquire) || completion.started {
            DiagnosticLifecycle::Closing
        } else {
            DiagnosticLifecycle::Active
        };
        drop(completion);

        let applied = self
            .inner
            .applied
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let registry_cursor = applied
            .snapshot
            .as_ref()
            .map(|s| s.registry_cursor)
            .unwrap_or_default();
        let applied_tool_ids: Vec<CapabilityId> = applied
            .snapshot
            .as_ref()
            .map(|s| {
                s.entries
                    .keys()
                    .map(|name| CapabilityId {
                        namespace: TOOL_NAMESPACE.to_string(),
                        name: name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let applied_owner_generations = applied
            .snapshot
            .as_ref()
            .map(|s| s.owner_generations.clone())
            .unwrap_or_default();
        // Same lock cut as the snapshot above (Ruling16: no two-cut pairing).
        // Receipts are populated by the REAL default applier; close/reset
        // does NOT touch them, so a Closing / Closed lifecycle never lies
        // about previously consumed invalidations / replacements.
        let applied_invalidation_count = applied.applied_invalidation_count;
        let applied_replacement_count = applied.applied_replacement_count;
        let last_replacement_registry_cursor = applied.last_replacement_registry_cursor;
        let last_replacement_tool_ids = applied.last_replacement_tool_ids.clone();
        drop(applied);

        let q = self
            .inner
            .default_consumer
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pending_depth = q.items.len();
        let pending_capacity = self.inner.default_consumer.capacity;
        drop(q);

        DiagnosticStatus {
            lifecycle,
            registry_cursor,
            pending_depth,
            pending_capacity,
            replacement_count: self.inner.replacement_count.load(Ordering::Acquire),
            lag_count: self.inner.lag_count.load(Ordering::Acquire),
            applied_tool_ids,
            applied_owner_generations,
            applied_invalidation_count,
            applied_replacement_count,
            last_replacement_registry_cursor,
            last_replacement_tool_ids,
            sandbox_provider: self.inner.facade.sandbox_status(),
        }
    }

    /// Install a diagnostic hold for `duration` on the named plane. While
    /// installed, the worker for that plane suspends event advancement until
    /// the hold clears (release-time elapses, `release()` is called, or the
    /// host closes). At most one hold may be active. Duration must be
    /// `1..=5000 ms`.
    pub async fn diagnostic_hold(
        &self,
        plane: DiagnosticPlane,
        duration: Duration,
    ) -> Result<(), DiagnosticError> {
        let Some(diagnostics) = self.inner.diagnostics.as_ref() else {
            return Err(DiagnosticError::Closed);
        };
        if duration.is_zero() || duration > Duration::from_millis(5000) {
            return Err(DiagnosticError::InvalidHoldDuration);
        }
        if self.is_closing() {
            return Err(DiagnosticError::Closed);
        }
        let release_at = tokio::time::Instant::now() + duration;
        let id = {
            let mut guard = diagnostics
                .hold
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.active.is_some() {
                return Err(DiagnosticError::HoldAlreadyActive);
            }
            guard.next_id = guard.next_id.wrapping_add(1);
            let id = guard.next_id;
            // The host owns expiry: the alarm clears the slot even if the
            // caller's future is dropped. It holds only a `Weak` so it never
            // extends the host's lifetime, and clears only its own id. It is
            // spawned under the slot lock, so it cannot observe the slot
            // before this hold is installed.
            let weak = Arc::downgrade(&self.inner);
            let timer = tokio::spawn(async move {
                tokio::time::sleep_until(release_at).await;
                if let Some(inner) = weak.upgrade() {
                    if let Some(diagnostics) = inner.diagnostics.as_ref() {
                        let cleared = diagnostics
                            .hold
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .clear_if(id);
                        if cleared {
                            diagnostics.notify.notify_waiters();
                        }
                    }
                }
            });
            guard.active = Some(DiagnosticHold {
                id,
                plane,
                release_at,
                timer,
            });
            id
        };
        diagnostics.notify.notify_waiters();

        // Wait until hold `id` no longer occupies the slot (timer expiry,
        // release, or close). Dropping this future has no effect on the slot.
        loop {
            let notified = diagnostics.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let still_ours = diagnostics
                .hold
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .active
                .as_ref()
                .is_some_and(|h| h.id == id);
            if !still_ours {
                return Ok(());
            }
            notified.await;
        }
    }

    /// Release any active diagnostic hold. No-op if no hold is active.
    pub fn diagnostic_release(&self) {
        let Some(diagnostics) = self.inner.diagnostics.as_ref() else {
            return;
        };
        let taken = diagnostics
            .hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .take();
        if let Some(hold) = taken {
            // The slot is already cleared under the lock; aborting the alarm
            // only avoids a redundant wake (its id-guarded clear is a no-op).
            hold.timer.abort();
            diagnostics.notify.notify_waiters();
        }
    }

    /// Request host-local close (releasing any active hold) and await the
    /// shared completion boundary for up to 5000 ms. Returns
    /// `CloseTimeout { elapsed_ms: 5000 }` on timeout.
    pub async fn diagnostic_close(&self) -> Result<ProjectionShutdownOutcome, DiagnosticError> {
        self.diagnostic_release();
        start_shutdown(&self.inner);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(5000);
        loop {
            let notify = self.inner.completion_notify.notified();
            tokio::pin!(notify);
            notify.as_mut().enable();
            {
                let guard = self
                    .inner
                    .completion
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(outcome) = guard.outcome.clone() {
                    return Ok(outcome);
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(DiagnosticError::CloseTimeout { elapsed_ms: 5000 });
            }
            let remaining = deadline - now;
            tokio::time::timeout(remaining, notify).await.ok();
        }
    }
}

/// Test-only crate-visible handles on the private default-applier barrier
/// ([`ApplierTestGate`]), so sibling modules (e.g. the diagnostics tool) can
/// stall the REAL applier mid-delivery and drive a live `CloseTimeout`
/// without wall-clock sleeps. Compiled out of production builds; the
/// production 5000 ms close contract is untouched.
#[cfg(test)]
impl ProjectionHost {
    /// Arm the barrier and return a future that resolves once the real
    /// default applier has entered it. The `Notified` is created before the
    /// caller triggers the next snapshot, so the wake cannot be missed.
    pub(crate) fn test_arm_applier_gate(&self) -> tokio::sync::futures::Notified<'_> {
        self.inner
            .applier_test_gate
            .hold
            .store(true, Ordering::SeqCst);
        self.inner.applier_test_gate.entered.notified()
    }

    /// Disarm the barrier and wake the stalled applier.
    pub(crate) fn test_release_applier_gate(&self) {
        self.inner
            .applier_test_gate
            .hold
            .store(false, Ordering::SeqCst);
        self.inner.applier_test_gate.release.notify_waiters();
    }

    /// Whether the shared completion boundary has recorded an outcome.
    pub(crate) fn test_completion_recorded(&self) -> bool {
        self.inner
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .outcome
            .is_some()
    }
}

/// A subscriber's receipt end of the projection stream.
pub struct ProjectionHandle {
    host: Arc<HostInner>,
    id: u64,
    consumer: Arc<ConsumerState>,
    cancel: CancellationToken,
}

impl ProjectionHandle {
    /// Receive the next event: the initial snapshot, then changes / invalidations
    /// in delivery order. `None` once the consumer is closed (or cancelled) and
    /// its pending queue is drained.
    pub async fn recv(&mut self) -> Option<ProjectionEvent> {
        loop {
            let notified = self.consumer.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(event) = self.consumer.try_pop() {
                return Some(event);
            }
            if self.consumer.is_closed() || self.cancel.is_cancelled() {
                return None;
            }
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return None,
                _ = &mut notified => {}
            }
        }
    }

    /// Stop delivery: the consumer is marked closed, so `recv` drains any
    /// already-pending events and then returns `None`.
    pub fn cancel(&self) {
        self.consumer.mark_closed();
    }

    /// Close this subscriber and remove it from the host fan-out map. There is
    /// no per-handle delivery task: the handle owns only a receipt queue, so
    /// close linearizes removal and explicitly discards that queue.
    pub async fn close(self) {
        let _publish = self
            .host
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut map = self
            .host
            .consumers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        map.by_id.remove(&self.id);
        self.consumer.close_and_discard();
    }
}

impl Drop for ProjectionHandle {
    fn drop(&mut self) {
        if self.id == 0 {
            self.consumer.close_and_discard();
            return;
        }
        let _publish = self
            .host
            .publish
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut map = self
            .host
            .consumers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        map.by_id.remove(&self.id);
        self.consumer.close_and_discard();
    }
}

impl Drop for ProjectionHost {
    fn drop(&mut self) {
        request_local_close(&self.inner);
        // Drop cannot await, but when it occurs on a Tokio runtime it can
        // still install the same owned teardown boundary. Outside a runtime
        // the cancellation request remains valid and the weak workers exit;
        // a later explicit close waiter can perform the joins.
        if tokio::runtime::Handle::try_current().is_ok() {
            start_shutdown(&self.inner);
        }
    }
}

/// Request host-local shutdown at the publish linearization point. Attached
/// receipt queues are explicitly discarded; the default queue is retained so
/// the real applier can finish the event it already captured.
/// Suspend the calling worker while a diagnostic hold is active on `plane`.
/// Returns `true` if it waited (the caller re-checks from the loop top) and
/// `false` when there is nothing to wait for. Cancellation always bypasses
/// the hold so ordinary shutdown is never delayed by a diagnostic hold.
async fn wait_diagnostic_hold(
    inner: &Weak<HostInner>,
    plane: DiagnosticPlane,
    cancel: &CancellationToken,
) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    let Some(active) = inner.upgrade() else {
        return false;
    };
    let Some(diagnostics) = active.diagnostics.as_ref() else {
        return false;
    };
    // Arm the wakeup BEFORE reading the slot so a concurrent release/expiry
    // between the read and the await cannot be lost.
    let notify = diagnostics.notify.notified();
    tokio::pin!(notify);
    notify.as_mut().enable();
    let release_at = diagnostics
        .hold
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .active
        .as_ref()
        .filter(|h| h.plane == plane)
        .map(|h| h.release_at);
    let Some(release_at) = release_at else {
        return false;
    };
    if release_at <= tokio::time::Instant::now() {
        return false;
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {}
        _ = tokio::time::sleep_until(release_at) => {}
        _ = &mut notify => {}
    }
    true
}

async fn project_channel_instances(
    weak: Weak<HostInner>,
    cancel: CancellationToken,
    publisher: ChannelPublisher,
    mut changes: tokio::sync::watch::Receiver<u64>,
) {
    let mut retry = false;
    loop {
        let retrying = tokio::select! {
            () = cancel.cancelled() => return,
            changed = changes.changed() => {if changed.is_err(){return;}false},
            ()=tokio::time::sleep(std::time::Duration::from_millis(50)),if retry=>true,
        };
        let (revision, snapshots) = tokio::select! {
            () = cancel.cancelled() => return,
            batch = publisher.registry.instance_batch() => batch,
        };
        let Ok(Some(target)) = revision else { return };
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let _publish = inner.publish.lock().unwrap_or_else(PoisonError::into_inner);
        let mut mounted = inner
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(channels) = mounted.as_mut() else {
            return;
        };
        retry = match publisher.commit(target, || {
            channels.publish_instances(&inner.facade, &inner.tree, snapshots)
        }) {
            Ok(_) => false,
            Err(error) => {
                tracing::warn!(%error,"Channel instance publication failed");
                !retrying
            }
        };
    }
}

fn withdraw_resources(inner: &HostInner, bindings: &[RegistrationToken]) {
    if let Err(error) = inner
        .facade
        .replace_owned_resources(OwnedDelta::withdraw(bindings), |_, _| {})
    {
        tracing::error!(%error, "Resource withdrawal failed");
    }
}

fn request_local_close(inner: &Arc<HostInner>) {
    let _publish = inner.publish.lock().unwrap_or_else(PoisonError::into_inner);
    if !inner.closed.swap(true, Ordering::SeqCst) {
        inner.facade.close_collaboration();
        let mounted = inner
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(channels) = mounted {
            channels.registry.close_publisher(channels.mount);
            let bindings: Vec<_> = channels
                .bindings
                .into_values()
                .map(|(_, binding)| binding)
                .collect();
            withdraw_resources(inner, &bindings);
        }
        if let Some(bindings) = inner
            .gateway_resources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            withdraw_resources(inner, &bindings);
        }
        let consumers = inner
            .consumers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for consumer in consumers.by_id.values() {
            consumer.close_and_discard();
        }
        inner.default_consumer.mark_closed();
        inner.readiness.notify_waiters();
    }
    drop(_publish);
    // Specials are host-owned records, unlike the shared Tool registry; close
    // them at this lifecycle boundary so captured entries fail closed after the
    // host is gone.
    let _ = inner.specials.close();
    inner.cancel.cancel();
}

/// Start the one explicit host teardown task. It owns every worker join;
/// close callers only observe the shared completion state and cannot detach
/// the joins by being cancelled.
fn start_shutdown(inner: &Arc<HostInner>) {
    request_local_close(inner);
    let should_spawn = {
        let mut state = inner
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.started {
            false
        } else {
            state.started = true;
            true
        }
    };
    if should_spawn {
        let owned = Arc::clone(inner);
        tokio::spawn(async move {
            let source_task = owned
                .source_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let source_failed = match source_task {
                Some(task) => task.await.is_err(),
                None => false,
            };
            owned.default_consumer.mark_closed();
            let applier_task = owned
                .applier_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let applier_failed = match applier_task {
                Some(task) => task.await.is_err(),
                None => false,
            };
            let channel_task = owned
                .channel_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let channel_failed = match channel_task {
                Some(task) => task.await.is_err(),
                None => false,
            };
            let _change = owned.facade.collaboration.change.lock().await;
            let drain_failed = owned.facade.drain_withdrawn().await.is_err();
            let source_failed = source_failed || drain_failed;
            let outcome = ProjectionShutdownOutcome {
                source_joined: !(source_failed || channel_failed),
                applier_joined: !applier_failed,
                source_failed: source_failed || channel_failed,
                applier_failed,
            };
            owned
                .completion
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .outcome = Some(outcome);
            owned.completion_notify.notify_waiters();
        });
    }
}

/// Build a fresh [`HostSnapshot`] for `scope` from one captured registry cut.
fn build_snapshot_from_cut(
    inner: &HostInner,
    scope: &Scope,
    registry_cut: &RegistrySnapshot,
) -> HostSnapshot {
    HostSnapshot::from_facade(
        inner
            .facade
            .snapshot_entries_in_scope_from(scope, registry_cut),
    )
}

/// Capture one registry cut and derive a snapshot from it.
fn build_snapshot(inner: &HostInner, scope: &Scope) -> HostSnapshot {
    let registry_cut = inner.registry.published_request_projection();
    build_snapshot_from_cut(inner, scope, &registry_cut)
}

/// Source worker: the single subscriber to both live streams.
///
/// * registry change → default consumer gets a fresh snapshot; non-default
///   in-scope consumers get the mapped change (overflow → replaced);
/// * any ownership change or any lag → invalidate every consumer (fresh
///   snapshot, registry cursor untouched);
/// * close → deliver a final closed snapshot and terminate.
async fn source_worker(
    inner: Weak<HostInner>,
    cancel: CancellationToken,
    mut registry_rx: broadcast::Receiver<RegistryPublication>,
    mut ownership_rx: broadcast::Receiver<OwnershipChange>,
    mut special_rx: broadcast::Receiver<SpecialPublication>,
    mut skill_rx: broadcast::Receiver<SkillPublication>,
) {
    let Some(initial_inner) = inner.upgrade() else {
        return;
    };
    let close_signal = initial_inner.registry.close_signal();
    let notified = close_signal.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let already_closed = initial_inner.registry.is_closed();
    drop(initial_inner);
    if already_closed {
        if let Some(inner) = inner.upgrade() {
            deliver_close(&inner);
        }
        return;
    }

    loop {
        // Diagnostic hold: pause source intake if the SourceIntake plane is held.
        if wait_diagnostic_hold(&inner, DiagnosticPlane::SourceIntake, &cancel).await {
            continue;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = &mut notified => {
                if let Some(inner) = inner.upgrade() {
                    deliver_close(&inner);
                }
                return;
            }
            res = registry_rx.recv() => {
                match res {
                    Ok(publication) => {
                        if let Some(inner) = inner.upgrade() {
                            process_registry_publication(&inner, publication);
                        } else {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(inner) = inner.upgrade() {
                            inner.lag_count.fetch_add(1, Ordering::Relaxed);
                            invalidate_all(&inner);
                        } else {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if let Some(inner) = inner.upgrade() {
                            deliver_close(&inner);
                        }
                        return;
                    }
                }
            }
            res = ownership_rx.recv() => {
                match res {
                    Ok(_) => {
                        if let Some(inner) = inner.upgrade() {
                            invalidate_all(&inner);
                        } else {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(inner) = inner.upgrade() {
                            inner.lag_count.fetch_add(1, Ordering::Relaxed);
                            invalidate_all(&inner);
                        } else {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if let Some(inner) = inner.upgrade() {
                            deliver_close(&inner);
                        }
                        return;
                    }
                }
            }
            res = skill_rx.recv() => {
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                match res {
                    Ok(publication) => invalidate_matching(&inner, |scope| publication.affects(scope)),
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        inner.lag_count.fetch_add(1, Ordering::Relaxed);
                        invalidate_matching(&inner, SkillPublication::scope_includes_skills);
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        deliver_close(&inner);
                        return;
                    }
                }
            }
            res = special_rx.recv() => {
                match res {
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(inner) = inner.upgrade() {
                            invalidate_all(&inner);
                        } else {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if let Some(inner) = inner.upgrade() {
                            deliver_close(&inner);
                        }
                        return;
                    }
                }
            }
        }
    }
}

/// Whether every live consumer already reflects this publication cursor.
/// Called under `publish`, before taking the consumer-map lock.
fn publication_already_reflected(inner: &HostInner, cursor: Cursor) -> bool {
    if !inner.default_consumer.is_closed() && inner.default_consumer.last_cursor() < cursor {
        return false;
    }
    let consumers = inner
        .consumers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    consumers
        .by_id
        .values()
        .filter(|consumer| !consumer.is_closed())
        .all(|consumer| consumer.last_cursor() >= cursor)
}

/// Fan out one primary registry publication to every consumer.
fn process_registry_publication(inner: &HostInner, publication: RegistryPublication) {
    let (cursor, changes) = inner.facade.map_registry_publication(publication.clone());
    let _publish = inner.publish.lock().unwrap_or_else(PoisonError::into_inner);
    if inner.closed.load(Ordering::SeqCst) {
        return;
    }
    if publication_already_reflected(inner, cursor) {
        return;
    }

    // Never label a publication against a later registry cut. Recover with a
    // single truthful cut, shared by every scope derived below.
    let registry_cut = inner.registry.published_request_projection();
    if registry_cut.revision() > cursor.0 {
        invalidate_all_from_cut(inner, &registry_cut);
        return;
    }

    // Default consumer: apply a fresh snapshot so run-loop-readable state stays
    // current (the applier drains this queue into `applied`). Reconcile this
    // publication even if the default consumer has closed; attached-consumer
    // cohort filtering depends on the binding.
    let default_snapshot =
        build_snapshot_from_cut(inner, &inner.default_consumer.scope, &registry_cut);
    if !inner.default_consumer.is_closed() {
        let snapshot = default_snapshot;
        if inner.default_consumer.enqueue_snapshot(snapshot) {
            inner.replacement_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    // Non-default consumers receive one whole in-scope cohort. Every
    // replacement snapshot is derived from the same immutable registry cut.
    let consumers = inner
        .consumers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for consumer in consumers.by_id.values() {
        if consumer.is_closed() {
            continue;
        }
        let replacement = build_snapshot_from_cut(inner, &consumer.scope, &registry_cut);
        consumer.enqueue_cohort(&changes, cursor, replacement, |change| {
            inner.facade.change_in_scope(change, &consumer.scope)
        });
    }
}

/// Invalidate every consumer: enqueue `Invalidated` + a fresh snapshot. The
/// registry cursor is NOT advanced — only the registry advances it.
fn invalidate_all(inner: &HostInner) {
    invalidate_matching(inner, |_| true);
}

fn invalidate_matching(inner: &HostInner, includes: impl Fn(&Scope) -> bool) {
    let _publish = inner.publish.lock().unwrap_or_else(PoisonError::into_inner);
    if inner.closed.load(Ordering::SeqCst) {
        return;
    }
    let registry_cut = inner.registry.published_request_projection();
    invalidate_matching_from_cut(inner, &registry_cut, includes);
}

fn invalidate_all_from_cut(inner: &HostInner, registry_cut: &RegistrySnapshot) {
    invalidate_matching_from_cut(inner, registry_cut, |_| true);
}

/// Fan out invalidation snapshots derived from one registry cut. The caller
/// must hold `publish` and must already have checked the host lifecycle.
fn invalidate_matching_from_cut(
    inner: &HostInner,
    registry_cut: &RegistrySnapshot,
    includes: impl Fn(&Scope) -> bool,
) {
    if !inner.default_consumer.is_closed() && includes(&inner.default_consumer.scope) {
        let snapshot = build_snapshot_from_cut(inner, &inner.default_consumer.scope, registry_cut);
        // The DEFAULT consumer uses the SAME Invalidated + replacement Snapshot
        // semantics as attached consumers (not a bare Snapshot).
        inner.default_consumer.enqueue_invalidation(snapshot);
        inner.replacement_count.fetch_add(1, Ordering::Relaxed);
    }

    let consumers = inner
        .consumers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for consumer in consumers.by_id.values() {
        if consumer.is_closed() || !includes(&consumer.scope) {
            continue;
        }
        let snapshot = build_snapshot_from_cut(inner, &consumer.scope, registry_cut);
        consumer.enqueue_invalidation(snapshot);
    }
}

/// Deliver the terminal close projection to every consumer and mark each closed.
fn deliver_close(inner: &HostInner) {
    let _publish = inner.publish.lock().unwrap_or_else(PoisonError::into_inner);
    if inner.closed.swap(true, Ordering::SeqCst) {
        return;
    }
    inner.facade.close_collaboration();
    let registry_cut = inner.registry.published_request_projection();

    if !inner.default_consumer.is_closed() {
        let snapshot = build_snapshot_from_cut(inner, &inner.default_consumer.scope, &registry_cut);
        inner.default_consumer.enqueue_snapshot(snapshot);
        inner.default_consumer.mark_closed();
    }

    let consumers = inner
        .consumers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for consumer in consumers.by_id.values() {
        if consumer.is_closed() {
            continue;
        }
        let snapshot = build_snapshot_from_cut(inner, &consumer.scope, &registry_cut);
        consumer.enqueue_snapshot(snapshot);
        consumer.mark_closed();
    }
}

/// Default delivery applier: drains the default consumer's queue and APPLIES
/// each snapshot into `applied` (run-loop-readable state). `Change` is
/// meaningless for a snapshot-only consumer and ignored; `Invalidated` clears
/// the applied snapshot until its replacement arrives.
async fn applier_worker(
    default: Arc<ConsumerState>,
    inner: Weak<HostInner>,
    cancel: CancellationToken,
) {
    loop {
        // Diagnostic hold: pause delivery if the Delivery plane is held.
        if wait_diagnostic_hold(&inner, DiagnosticPlane::Delivery, &cancel).await {
            continue;
        }
        if let Some(event) = default.try_pop() {
            let Some(inner) = inner.upgrade() else { return };
            match event {
                ProjectionEvent::Snapshot(snapshot) => {
                    #[cfg(test)]
                    if inner.applier_test_gate.hold.load(Ordering::SeqCst) {
                        inner.applier_test_gate.entered.notify_waiters();
                        let released = inner.applier_test_gate.release.notified();
                        tokio::pin!(released);
                        while inner.applier_test_gate.hold.load(Ordering::SeqCst) {
                            released.as_mut().await;
                        }
                    }
                    {
                        let mut applied =
                            inner.applied.lock().unwrap_or_else(PoisonError::into_inner);
                        applied.snapshot = Some(snapshot.clone());
                        // Replacement receipt (observational only):
                        // write under the SAME lock as the snapshot install
                        // so a status reader cannot pair an old cursor /
                        // old tool-id set with the freshly applied snapshot
                        // (Ruling16: no two-cut pairing). Only counts
                        // Snapshots that follow a consumed Invalidated; a
                        // plain initial-mount Snapshot or a direct apply
                        // without a preceding Invalidated MUST NOT bump the
                        // replacement counter.
                        if applied.awaiting_replacement {
                            applied.applied_replacement_count += 1;
                            applied.last_replacement_registry_cursor =
                                Some(snapshot.registry_cursor);
                            applied.last_replacement_tool_ids =
                                snapshot.entries.keys().cloned().collect();
                            applied.awaiting_replacement = false;
                        }
                        if snapshot.registry_closed {
                            applied.closed = true;
                        }
                    }
                    inner.readiness.notify_waiters();
                }
                ProjectionEvent::Invalidated => {
                    // Fail closed: clear the applied snapshot so a stale lease
                    // is never served between invalidation and its replacement
                    // Snapshot.
                    {
                        let mut applied =
                            inner.applied.lock().unwrap_or_else(PoisonError::into_inner);
                        applied.snapshot = None;
                        // Observational receipt under the SAME lock cut as
                        // the snapshot clear, so the bumped counter / set
                        // gate and the cleared snapshot are observed by a
                        // status reader as one cut. `awaiting_replacement`
                        // is internal — it does NOT leak through the wire;
                        // it just gates whether the next consumed Snapshot
                        // counts as a replacement.
                        applied.applied_invalidation_count += 1;
                        applied.awaiting_replacement = true;
                    }
                    inner.readiness.notify_waiters();
                }
                ProjectionEvent::Change(_) => {}
            }
            continue;
        }
        let Some(inner) = inner.upgrade() else { return };
        if default.is_closed() {
            let mut applied = inner.applied.lock().unwrap_or_else(PoisonError::into_inner);
            applied.closed = true;
            inner.readiness.notify_waiters();
            return;
        }
        drop(inner);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = default.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{with_call_identity, CallIdentity};
    use crate::capability::backend::TOOL_NAMESPACE;
    use crate::capability::descriptor::{
        CapabilityDescriptor, CapabilityId, CapabilityKind, CapabilityRevision,
    };
    use crate::capability::facade::{Reference, ResolveError, Zahir};
    use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
    use crate::capability::special::CapabilityHandlerRegistry;
    use crate::capability::tool_adapters::{
        register_canonical_adapters, register_canonical_adapters_with_tools,
    };
    use crate::session::events::{ToolOutput, TurnId};
    use crate::sync_primitives::AtomicUsize;
    use crate::tools::adapters::McpRegistryTool;
    use crate::tools::descriptor::{
        ReplayPolicy, ToolCapabilityDescriptor, ToolKind, SCHEMA_VERSION,
    };
    use crate::tools::handlers::ToolHandler;
    use crate::tools::runtime::LoopToolRegistry;
    use crate::tools::scoped::ScopedToolService;
    use crate::tools::service::{
        ToolDefinition, ToolDefinitionMetadata, ToolError, ToolService, ToolSource,
    };
    use async_trait::async_trait;
    use serde_json::Value;

    fn special_descriptors(facade: &ZahirFacade) -> Vec<CapabilityDescriptor> {
        let mut descriptors = facade
            .describe(Scope::default())
            .capabilities
            .into_iter()
            .filter(|descriptor| {
                matches!(
                    descriptor.kind,
                    CapabilityKind::Terminal | CapabilityKind::Ui
                )
            })
            .collect::<Vec<_>>();
        descriptors.sort_by(|left, right| {
            (left.id.namespace.as_str(), left.id.name.as_str())
                .cmp(&(right.id.namespace.as_str(), right.id.name.as_str()))
        });
        descriptors
    }

    fn sort_specials(mut descriptors: Vec<CapabilityDescriptor>) -> Vec<CapabilityDescriptor> {
        descriptors.sort_by(|left, right| {
            (left.id.namespace.as_str(), left.id.name.as_str())
                .cmp(&(right.id.namespace.as_str(), right.id.name.as_str()))
        });
        descriptors
    }

    #[tokio::test]
    async fn gateway_modes_follow_the_mounted_registry_and_its_shutdown() {
        use crate::config::types::policies::SessionMode::{Chat, Code, Design};
        let host =
            ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
        host.mount_gateway_resources().unwrap();
        let design = crate::capability::descriptor::CapabilityId {
            namespace: "aleph/modes".into(),
            name: "design".into(),
        };
        assert!(host.specials().unregister(&design).unwrap());
        assert!(!host.modes().installed_modes().contains(&Design));
        host.modes()
            .install_mode(Design, "Visual proposals")
            .unwrap();
        assert!(host.specials().capture(&design).is_some());
        host.modes().remove_mode(Chat).unwrap();
        assert!(host.modes().installed_modes().contains(&Code));
        host.clone().close_and_await().await;
        assert!(host.modes().installed_modes().is_empty());
        assert!(host.modes().install_mode(Chat, "Conversation").is_err());
    }

    #[tokio::test]
    async fn special_withdrawal_rebuilds_existing_host_projection() {
        let tools = ToolHandlerRegistry::new();
        let specials = CapabilityHandlerRegistry::new();
        let ids = register_canonical_adapters(&specials).expect("canonical special adapters");
        let tree = Arc::new(OwnershipTree::new());
        for id in &ids {
            tree.register(
                id.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                VisibilityScope::default(),
            )
            .expect("special owner binding");
        }
        let facade =
            ZahirFacade::new_with_specials(tools.clone(), Arc::clone(&tree), specials.clone());
        let host =
            ProjectionHost::mount_sources(tools, tree, facade, DEFAULT_PENDING_CAPACITY, false);
        let mut consumer = host.attach(Scope::default());
        let initial = match recv_bounded(&mut consumer).await {
            ProjectionEvent::Snapshot(snapshot) => snapshot,
            other => panic!("expected initial snapshot, got {other:?}"),
        };
        assert!(initial
            .specials
            .iter()
            .any(|descriptor| descriptor.id.name == "terminal_capability"));
        let initial_cursor = initial.registry_cursor;
        let facade = host.facade();
        assert_eq!(
            sort_specials(initial.specials.clone()),
            special_descriptors(&facade),
            "HostSnapshot specials must equal the complete facade descriptor cut"
        );

        let terminal_id = CapabilityId {
            namespace: "aleph/tools".into(),
            name: "terminal_capability".into(),
        };
        specials.unregister(&terminal_id).expect("withdraw special");
        assert!(matches!(
            recv_bounded(&mut consumer).await,
            ProjectionEvent::Invalidated
        ));
        let replacement = match recv_bounded(&mut consumer).await {
            ProjectionEvent::Snapshot(snapshot) => snapshot,
            other => panic!("expected replacement snapshot, got {other:?}"),
        };
        assert!(!replacement
            .specials
            .iter()
            .any(|descriptor| descriptor.id == terminal_id));
        assert_eq!(replacement.registry_cursor, initial_cursor);
        assert_eq!(
            sort_specials(replacement.specials.clone()),
            special_descriptors(&facade),
            "replacement HostSnapshot must equal the complete facade descriptor cut"
        );
        assert!(!facade
            .describe(Scope::default())
            .capabilities
            .iter()
            .any(|descriptor| descriptor.id == terminal_id));
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn tool_updates_reach_runtime_projection_when_special_revision_leads() {
        let tools = ToolHandlerRegistry::new();
        tools
            .register(desc_labeled("a", "v1"), fake_labeled("a", "v1"))
            .unwrap();
        let tool_revision = tools.revision();
        let specials = CapabilityHandlerRegistry::new();
        for id in register_canonical_adapters(&specials).expect("canonical special adapters") {
            assert!(specials.unregister(&id).expect("withdraw special"));
        }
        let ids = register_canonical_adapters(&specials).expect("restore special adapters");
        assert!(specials.revision() > tool_revision + 2);
        let tree = Arc::new(OwnershipTree::new());
        for id in ids {
            tree.register(
                id,
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                VisibilityScope::default(),
            )
            .expect("special owner binding");
        }
        let facade = ZahirFacade::new_with_specials(tools.clone(), Arc::clone(&tree), specials);
        let host = ProjectionHost::mount_sources(
            tools.clone(),
            tree,
            facade,
            DEFAULT_PENDING_CAPACITY,
            false,
        );
        let mut consumer = host.attach(Scope::default());
        assert!(matches!(
            recv_bounded(&mut consumer).await,
            ProjectionEvent::Snapshot(_)
        ));
        let initial = await_snapshot_where(&host, |_| true).await;
        assert!(!initial.specials.is_empty());
        assert_eq!(initial.entries["a"].descriptor.description, "v1");

        tools
            .replace(desc_labeled("a", "v2"), fake_labeled("a", "v2"))
            .expect("replace tool");
        assert!(matches!(
            recv_bounded(&mut consumer).await,
            ProjectionEvent::Change(CapabilityChange::Replaced { id, revision })
                if id == tool_id("a") && revision == CapabilityRevision(tool_revision + 1)
        ));
        let replaced = await_snapshot_where(&host, |snapshot| {
            snapshot.registry_cursor == Cursor(tool_revision + 1)
        })
        .await;
        assert_eq!(replaced.entries["a"].descriptor.description, "v2");
        assert_eq!(replaced.entries["a"].handler.definition().description, "v2");

        assert!(tools.unregister("a").is_some());
        assert!(matches!(
            recv_bounded(&mut consumer).await,
            ProjectionEvent::Change(CapabilityChange::Unregistered { id, revision })
                if id == tool_id("a") && revision == CapabilityRevision(tool_revision + 2)
        ));
        let removed = await_snapshot_where(&host, |snapshot| {
            snapshot.registry_cursor == Cursor(tool_revision + 2)
        })
        .await;
        assert!(!removed.entries.contains_key("a"));
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn failed_host_registration_preserves_replacement_bundle() {
        let tools = ToolHandlerRegistry::new();
        let specials = CapabilityHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let terminal_id = CapabilityId {
            namespace: "aleph/tools".into(),
            name: "terminal_capability".into(),
        };
        let ui_id = CapabilityId {
            namespace: "aleph/tools".into(),
            name: "ui_capability".into(),
        };
        tree.exhaust_generation_for_test();
        let facade =
            ZahirFacade::new_with_specials(tools.clone(), Arc::clone(&tree), specials.clone());
        let host = ProjectionHost::mount_sources(
            tools.clone(),
            Arc::clone(&tree),
            facade,
            DEFAULT_PENDING_CAPACITY,
            false,
        );

        let replacement_specials = specials.clone();
        let replacement_tools = tools.clone();
        let replacement_terminal_id = terminal_id.clone();
        let replacement_ui_id = ui_id.clone();
        set_registration_rollback_hook(Arc::new(move || {
            let _ = replacement_specials.unregister(&replacement_terminal_id);
            let _ = replacement_specials.unregister(&replacement_ui_id);
            let _ = replacement_tools.unregister("terminal_capability");
            let _ = replacement_tools.unregister("ui_capability");
            register_canonical_adapters_with_tools(&replacement_specials, Some(&replacement_tools))
                .expect("replacement publication");
        }));

        let error = host
            .register_special_tool_adapters(&tools)
            .expect_err("incumbent batch must fail after publication");
        assert!(error.contains("ownership registration failed"));
        assert!(specials.capture(&terminal_id).is_some());
        assert!(specials.capture(&ui_id).is_some());
        assert!(tools.descriptor("terminal_capability").is_some());
        assert!(tools.descriptor("ui_capability").is_some());
        assert!(tree
            .generation(&terminal_id, &VisibilityScope::default())
            .is_none());
        assert!(tree
            .generation(&ui_id, &VisibilityScope::default())
            .is_none());
        host.close_and_await().await;
    }

    struct FakeHandler {
        name: String,
        description: String,
        source: ToolSource,
        idempotent: bool,
    }

    struct BlockingHandler {
        name: String,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ToolHandler for BlockingHandler {
        async fn invoke(&self, _input: Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ToolOutput {
                value: serde_json::json!({ "tool": self.name }),
                metadata: Default::default(),
            })
        }

        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.name.clone(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                source: ToolSource::Builtin,
                metadata: ToolDefinitionMetadata::default(),
            }
        }
    }

    enum ProjectionCallError {
        Resolve(ResolveError),
        Validate(ResolveError),
        Dispatch(ToolError),
    }

    impl std::fmt::Debug for ProjectionCallError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Resolve(e) => f.debug_tuple("Resolve").field(e).finish(),
                Self::Validate(e) => f.debug_tuple("Validate").field(e).finish(),
                Self::Dispatch(e) => f.debug_tuple("Dispatch").field(e).finish(),
            }
        }
    }

    async fn invoke_projection_entry(
        facade: Arc<ZahirFacade>,
        canonical_registry: Arc<ToolHandlerRegistry>,
        entry: RegistryEntry,
        call_id: &str,
    ) -> Result<ToolOutput, ProjectionCallError> {
        let reference = Reference {
            id: tool_id(&entry.descriptor.name),
            visibility: VisibilityScope::default(),
        };
        let lease = facade
            .resolve(reference)
            .map_err(ProjectionCallError::Resolve)?;
        facade
            .validate_lease(&lease)
            .map_err(ProjectionCallError::Validate)?;

        let mut projection = LoopToolRegistry::new();
        projection.bind_canonical_registry(canonical_registry, Arc::new(|_| true));
        assert!(projection.bind_canonical_facade(Arc::clone(&facade)));
        let descriptor = entry.descriptor.clone();
        projection.register(Box::new(McpRegistryTool::from_registry_entry(
            entry.handler,
            &descriptor,
        )));
        let service = ScopedToolService::new(Arc::new(projection), Default::default())
            .with_structured_rpc_transport();
        with_call_identity(
            Some(CallIdentity {
                turn_id: TurnId::nil(),
                call_id: call_id.to_string(),
            }),
            service.execute(&descriptor.name, serde_json::json!({})),
        )
        .await
        .map_err(ProjectionCallError::Dispatch)
    }

    #[async_trait]
    impl ToolHandler for FakeHandler {
        async fn invoke(&self, _input: Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                value: serde_json::json!({ "tool": self.name }),
                metadata: Default::default(),
            })
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.name.clone(),
                description: self.description.clone(),
                input_schema: serde_json::json!({}),
                source: self.source.clone(),
                metadata: ToolDefinitionMetadata {
                    idempotent: self.idempotent,
                    ..Default::default()
                },
            }
        }
    }

    fn fake(name: &str) -> Arc<dyn ToolHandler> {
        fake_labeled(name, "")
    }

    /// A handler whose `description` (part of its `definition`) distinguishes
    /// one generation from another, so a test can prove handler + descriptor
    /// are frozen at ONE registry revision.
    fn fake_labeled(name: &str, description: &str) -> Arc<dyn ToolHandler> {
        Arc::new(FakeHandler {
            name: name.into(),
            description: description.into(),
            source: ToolSource::Builtin,
            idempotent: false,
        })
    }

    fn desc(name: &str) -> ToolCapabilityDescriptor {
        desc_labeled(name, "")
    }

    fn desc_labeled(name: &str, description: &str) -> ToolCapabilityDescriptor {
        ToolCapabilityDescriptor {
            name: name.into(),
            kind: ToolKind::Tool,
            schema_version: SCHEMA_VERSION,
            description: description.into(),
            input_schema: serde_json::json!({}),
            source: ToolSource::Builtin,
            replay_policy: ReplayPolicy::Unsafe,
            requires_confirmation: false,
            idempotent: false,
            concurrent_safe: false,
            max_duration_ms: None,
            revision: 0,
            services: Vec::new(),
            implementation_contract: None,
        }
    }

    fn tool_id(name: &str) -> CapabilityId {
        CapabilityId {
            namespace: TOOL_NAMESPACE.to_string(),
            name: name.to_string(),
        }
    }

    /// Deterministic single-event receive with a hard bound (no sleeps).
    async fn recv_bounded(handle: &mut ProjectionHandle) -> ProjectionEvent {
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.recv())
            .await
            .expect("timed out waiting for a projection event")
            .expect("stream closed unexpectedly")
    }

    /// Deterministically await until `current_snapshot()` satisfies `pred`,
    /// registering the private readiness `Notified` (re-checking the predicate
    /// after registration) — no sleep and no yield-based ordering guess.
    async fn await_snapshot_where(
        host: &ProjectionHost,
        pred: impl Fn(&HostSnapshot) -> bool,
    ) -> HostSnapshot {
        loop {
            if let Some(snap) = host.current_snapshot() {
                if pred(&snap) {
                    return snap;
                }
            }
            let ready = host.inner.readiness.notified();
            tokio::pin!(ready);
            if let Some(snap) = host.current_snapshot() {
                if pred(&snap) {
                    return snap;
                }
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), &mut ready)
                .await
                .expect("applier made no progress toward the awaited snapshot");
        }
    }

    /// RED (Ruling16): mount must NOT seed the publisher's own snapshot as
    /// already-applied. Before the default applier has run, `current_snapshot()`
    /// is `None` (fail-closed), never the initial snapshot masquerading as
    /// delivered state.
    #[tokio::test]
    async fn default_mount_does_not_fabricate_applied_snapshot() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        // No await has happened, so the default applier cannot have run yet.
        assert!(
            host.current_snapshot().is_none(),
            "mount must not present the publisher's own snapshot as delivered"
        );
    }

    /// RED (default replacement): the DEFAULT consumer must receive the same
    /// `Invalidated` + replacement `Snapshot` pair as attached consumers on
    /// invalidation — never a bare `Snapshot`.
    #[tokio::test]
    async fn default_invalidation_enqueues_invalidated_pair() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        // invalidate_all runs synchronously (no await), so the spawned applier
        // task has not polled and cannot drain the default queue.
        invalidate_all(&host.inner);

        let q = host
            .inner
            .default_consumer
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // After mount the queue held [Snapshot(initial)]; invalidate_all must
        // have appended the mandated Invalidated + replacement Snapshot pair.
        assert_eq!(
            q.items.len(),
            3,
            "default queue must be [initial Snapshot, Invalidated, replacement Snapshot]"
        );
        assert!(
            matches!(q.items[1], ProjectionEvent::Invalidated),
            "Invalidated must precede the replacement Snapshot"
        );
        assert!(
            matches!(q.items[2], ProjectionEvent::Snapshot(_)),
            "replacement Snapshot must follow Invalidated"
        );
    }

    /// RED (round2): ordinary default-consumer overflow on a registry change
    /// must atomically replace the stale pending backlog with `Invalidated` +
    /// a fresh replacement `Snapshot` (the SAME all-consumer invalidation
    /// contract `invalidate_all` already uses), never a bare `Snapshot` that
    /// silently drops the gap. Drives the REAL fan-out (`process_registry_publication`)
    /// with no await, so on the current-thread runtime neither the source
    /// worker nor the default applier has polled; 64 registrations fill the
    /// default queue past its 64-slot bound (all under the 256-slot broadcast
    /// ring, so no lag confound). Then the REAL applier drains and applies the
    /// replacement (no direct applied assignment).
    #[tokio::test]
    async fn default_overflow_replaces_backlog_with_invalidated_pair() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("base"), fake("base")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let mut primary_rx = reg.subscribe_publications();
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        // Synchronous batch: register 64 tools and drive the real primary
        // publication fan-out directly. No await => the default applier has
        // not drained yet, so
        // the queue accumulates exactly one snapshot per registration.
        for i in 0..64 {
            let name = format!("t{i}");
            let description = format!("v{i}");
            reg.register(
                desc_labeled(&name, &description),
                fake_labeled(&name, &description),
            )
            .unwrap();
            let publication = primary_rx.try_recv().expect("primary publication");
            process_registry_publication(&host.inner, publication);
        }

        // The default queue must now hold EXACTLY the mandated pair: the stale
        // pending backlog was atomically cleared, then `Invalidated` + the
        // fresh replacement `Snapshot` (not a bare `Snapshot`).
        let replacement = {
            let q = host
                .inner
                .default_consumer
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(
                q.items.len(),
                2,
                "overflow must clear the stale backlog and enqueue Invalidated + Snapshot"
            );
            assert!(
                matches!(q.items[0], ProjectionEvent::Invalidated),
                "overflow must lead with Invalidated"
            );
            match &q.items[1] {
                ProjectionEvent::Snapshot(s) => s.clone(),
                other => panic!("expected replacement snapshot, got {other:?}"),
            }
        };

        // The replacement reflects the CURRENT registry state: base + t0..t63
        // (65 entries) at the current cursor 65, with the just-registered t63
        // handler + descriptor frozen at ONE registry revision.
        assert_eq!(replacement.entries.len(), 65);
        assert_eq!(replacement.registry_cursor, Cursor(65));
        let entry = replacement.entries.get("t63").expect("t63 must be present");
        assert_eq!(
            entry.handler.definition().description,
            "v63",
            "current replacement handler"
        );
        assert_eq!(
            entry.descriptor.description, "v63",
            "current replacement descriptor"
        );
        assert_eq!(
            entry.descriptor.revision, 65,
            "current replacement revision"
        );

        // Let the REAL applier drain and apply the replacement (no direct
        // applied assignment). The source worker's re-processing of the 64
        // broadcasts also lands on the same final registry state (65 @
        // Cursor 65), so the final applied payload is deterministic.
        let applied = await_snapshot_where(&host, |s| s.entries.contains_key("t63")).await;
        assert_eq!(applied.entries.len(), 65);
        assert_eq!(applied.registry_cursor, Cursor(65));
        let entry = applied.entries.get("t63").expect("t63 must be applied");
        assert_eq!(
            entry.handler.definition().description,
            "v63",
            "applied handler"
        );
        assert_eq!(entry.descriptor.description, "v63", "applied descriptor");
    }

    #[tokio::test]
    async fn attached_queue_keeps_real_two_member_cohort_together() {
        let reg = ToolHandlerRegistry::new();
        let mut primary_rx = reg.subscribe_publications();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let handle = host.attach(Scope::default());
        let (_first, _second) = reg
            .register_pair_for_test(
                (desc("first"), fake("first")),
                (desc("second"), fake("second")),
            )
            .expect("real pair transaction");
        process_registry_publication(
            &host.inner,
            primary_rx.try_recv().expect("primary pair publication"),
        );

        let q = handle
            .consumer
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(q.items.len(), 3);
        assert!(matches!(q.items[0], ProjectionEvent::Snapshot(_)));
        assert!(matches!(q.items[1], ProjectionEvent::Change(_)));
        assert!(matches!(q.items[2], ProjectionEvent::Change(_)));
        assert_eq!(q.last_cursor, Cursor(1));
    }

    #[tokio::test]
    async fn full_cohort_overflow_replaces_backlog_without_partial_members() {
        let reg = ToolHandlerRegistry::new();
        let mut primary_rx = reg.subscribe_publications();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let handle = host.attach(Scope::default());

        for i in 0..(DEFAULT_PENDING_CAPACITY - 2) {
            let id = format!("fill_{i}");
            reg.register(desc(&id), fake(&id)).unwrap();
            process_registry_publication(
                &host.inner,
                primary_rx.try_recv().expect("primary fill publication"),
            );
        }
        {
            let q = handle
                .consumer
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(q.items.len(), DEFAULT_PENDING_CAPACITY - 1);
        }

        let (_first, _second) = reg
            .register_pair_for_test(
                (desc("first"), fake("first")),
                (desc("second"), fake("second")),
            )
            .expect("real pair transaction");
        process_registry_publication(
            &host.inner,
            primary_rx.try_recv().expect("primary pair publication"),
        );

        let q = handle
            .consumer
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(q.items.len(), 2);
        assert!(matches!(q.items[0], ProjectionEvent::Invalidated));
        let ProjectionEvent::Snapshot(snapshot) = &q.items[1] else {
            panic!("overflow must end with one replacement snapshot")
        };
        assert_eq!(
            snapshot.registry_cursor,
            Cursor((DEFAULT_PENDING_CAPACITY - 1) as u64)
        );
        assert_eq!(snapshot.entries.len(), DEFAULT_PENDING_CAPACITY);
        assert!(snapshot.entries.contains_key("first"));
        assert!(snapshot.entries.contains_key("second"));
        assert!(q
            .items
            .iter()
            .all(|event| !matches!(event, ProjectionEvent::Change(_))));
    }

    #[tokio::test]
    async fn overtaken_publication_resyncs_from_truthful_latest_cut() {
        let reg = ToolHandlerRegistry::new();
        let mut primary_rx = reg.subscribe_publications();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        reg.register(desc("first"), fake("first")).unwrap();
        reg.register(desc("second"), fake("second")).unwrap();
        let first_publication = primary_rx.try_recv().expect("first publication");
        let _second_publication = primary_rx.try_recv().expect("second publication");
        process_registry_publication(&host.inner, first_publication.clone());
        // Replaying the already-reflected historical publication must not
        // trigger another invalidation storm.
        process_registry_publication(&host.inner, first_publication);

        let q = host
            .inner
            .default_consumer
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(q.items.len(), 3);
        assert!(matches!(q.items[1], ProjectionEvent::Invalidated));
        let ProjectionEvent::Snapshot(snapshot) = &q.items[2] else {
            panic!("overtaken publication must end with a snapshot")
        };
        assert_eq!(snapshot.registry_cursor, Cursor(2));
        assert_eq!(snapshot.entries.len(), 2);
    }

    #[tokio::test]
    async fn mounted_channel_service_resolves_until_host_close() {
        use crate::capability::descriptor::{CapabilityId, CapabilityKind};
        use crate::capability::facade::{Reference, Zahir};

        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        let facade = host.facade();
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let id = CapabilityId {
            namespace: "aleph/gateway".into(),
            name: "channels".into(),
        };
        let reference = Reference {
            id: id.clone(),
            visibility: Default::default(),
        };
        let scope = Scope {
            kind: Some(CapabilityKind::Resource),
            namespace: Some(id.namespace.clone()),
            ..Scope::default()
        };
        let discover = |scope: Scope| {
            facade
                .describe(scope)
                .capabilities
                .into_iter()
                .filter(|row| row.id == id)
                .collect::<Vec<_>>()
        };
        assert!(facade.resolve(reference.clone()).is_err());
        host.mount_channels(channels.clone()).await.unwrap();
        let initial = discover(scope.clone());
        assert_eq!(initial.len(), 1);
        assert!(host.mount_channels(channels.clone()).await.is_err());
        let lease = facade.resolve(reference.clone()).unwrap();
        facade.validate_lease(&lease).unwrap();
        assert!(discover(Scope {
            namespace: Some("aleph/gateway/channels".into()),
            ..scope.clone()
        })
        .is_empty());
        assert!(discover(Scope {
            kind: Some(CapabilityKind::Tool),
            ..scope.clone()
        })
        .is_empty());

        let scoped_visibility = crate::capability::ownership::VisibilityScope {
            principal: Some("other".into()),
            ..Default::default()
        };
        assert!(discover(Scope {
            visibility: scoped_visibility.clone(),
            ..scope.clone()
        })
        .is_empty());
        assert!(facade
            .resolve(Reference {
                id: id.clone(),
                visibility: scoped_visibility,
            })
            .is_err());

        let cold_id = crate::gateway::channel::ChannelId::new("cold");
        let (registered, ()) = tokio::join!(
            channels.register_webhook(&cold_id, serde_json::json!({}), false),
            async {
                for _ in 0..3 {
                    assert_eq!(initial, discover(scope.clone()));
                    tokio::task::yield_now().await;
                }
            }
        );
        registered.unwrap();
        assert_eq!(initial, discover(scope.clone()));
        facade.validate_lease(&lease).unwrap();
        host.clone().close_and_await().await;
        assert!(host.mount_channels(channels.clone()).await.is_err());
        assert!(discover(scope.clone()).is_empty());
        assert!(facade.resolve(reference.clone()).is_err());
        assert!(facade.validate_lease(&lease).is_err());

        let reopened = ProjectionHost::mount(ToolHandlerRegistry::new(), tree);
        reopened.mount_channels(channels).await.unwrap();
        let replacement_facade = reopened.facade();
        let replacement = replacement_facade.resolve(reference).unwrap();
        replacement_facade.validate_lease(&replacement).unwrap();
        assert!(replacement_facade.validate_lease(&lease).is_err());
        assert!(discover(scope).is_empty());
        reopened.close_and_await().await;
    }

    #[tokio::test]
    async fn only_sandbox_descriptions_carry_registration_tokens() {
        use crate::capability::owned_resource::ResourceAudience;
        use crate::sandbox::provider::{capability_id, SandboxProvider};

        let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
        host.mount_gateway_resources().unwrap();
        let facade = host.facade();
        facade.mount_sandbox(SandboxProvider::new(Default::default()));
        let rows = facade.describe_owned_resources(&Scope::default(), ResourceAudience::Operator);
        assert!(rows.len() > 1);
        assert!(rows.iter().any(|row| row.descriptor.id == capability_id()));
        for row in rows {
            assert!(std::mem::size_of_val(&row.token) <= std::mem::size_of::<usize>());
            if row.descriptor.id == capability_id() {
                assert_eq!(row.token.unwrap().capability(), &row.descriptor.id);
            } else {
                assert!(row.token.is_none());
            }
        }
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn plan_discovery() {
        use crate::capability::owned_resource::ResourceAudience;
        let host =
            ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
        host.mount_gateway_resources().unwrap();
        let scope = Scope {
            namespace: Some("aleph/chat".into()),
            ..Default::default()
        };
        for audience in [ResourceAudience::Member, ResourceAudience::Operator] {
            let rows = host.describe_owned_resources(&scope, audience).await;
            let offset = usize::from(cfg!(unix));
            assert_eq!(rows.len(), 4 + offset);
            #[cfg(unix)]
            {
                assert_eq!(rows[1].descriptor.id.name, "recovery");
                assert_eq!(rows[1].contract.schema["scope"], "connected_owner");
                assert_eq!(rows[1].contract.schema["confirm"], "agent.rescue.create");
            }
            let research = &rows[1 + offset];
            assert_eq!(research.descriptor.id.name, "research");
            assert_eq!(research.contract.schema["topic"], "research.changed");
            assert_eq!(research.contract.schema["write_scope"], "connected_owner");
            assert_eq!(
                research.contract.schema["contribute"],
                "research_contribute"
            );
            assert_eq!(rows[2 + offset].descriptor.id.name, "workbench");
            assert_eq!(rows[3 + offset].descriptor.id.name, "thinking");
            let row = &rows[0];
            assert_eq!(row.descriptor.id.name, "plan");
            assert_eq!(
                row.contract.schema["topic"],
                aleph_protocol::plan::PLAN_CHANGED_TOPIC
            );
            assert_eq!(row.contract.schema["write_scope"], "authorized_run");
            assert_eq!(
                row.descriptor.schema.fingerprint,
                crate::capability::owned_resource::canonical_schema_fingerprint(
                    &row.contract.schema
                )
            );
        }
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn lagging_channel_projection_omits_missing_and_recreated_instances() {
        use crate::capability::owned_resource::ResourceAudience;
        use crate::gateway::channel::ChannelId;
        let tree = Arc::new(OwnershipTree::new());
        let registry = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let id = ChannelId::new("lagged-webhook");
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree);
        let scope = Scope {
            namespace: Some(channel_capability::CHANNEL_INSTANCE_NAMESPACE.into()),
            ..Default::default()
        };
        let read = || host.describe_owned_resources(&scope, ResourceAudience::Operator);
        let mut changes = registry.subscribe_channel_instances();
        registry
            .register_webhook(&id, serde_json::json!({}), false)
            .await
            .unwrap();
        let mut mounted = MountedChannels {
            mount: uuid::Uuid::nil(),
            registry: registry.clone(),
            supported_types: channel_capability::supported_types(),
            bindings: HashMap::new(),
        };
        mounted
            .publish_instances(
                &host.facade(),
                &host.inner.tree,
                registry.channel_instance_snapshot().await,
            )
            .unwrap();
        *host.inner.channels.lock().unwrap() = Some(mounted);
        let facade = host.facade();
        let platform = facade
            .resolve(Reference {
                id: CapabilityId {
                    namespace: channel_capability::CHANNEL_TYPE_NAMESPACE.into(),
                    name: "webhook".into(),
                },
                visibility: Default::default(),
            })
            .unwrap();
        changes.borrow_and_update();
        assert_eq!(read().await.len(), 1);
        registry.unregister_bound_channel(&id).await.unwrap();
        assert!(read().await.is_empty());
        registry
            .register_webhook(&id, serde_json::json!({}), false)
            .await
            .unwrap();
        assert!(changes.has_changed().unwrap());
        assert!(read().await.is_empty());
        let current = registry.channel_instance_snapshot().await;
        host.inner
            .channels
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .publish_instances(&host.facade(), &host.inner.tree, current)
            .unwrap();
        assert_eq!(read().await.len(), 1);
        facade.validate_lease(&platform).unwrap();
        host.close_and_await().await;
        assert!(facade.validate_lease(&platform).is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn channel_group_projects_each_instance_and_retires_only_the_removed_binding() {
        use crate::gateway::channel::ChannelId;

        let tree = Arc::new(OwnershipTree::new());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let first = ChannelId::new("webhook-one");
        let second = ChannelId::new("webhook-two");
        for channel in [&first, &second] {
            channels
                .register_webhook(channel, serde_json::json!({}), false)
                .await
                .unwrap();
        }
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        host.mount_channels(channels.clone()).await.unwrap();
        let facade = host.facade();
        let scope = Scope {
            namespace: Some(channel_capability::CHANNEL_INSTANCE_NAMESPACE.into()),
            ..Scope::default()
        };
        let reference = |channel| Reference {
            id: channel_capability::instance_id(channel),
            visibility: Default::default(),
        };
        let first_ref = reference(&first);
        let first_lease = facade.resolve(first_ref.clone()).unwrap();
        let second_lease = facade.resolve(reference(&second)).unwrap();
        let aggregate_lease = facade
            .resolve(Reference {
                id: channel_capability::channel_service_id(),
                visibility: Default::default(),
            })
            .unwrap();
        assert_eq!(facade.describe(scope.clone()).capabilities.len(), 2);
        assert_eq!(
            host.describe_owned_resources(
                &scope,
                crate::capability::owned_resource::ResourceAudience::Operator
            )
            .await
            .len(),
            2
        );

        channels.unregister_bound_channel(&first).await.unwrap();
        // The source commit must fence the old entry before the worker runs.
        assert!(matches!(
            facade.resolve(first_ref.clone()),
            Err(ResolveError::StaleProvider)
        ));
        assert!(matches!(
            facade.validate_lease(&first_lease),
            Err(ResolveError::StaleProvider)
        ));
        facade.validate_lease(&second_lease).unwrap();
        facade.validate_lease(&aggregate_lease).unwrap();
        assert_eq!(facade.describe(scope.clone()).capabilities.len(), 1);

        tokio::time::timeout(Duration::from_secs(2), async {
            while tree
                .generation(&first_ref.id, &first_ref.visibility)
                .is_some()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        host.close_and_await().await;
        assert!(facade.validate_lease(&second_lease).is_err());
        assert!(facade.describe(scope).capabilities.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn channel_declaration_replacement_and_fallback_expire_previous_leases() {
        use crate::gateway::channel::ChannelId;

        let tree = Arc::new(OwnershipTree::new());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let id = ChannelId::new("channel-fallback");
        let mut config = crate::Config::default();
        config.channels.insert(
            id.as_str().into(),
            serde_json::json!({ "type": "telegram" }),
        );
        channels.record_channel_instance_declarations(&config);
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree);
        host.mount_channels(channels.clone()).await.unwrap();
        let facade = host.facade();
        let reference = Reference {
            id: channel_capability::instance_id(&id),
            visibility: Default::default(),
        };
        let resolve_when_projected = || async {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Ok(lease) = facade.resolve(reference.clone()) {
                        break lease;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap()
        };
        let original = facade.resolve(reference.clone()).unwrap();

        config
            .channels
            .insert(id.as_str().into(), serde_json::json!({ "type": "webhook" }));
        channels.record_channel_instance_declarations(&config);
        assert!(facade.resolve(reference.clone()).is_err());
        assert!(facade.validate_lease(&original).is_err());
        let declaration = resolve_when_projected().await;

        channels
            .register_webhook(&id, serde_json::json!({}), false)
            .await
            .unwrap();
        assert!(facade.validate_lease(&declaration).is_err());
        let publication = resolve_when_projected().await;

        channels.unregister_bound_channel(&id).await.unwrap();
        assert!(facade.resolve(reference.clone()).is_err());
        assert!(facade.validate_lease(&publication).is_err());
        let fallback = resolve_when_projected().await;
        assert!(facade.validate_lease(&original).is_err());
        assert!(facade.validate_lease(&declaration).is_err());
        assert!(facade.validate_lease(&publication).is_err());
        facade.validate_lease(&fallback).unwrap();
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn channel_retained_revocation_during_publish_retries_without_another_signal() {
        use crate::capability::ownership::BEFORE_SOURCE_LOCK;
        use crate::gateway::channel::ChannelId;

        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        let registry = Arc::new(ChannelRegistry::new());
        let mut mounted = MountedChannels {
            mount: uuid::Uuid::nil(),
            registry: registry.clone(),
            supported_types: Vec::new(),
            bindings: HashMap::new(),
        };
        let mut config = crate::Config::default();
        let mut declare = |name: &str| {
            config
                .channels
                .insert(name.into(), serde_json::json!({ "type": "webhook" }));
            registry.record_channel_instance_declarations(&config);
            channel_capability::instance_id(&ChannelId::new(name))
        };
        let retained = declare("retained");
        mounted
            .publish_instances(
                &host.facade(),
                &tree,
                registry.channel_instance_snapshot().await,
            )
            .unwrap();
        let mut changes = registry.subscribe_channel_instances();
        let added = declare("added");
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        let rows = registry.channel_instance_snapshot().await;
        let authority = tree.clone();
        let revoke = retained.clone();
        BEFORE_SOURCE_LOCK.set(Some(Box::new(move || assert!(authority.revoke(&revoke)))));
        mounted
            .publish_instances(&host.facade(), &tree, rows)
            .unwrap();
        assert!(tree.is_revoked(&retained));
        assert!(!mounted.bindings.contains_key(&retained));
        assert!(tree
            .registration_generation(&mounted.bindings[&added].1)
            .is_some());
        assert!(!changes.has_changed().unwrap());
        host.close_and_await().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn revoked_channel_replacement_does_not_block_another_channels_fallback() {
        use crate::capability::ownership::BoundRevoke;
        use crate::gateway::channel::ChannelId;
        use crate::gateway::interfaces::webhook::{WebhookChannel, WebhookChannelConfig};

        let tree = Arc::new(OwnershipTree::new());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let revoked = ChannelId::new("revoked-channel");
        let fallback = ChannelId::new("fallback-channel");
        let mut config = crate::Config::default();
        for id in [&revoked, &fallback] {
            config
                .channels
                .insert(id.as_str().into(), serde_json::json!({ "type": "webhook" }));
        }
        channels.record_channel_instance_declarations(&config);
        let revoked_adapter = || {
            Box::new(WebhookChannel::new(
                revoked.as_str(),
                WebhookChannelConfig::default(),
            ))
        };
        channels.register(revoked_adapter()).await;
        channels
            .register_webhook(&fallback, serde_json::json!({}), false)
            .await
            .unwrap();
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        host.mount_channels(channels.clone()).await.unwrap();
        let facade = host.facade();
        let reference = |id| Reference {
            id: channel_capability::instance_id(id),
            visibility: Default::default(),
        };
        let revoked_ref = reference(&revoked);
        let fallback_ref = reference(&fallback);
        let revoked_lease = facade.resolve(revoked_ref.clone()).unwrap();
        let runtime_lease = facade.resolve(fallback_ref.clone()).unwrap();
        let revoked_generation = || async {
            channels
                .channel_instance_snapshot()
                .await
                .into_iter()
                .find(|row| row.id == revoked)
                .unwrap()
                .generation
        };
        let original_generation = revoked_generation().await;
        assert_eq!(
            facade.revoke_observed_bound(&revoked_ref.id),
            BoundRevoke::Revoked
        );
        assert!(facade.validate_lease(&revoked_lease).is_err());

        channels.register(revoked_adapter()).await;
        assert_ne!(revoked_generation().await, original_generation);
        channels.unregister_bound_channel(&fallback).await.unwrap();
        assert!(facade.validate_lease(&runtime_lease).is_err());
        let fallback_lease = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(lease) = facade.resolve(fallback_ref.clone()) {
                    break lease;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(tree.is_revoked(&revoked_ref.id));
        assert!(facade.resolve(revoked_ref).is_err());
        assert!(facade.validate_lease(&runtime_lease).is_err());
        facade.validate_lease(&fallback_lease).unwrap();
        let rows = host
            .describe_owned_resources(
                &Scope::default(),
                crate::capability::owned_resource::ResourceAudience::Operator,
            )
            .await;
        let instances: Vec<_> = rows.into_iter().filter_map(|row| row.status).collect();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].id, fallback);
        assert_eq!(instances[0].state.as_str(), "unavailable");
        assert!(matches!(
            instances[0].generation,
            ChannelInstanceGeneration::Declared(_)
        ));
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn attach_receives_initial_snapshot_then_post_subscribe_change() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        // Mutate AFTER attach has linearized (the initial snapshot is already
        // enqueued) but BEFORE the first recv — the initial snapshot must cut
        // BEFORE this mutation, and the mutation must still be delivered (no
        // hole).
        reg.register(desc("b"), fake("b")).unwrap();

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => {
                assert_eq!(snap.entries.len(), 1, "initial cut predates the mutation");
                assert!(snap.entries.contains_key("a"));
                assert!(
                    !snap.entries.contains_key("b"),
                    "mutation must not leak into the initial cut"
                );
                assert_eq!(snap.registry_cursor, Cursor(1));
            }
            other => panic!("expected initial snapshot, got {other:?}"),
        }

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Change(CapabilityChange::Registered { id, revision }) => {
                assert_eq!(id.name, "b");
                assert_eq!(revision, CapabilityRevision(2));
            }
            other => panic!("expected registered change, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn attach_snapshot_is_handler_descriptor_atomic() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc_labeled("a", "v1"), fake_labeled("a", "v1"))
            .unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        let mut h1 = host.attach(Scope::default());
        let snap1 = match recv_bounded(&mut h1).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected snapshot, got {other:?}"),
        };
        let e1 = snap1.entries.get("a").unwrap();
        assert_eq!(e1.descriptor.revision, 1);
        assert_eq!(
            e1.handler.definition().description,
            "v1",
            "original handler"
        );
        assert_eq!(e1.descriptor.description, "v1", "original descriptor");

        // Replace with a DISTINGUISHABLE handler+descriptor (same name "a").
        reg.replace(desc_labeled("a", "v2"), fake_labeled("a", "v2"))
            .unwrap();

        let mut h2 = host.attach(Scope::default());
        let snap2 = match recv_bounded(&mut h2).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected snapshot, got {other:?}"),
        };
        let e2 = snap2.entries.get("a").unwrap();
        assert_eq!(e2.descriptor.revision, 2);
        assert_eq!(
            e2.handler.definition().description,
            "v2",
            "replacement handler"
        );
        assert_eq!(e2.descriptor.description, "v2", "replacement descriptor");

        // Negative control: each snapshot freezes handler AND descriptor at ONE
        // generation. A mixed pair (v1 handler + rev 2 descriptor, or vice
        // versa) would fail these consistency assertions.
        assert_eq!(snap1.entries.get("a").unwrap().descriptor.revision, 1);
        assert_eq!(
            snap1
                .entries
                .get("a")
                .unwrap()
                .handler
                .definition()
                .description,
            "v1"
        );
        assert_eq!(snap1.entries.get("a").unwrap().descriptor.description, "v1");
        assert_eq!(snap2.entries.get("a").unwrap().descriptor.revision, 2);
        assert_eq!(
            snap2
                .entries
                .get("a")
                .unwrap()
                .handler
                .definition()
                .description,
            "v2"
        );
        assert_eq!(snap2.entries.get("a").unwrap().descriptor.description, "v2");
    }

    #[tokio::test]
    async fn stale_cursor_is_not_durable_recovery() {
        // A fresh host on an independent authority incarnation starts from that
        // incarnation's own revision — there is NO input-cursor API, so a stale
        // cursor can never be injected as a recovery seed.
        let reg_a = ToolHandlerRegistry::new();
        reg_a.register(desc("x"), fake("x")).unwrap();
        reg_a.register(desc("y"), fake("y")).unwrap(); // rev 2

        let tree = Arc::new(OwnershipTree::new());
        let host_a = ProjectionHost::mount(reg_a.clone(), Arc::clone(&tree));
        let mut h_a = host_a.attach(Scope::default());
        let snap_a = match recv_bounded(&mut h_a).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected snapshot, got {other:?}"),
        };
        assert_eq!(snap_a.registry_cursor, Cursor(2));

        // A completely independent registry (fresh incarnation) with one tool.
        let reg_b = ToolHandlerRegistry::new();
        reg_b.register(desc("x"), fake("x")).unwrap(); // its own rev 1
        let host_b = ProjectionHost::mount(reg_b.clone(), Arc::clone(&tree));
        let mut h_b = host_b.attach(Scope::default());
        let snap_b = match recv_bounded(&mut h_b).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected snapshot, got {other:?}"),
        };
        // The cursor derives from THIS authority, not from any persisted value.
        assert_eq!(snap_b.registry_cursor, Cursor(1));
    }

    #[tokio::test]
    async fn registry_lag_delivers_invalidated_then_replacement_snapshot() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot, got {other:?}"),
        }

        // Register > 256 tools synchronously (no await) so the source worker's
        // 256-slot broadcast receiver lags before it can drain.
        for i in 0..300 {
            reg.register(desc(&format!("t{i}")), fake(&format!("t{i}")))
                .unwrap();
        }

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("expected Invalidated after lag, got {other:?}"),
        }
        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => {
                assert_eq!(
                    snap.entries.len(),
                    300,
                    "replacement snapshot must be complete"
                );
            }
            other => panic!("expected replacement snapshot, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn ownership_bump_invalidates_without_registry_revision() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        let snap = match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected snapshot, got {other:?}"),
        };
        assert_eq!(snap.registry_cursor, Cursor(1));

        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("expected Invalidated after bump, got {other:?}"),
        }
        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => {
                assert_eq!(
                    snap.registry_cursor,
                    Cursor(1),
                    "registry revision must not advance"
                );
                assert!(snap.entries.contains_key("a"));
            }
            other => panic!("expected replacement snapshot, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn revoke_delivers_without_registry_revision_change() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }

        assert!(
            tree.revoke(&tool_id("a")),
            "revoke must be a real transition"
        );

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("expected Invalidated after revoke, got {other:?}"),
        }
        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => {
                assert_eq!(
                    snap.registry_cursor,
                    Cursor(1),
                    "registry revision must not advance"
                );
                assert!(!snap.entries.contains_key("a"), "revoked id must be absent");
            }
            other => panic!("expected replacement snapshot, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn dispose_delivers_without_registry_revision_change() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }

        assert!(
            tree.dispose(LifetimeScope::Runtime),
            "dispose must be a real transition"
        );

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("expected Invalidated after dispose, got {other:?}"),
        }
        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => {
                assert_eq!(
                    snap.registry_cursor,
                    Cursor(1),
                    "registry revision must not advance"
                );
                assert!(
                    !snap.entries.contains_key("a"),
                    "disposed id must be absent"
                );
            }
            other => panic!("expected replacement snapshot, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn overflow_replaces_backlog_with_invalidated_snapshot() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());

        // Drain the initial snapshot; the queue is now empty.
        match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot, got {other:?}"),
        }

        // 70 changes against a 64-capacity queue: changes 1..=64 fill it, the
        // 65th triggers overflow (clear backlog + Invalidated + fresh snapshot).
        for i in 0..70 {
            reg.register(desc(&format!("t{i}")), fake(&format!("t{i}")))
                .unwrap();
        }

        match recv_bounded(&mut handle).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("overflow must replace the backlog with Invalidated, got {other:?}"),
        }
        let snap = match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected replacement snapshot, got {other:?}"),
        };
        // All 70 registrations completed before the source worker ran, so the
        // replacement snapshot is a COMPLETE resync of the current registry
        // state (not the 65-entry cut at the overflow moment): it carries all
        // 70 entries at the current cursor, and the trailing deltas (66..=70)
        // are stale and dropped.
        assert_eq!(snap.entries.len(), 70);
        assert_eq!(snap.registry_cursor, Cursor(70));
    }

    #[tokio::test]
    async fn overflow_isolated_to_one_consumer() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut slow = host.attach(Scope::default());
        let mut fast = host.attach(Scope::default());

        // Drain both initial snapshots.
        match recv_bounded(&mut slow).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }
        match recv_bounded(&mut fast).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }

        // Register 70 tools; `fast` drains each change, `slow` never does, so
        // `slow` overflows while `fast` keeps a small queue and never sees
        // Invalidated. After each fast receipt we acquire the `publish` mutex:
        // the source worker holds it across its whole fan-out, so acquiring it
        // proves the slow consumer's enqueue for THIS registration completed
        // before the next registration (an exact, not probabilistic, cut).
        let mut fast_changes = 0usize;
        for i in 0..70 {
            reg.register(desc(&format!("t{i}")), fake(&format!("t{i}")))
                .unwrap();
            match recv_bounded(&mut fast).await {
                ProjectionEvent::Change(CapabilityChange::Registered { .. }) => {
                    fast_changes += 1;
                }
                other => panic!("fast consumer must keep receiving changes, got {other:?}"),
            }
            // Explicit publish-boundary ack: fan-out for registration i is done.
            drop(
                host.inner
                    .publish
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }

        // The slow consumer overflowed at registration 65 (the 65th Change
        // would exceed capacity 64) and its backlog was atomically replaced.
        match recv_bounded(&mut slow).await {
            ProjectionEvent::Invalidated => {}
            other => panic!("slow consumer must overflow to Invalidated, got {other:?}"),
        }
        let snap = match recv_bounded(&mut slow).await {
            ProjectionEvent::Snapshot(snap) => snap,
            other => panic!("expected replacement snapshot, got {other:?}"),
        };
        // Exact cut: 65 registrations had completed when the 65th overflowed.
        assert_eq!(
            snap.entries.len(),
            65,
            "replacement snapshot is the cut at registration 65"
        );
        assert_eq!(snap.registry_cursor, Cursor(65));

        // The remaining 5 registrations (66..=70) arrive as deltas.
        let mut slow_remaining = 65usize;
        while slow_remaining < 70 {
            match recv_bounded(&mut slow).await {
                ProjectionEvent::Change(CapabilityChange::Registered { .. }) => slow_remaining += 1,
                other => panic!("expected registered delta for slow consumer, got {other:?}"),
            }
        }
        assert_eq!(
            slow_remaining, 70,
            "slow consumer reconstructs full membership via deltas"
        );

        assert_eq!(
            fast_changes, 70,
            "the fast consumer must receive every change"
        );
    }

    #[tokio::test]
    async fn closing_one_subscriber_does_not_affect_others() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut h1 = host.attach(Scope::default());
        let mut h2 = host.attach(Scope::default());

        match recv_bounded(&mut h1).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }
        match recv_bounded(&mut h2).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected snapshot, got {other:?}"),
        }

        h1.close().await;

        reg.register(desc("x"), fake("x")).unwrap();

        match recv_bounded(&mut h2).await {
            ProjectionEvent::Change(CapabilityChange::Registered { id, .. }) => {
                assert_eq!(id.name, "x");
            }
            other => panic!("h2 must be unaffected by h1's close, got {other:?}"),
        }
    }

    /// Handle-local `close`: the handle owns only a receipt queue (no per-
    /// handle spawned delivery task), so `close` removes the consumer from the
    /// host fan-out map AND explicitly discards its pending queue via
    /// `close_and_discard`. `ProjectionHandle::close(self)` consumes the
    /// handle (so `recv` after `close` is not callable by design); the
    /// documented contract is verified by inspecting the host fan-out map:
    /// after `close`, the consumer is gone, and post-close registry
    /// mutations do not reach any other handle (the still-attached handle
    /// keeps receiving). The pending `queued` event sitting in the
    /// consumer's queue immediately before `close` is what
    /// `close_and_discard` discards — not a per-handle worker that
    /// drains it asynchronously.
    #[tokio::test]
    async fn handle_close_discards_pending_isolated_to_receipt() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut keep = host.attach(Scope::default());
        let mut closed = host.attach(Scope::default());

        // Drain initial snapshots from both attached handles.
        match recv_bounded(&mut keep).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot for keep, got {other:?}"),
        }
        match recv_bounded(&mut closed).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot for closed, got {other:?}"),
        }

        // Drive a change so a pending event sits in `closed`'s queue.
        reg.register(desc("queued"), fake("queued")).unwrap();
        // `keep` drains its queued change so the source-worker fan-out is
        // done (and the pending event for `closed` is enqueued) before we
        // exercise handle-local close.
        match recv_bounded(&mut keep).await {
            ProjectionEvent::Change(CapabilityChange::Registered { id, .. }) => {
                assert_eq!(id.name, "queued");
            }
            other => panic!("keep must drain its queued change, got {other:?}"),
        }

        // The fan-out map contains the `closed` consumer with the next
        // attach id; verify a pending event is sitting in its queue before
        // close (this is what `close_and_discard` must drop).
        let closed_id = {
            let map = host.inner.consumers.lock().unwrap();
            *map.by_id
                .keys()
                .max()
                .expect("closed consumer must be in map")
        };
        {
            let map = host.inner.consumers.lock().unwrap();
            let consumer = map.by_id.get(&closed_id).expect("closed consumer present");
            assert_eq!(
                consumer.queue.lock().unwrap().items.len(),
                1,
                "queued event must be pending in closed's receipt queue"
            );
        }

        // Handle-local close: removes the consumer from the fan-out map AND
        // discards the pending `queued` event the source worker enqueued.
        closed.close().await;

        // After close, the consumer is no longer in the fan-out map (no
        // per-handle delivery task ever carried the discarded event).
        {
            let map = host.inner.consumers.lock().unwrap();
            assert!(
                !map.by_id.contains_key(&closed_id),
                "close must remove the consumer from the fan-out map"
            );
        }

        // Mutate the registry: `keep` is still attached and still on the
        // fan-out map, so it must observe the new event. The closed
        // consumer is gone, so the source worker's fan-out skips it.
        reg.register(desc("after"), fake("after")).unwrap();
        match recv_bounded(&mut keep).await {
            ProjectionEvent::Change(CapabilityChange::Registered { id, .. }) => {
                assert_eq!(id.name, "after");
            }
            other => panic!("keep must receive the post-close mutation, got {other:?}"),
        }
    }

    /// Handle-local `cancel`: `cancel` only marks the receipt endpoint
    /// closed; the source worker observes `is_closed()` and skips enqueueing
    /// to it on subsequent fan-out, so `recv` returns `None` once the queue
    /// is drained. The other attached handle must keep receiving the
    /// post-cancel mutation. This test does NOT exercise a per-handle
    /// delivery task (none exists); the bounded wait proves the documented
    /// drain-then-None contract.
    #[tokio::test]
    async fn handle_cancel_drains_then_none_keeps_other_alive() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut keep = host.attach(Scope::default());
        let mut canceled = host.attach(Scope::default());

        // Drain initial snapshots from both attached handles.
        match recv_bounded(&mut keep).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot for keep, got {other:?}"),
        }
        match recv_bounded(&mut canceled).await {
            ProjectionEvent::Snapshot(_) => {}
            other => panic!("expected initial snapshot for canceled, got {other:?}"),
        }

        // Cancel one handle directly (host is still alive, no host close).
        canceled.cancel();

        // The canceled handle's queue is empty at this point (initial
        // snapshot already drained), so its `recv` must terminate with
        // `None` once the source worker observes the closed flag.
        let canceled_after =
            tokio::time::timeout(std::time::Duration::from_secs(1), canceled.recv())
                .await
                .expect("canceled handle did not terminate");
        assert!(
            canceled_after.is_none(),
            "canceled handle must return None, got {canceled_after:?}"
        );

        // Mutate the registry: the source worker's fan-out must skip the
        // closed consumer, but the other handle must still receive the
        // mutation.
        reg.register(desc("after"), fake("after")).unwrap();
        match recv_bounded(&mut keep).await {
            ProjectionEvent::Change(CapabilityChange::Registered { id, .. }) => {
                assert_eq!(id.name, "after");
            }
            other => panic!("keep must receive the post-cancel mutation, got {other:?}"),
        }
        let canceled_still =
            tokio::time::timeout(std::time::Duration::from_secs(1), canceled.recv())
                .await
                .expect("canceled handle still terminated after mutation");
        assert!(
            canceled_still.is_none(),
            "canceled handle must remain None after registry mutation"
        );
    }

    /// The DEFAULT applier — not a seeded publisher state — delivers the
    /// initial snapshot (Ruling16), and a closed source fails closed: no stale
    /// entries are returned even though the registry still holds its last
    /// snapshot's entries.
    #[tokio::test]
    async fn initial_delivery_via_real_applier_and_fails_closed() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        // Deterministic readiness: the REAL applier applies the enqueued
        // initial snapshot (no publisher-state seed).
        let snap = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.registry_cursor, Cursor(1));

        // Close the source and give the applier a chance to observe it.
        host.clone().close_and_await().await;

        assert!(
            host.current_snapshot().is_none(),
            "closed source must fail closed"
        );
    }

    #[tokio::test]
    async fn registry_revision_waits_for_applied_addition_and_withdrawal() {
        let registry = ToolHandlerRegistry::new();
        let host = ProjectionHost::mount(registry.clone(), Arc::new(OwnershipTree::new()));
        assert!(host.wait_until_ready().await);

        let first = host.wait_for_registry_revision(Cursor(1));
        let second = host.wait_for_registry_revision(Cursor(1));
        tokio::pin!(first, second);
        assert!(futures::poll!(first.as_mut()).is_pending());
        assert!(futures::poll!(second.as_mut()).is_pending());
        let registration = registry
            .register(desc("markdown-tool"), fake("markdown-tool"))
            .unwrap();
        let (first, second) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(first.as_mut(), second.as_mut())
        })
        .await
        .unwrap();
        assert!(first.unwrap().entries.contains_key("markdown-tool"));
        assert!(second.unwrap().entries.contains_key("markdown-tool"));

        let _ = registration.dispose();
        let withdrawn = tokio::time::timeout(
            Duration::from_secs(2),
            host.wait_for_registry_revision(Cursor(2)),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!withdrawn.entries.contains_key("markdown-tool"));
        host.clone().close_and_await().await;
        assert!(host.wait_for_registry_revision(Cursor(2)).await.is_none());
    }

    /// The applier clears the applied snapshot on `Invalidated` (fail-closed)
    /// rather than ignoring it: a stale lease must never be served between
    /// invalidation and its replacement snapshot. A bare Invalidated (no
    /// replacement) is the only way to observe the clear, because the
    /// production path pairs Invalidated + replacement Snapshot in one atomic
    /// enqueue the applier drains back-to-back.
    #[tokio::test]
    async fn applier_clears_applied_on_invalidated() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        // Initial applied via the real applier.
        let snap = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;
        assert_eq!(snap.registry_cursor, Cursor(1));

        // Enqueue a BARE Invalidated (no replacement snapshot) directly into
        // the default delivery queue.
        {
            let mut q = host
                .inner
                .default_consumer
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            q.items.push_back(ProjectionEvent::Invalidated);
        }
        host.inner.default_consumer.wake.notify_one();

        // Deterministically await the applier observing the Invalidated.
        loop {
            if host.current_snapshot().is_none() {
                break;
            }
            let ready = host.inner.readiness.notified();
            tokio::pin!(ready);
            if host.current_snapshot().is_none() {
                break;
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), &mut ready)
                .await
                .expect("applier must clear applied on Invalidated");
        }
        assert!(
            host.current_snapshot().is_none(),
            "Invalidated must clear the applied snapshot (fail-closed)"
        );
    }

    /// The DEFAULT consumer's owner-invalidation path goes through the real
    /// queue AND the real applier: after `revoke`, the applied state is the
    /// replacement snapshot without the revoked id (not publisher state, not an
    /// attached handle's queue).
    #[tokio::test]
    async fn default_owner_invalidation_replaces_applied_state() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));

        let initial = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;
        assert_eq!(initial.registry_cursor, Cursor(1));

        // Real ownership invalidation (not a registry mutation).
        assert!(
            tree.revoke(&tool_id("a")),
            "revoke must be a real transition"
        );

        // Await the replacement snapshot applied by the real applier.
        let replacement = await_snapshot_where(&host, |s| !s.entries.contains_key("a")).await;
        assert_eq!(
            replacement.registry_cursor,
            Cursor(1),
            "owner invalidation must not advance the registry cursor"
        );
        assert!(replacement.entries.is_empty(), "revoked id must be absent");
    }

    #[tokio::test]
    async fn cancel_awaits_inflight_completion() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;

        host.inner
            .applier_test_gate
            .hold
            .store(true, Ordering::SeqCst);
        let entered = host.inner.applier_test_gate.entered.notified();
        tokio::pin!(entered);
        reg.register(desc("b"), fake("b")).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), &mut entered)
            .await
            .expect("real default applier did not enter the barrier");

        start_shutdown(&host.inner);
        assert!(
            host.inner
                .completion
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .outcome
                .is_none(),
            "shutdown cannot report completion while captured delivery is held"
        );

        host.inner
            .applier_test_gate
            .hold
            .store(false, Ordering::SeqCst);
        host.inner.applier_test_gate.release.notify_waiters();
        let outcome = host.clone().close_and_await().await;
        assert_eq!(
            outcome,
            ProjectionShutdownOutcome {
                source_joined: true,
                applier_joined: true,
                source_failed: false,
                applier_failed: false,
            }
        );
        assert!(host.current_snapshot().is_none());
    }

    #[tokio::test]
    async fn idle_close_wakeup_joins_both_workers() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.registry_cursor == Cursor(0)).await;

        reg.close();
        let outcome = host.clone().close_and_await().await;
        assert!(outcome.source_joined);
        assert!(outcome.applier_joined);
        assert!(!outcome.source_failed && !outcome.applier_failed);
    }

    #[tokio::test]
    async fn post_close_mutation_is_not_delivered() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());
        assert!(matches!(
            recv_bounded(&mut handle).await,
            ProjectionEvent::Snapshot(_)
        ));

        let outcome = host.clone().close_and_await().await;
        assert!(outcome.source_joined && outcome.applier_joined);
        reg.register(desc("after"), fake("after")).unwrap();
        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");

        let received = tokio::time::timeout(std::time::Duration::from_secs(1), handle.recv())
            .await
            .expect("closed handle did not terminate")
            .is_some();
        assert!(
            !received,
            "post-close authority mutations reached the handle"
        );
        assert!(
            reg.revision() >= 2,
            "host-local close must not close the registry"
        );
    }

    #[tokio::test]
    async fn dropping_last_host_requests_teardown() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());
        assert!(matches!(
            recv_bounded(&mut handle).await,
            ProjectionEvent::Snapshot(_)
        ));

        drop(host);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), handle.recv())
                .await
                .expect("dropped host did not close the receipt")
                .is_none()
        );
        assert!(
            !reg.is_closed(),
            "dropping a host must not close the registry"
        );
    }

    #[tokio::test]
    async fn registry_close_is_not_false_quiescence() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());
        assert!(matches!(
            recv_bounded(&mut handle).await,
            ProjectionEvent::Snapshot(_)
        ));

        // Keep the authority sender alive: registry close is a bit + wakeup,
        // not broadcast sender closure and not itself host quiescence.
        reg.close();
        let outcome = host.clone().close_and_await().await;
        assert!(outcome.source_joined);
        assert!(outcome.applier_joined);
        assert!(host.current_snapshot().is_none());
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), handle.recv())
                .await
                .expect("closed receipt did not terminate")
                .is_none()
        );
    }

    #[tokio::test]
    async fn concurrent_close_is_idempotent() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg, Arc::clone(&tree));
        let first = tokio::spawn(Arc::clone(&host).close_and_await());
        let second = tokio::spawn(Arc::clone(&host).close_and_await());
        let first = first.await.unwrap();
        let second = second.await.unwrap();
        assert_eq!(first, second);
        assert!(first.source_joined && first.applier_joined);
    }

    #[tokio::test]
    async fn cancelled_first_waiter_does_not_detach_teardown() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg, Arc::clone(&tree));
        start_shutdown(&host.inner);
        let first = tokio::spawn(Arc::clone(&host).close_and_await());
        first.abort();

        let outcome = host.close_and_await().await;
        assert!(outcome.source_joined && outcome.applier_joined);
        assert!(!outcome.source_failed && !outcome.applier_failed);
    }

    #[tokio::test]
    async fn revoked_snapshot_invocation_is_denied() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let mut handle = host.attach(Scope::default());
        let snapshot = match recv_bounded(&mut handle).await {
            ProjectionEvent::Snapshot(snapshot) => snapshot,
            other => panic!("expected initial snapshot, got {other:?}"),
        };
        let captured = snapshot.entries.get("a").unwrap().clone();
        assert!(tree.revoke(&tool_id("a")));
        let error = invoke_projection_entry(
            Arc::clone(&host.inner.facade),
            Arc::new(reg.clone()),
            captured,
            "revoked",
        )
        .await;
        assert!(matches!(
            error,
            Err(ProjectionCallError::Resolve(ResolveError::Revoked))
        ));
    }

    #[tokio::test]
    async fn revoked_lease_fails_closed_on_late_completion() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let calls = Arc::new(AtomicUsize::new(0));
            let reg = ToolHandlerRegistry::new();
            reg.register(
                desc("a"),
                Arc::new(BlockingHandler {
                    name: "a".into(),
                    entered: Arc::clone(&entered),
                    release: Arc::clone(&release),
                    calls: Arc::clone(&calls),
                }),
            )
            .unwrap();
            let tree = Arc::new(OwnershipTree::new());
            let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
            let mut handle = host.attach(Scope::default());
            let snapshot = match recv_bounded(&mut handle).await {
                ProjectionEvent::Snapshot(snapshot) => snapshot,
                other => panic!("expected initial snapshot, got {other:?}"),
            };
            let captured = snapshot.entries.get("a").unwrap().clone();
            let facade = Arc::clone(&host.inner.facade);
            let canonical_registry = Arc::new(reg.clone());
            let reference = Reference {
                id: tool_id("a"),
                visibility: VisibilityScope::default(),
            };
            let captured_lease = facade.resolve(reference.clone()).unwrap();
            facade.validate_lease(&captured_lease).unwrap();

            let first = tokio::spawn(invoke_projection_entry(
                Arc::clone(&facade),
                Arc::clone(&canonical_registry),
                captured.clone(),
                "first",
            ));
            tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
                .await
                .expect("first invocation did not enter the handler");

            assert!(tree.revoke(&tool_id("a")));
            assert_eq!(
                facade.validate_lease(&captured_lease),
                Err(ResolveError::Revoked)
            );
            assert_eq!(
                facade.resolve(reference.clone()),
                Err(ResolveError::Revoked)
            );

            let second = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                invoke_projection_entry(
                    Arc::clone(&facade),
                    Arc::clone(&canonical_registry),
                    captured,
                    "second",
                ),
            )
            .await
            .expect("second invocation did not fail within bound");
            assert!(matches!(
                second,
                Err(ProjectionCallError::Resolve(ResolveError::Revoked))
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            release.notify_one();
            let first_result = tokio::time::timeout(std::time::Duration::from_secs(5), first)
                .await
                .expect("first invocation did not complete within bound")
                .expect("first invocation task panicked");
            match first_result {
                Err(ProjectionCallError::Dispatch(ToolError::PermissionDenied {
                    reason, ..
                })) => {
                    assert!(
                        reason.contains("canonical capability lease became stale"),
                        "late completion denial must identify a stale lease: {reason}"
                    );
                    assert!(
                        reason.contains("Revoked"),
                        "late completion denial must identify the revoked owner: {reason}"
                    );
                }
                other => panic!(
                    "late completion must fail closed with stale-lease permission denial, got {other:?}"
                ),
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        })
        .await
        .expect("already-running invocation scenario exceeded its bound");
    }

    // ---- Diagnostic hold / close (Task1 fix round) ----

    /// Observed plane of the host-owned hold slot (None = no active hold).
    fn active_hold_plane(host: &ProjectionHost) -> Option<DiagnosticPlane> {
        host.inner
            .diagnostics
            .as_ref()?
            .hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .as_ref()
            .map(|h| h.plane)
    }

    /// Await until the hold slot satisfies `pred`, registering the hold
    /// `Notified` before re-checking the slot (no sleep-as-proof). Bounded.
    async fn await_hold_slot(
        host: &ProjectionHost,
        bound: std::time::Duration,
        pred: impl Fn(Option<DiagnosticPlane>) -> bool,
    ) -> Option<DiagnosticPlane> {
        tokio::time::timeout(bound, async {
            loop {
                let notified = host
                    .inner
                    .diagnostics
                    .as_ref()
                    .expect("enabled test host must have diagnostics")
                    .notify
                    .notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let observed = active_hold_plane(host);
                if pred(observed) {
                    return observed;
                }
                notified.await;
            }
        })
        .await
        .expect("hold slot never reached the expected state within bound")
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_hold_future_is_released_by_host_timer() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;

        let holder = Arc::clone(&host);
        let task = tokio::spawn(async move {
            holder
                .diagnostic_hold(
                    DiagnosticPlane::Delivery,
                    std::time::Duration::from_millis(200),
                )
                .await
        });
        let observed = await_hold_slot(&host, std::time::Duration::from_millis(100), |p| {
            p == Some(DiagnosticPlane::Delivery)
        })
        .await;
        assert_eq!(observed, Some(DiagnosticPlane::Delivery));

        // Caller disconnects: the holding future is dropped without release.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            active_hold_plane(&host),
            Some(DiagnosticPlane::Delivery),
            "dropping the caller must not be what clears the slot"
        );

        // The host-owned timer must clear the slot at expiry (bounded wait).
        let cleared = await_hold_slot(&host, std::time::Duration::from_millis(1000), |p| {
            p.is_none()
        })
        .await;
        assert_eq!(cleared, None);

        // A second hold is accepted after the timer released the first.
        host.diagnostic_hold(
            DiagnosticPlane::SourceIntake,
            std::time::Duration::from_millis(1),
        )
        .await
        .expect("second hold must succeed after timer expiry");
    }

    #[tokio::test(start_paused = true)]
    async fn stale_timer_does_not_clear_newer_hold() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg, Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |_| true).await;

        let first = Arc::clone(&host);
        let first_task = tokio::spawn(async move {
            first
                .diagnostic_hold(
                    DiagnosticPlane::SourceIntake,
                    std::time::Duration::from_millis(100),
                )
                .await
        });
        await_hold_slot(&host, std::time::Duration::from_millis(50), |p| {
            p == Some(DiagnosticPlane::SourceIntake)
        })
        .await;
        host.diagnostic_release();
        first_task.await.unwrap().unwrap();

        let second = Arc::clone(&host);
        let second_task = tokio::spawn(async move {
            second
                .diagnostic_hold(
                    DiagnosticPlane::Delivery,
                    std::time::Duration::from_millis(1000),
                )
                .await
        });
        await_hold_slot(&host, std::time::Duration::from_millis(50), |p| {
            p == Some(DiagnosticPlane::Delivery)
        })
        .await;

        // Pass the first hold's original expiry; its timer must not clear the
        // newer hold.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(active_hold_plane(&host), Some(DiagnosticPlane::Delivery));

        let cleared = await_hold_slot(&host, std::time::Duration::from_millis(2000), |p| {
            p.is_none()
        })
        .await;
        assert_eq!(cleared, None);
        second_task.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn hold_rejects_out_of_range_and_overlapping_requests() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg, Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |_| true).await;

        for bad in [0u64, 5001] {
            let err = host
                .diagnostic_hold(
                    DiagnosticPlane::Delivery,
                    std::time::Duration::from_millis(bad),
                )
                .await
                .unwrap_err();
            assert_eq!(err, DiagnosticError::InvalidHoldDuration, "duration {bad}");
            assert_eq!(
                active_hold_plane(&host),
                None,
                "rejected hold must not install"
            );
        }

        let holder = Arc::clone(&host);
        let task = tokio::spawn(async move {
            holder
                .diagnostic_hold(
                    DiagnosticPlane::Delivery,
                    std::time::Duration::from_millis(5000),
                )
                .await
        });
        await_hold_slot(&host, std::time::Duration::from_millis(50), |p| p.is_some()).await;
        let overlap = host
            .diagnostic_hold(
                DiagnosticPlane::SourceIntake,
                std::time::Duration::from_millis(1),
            )
            .await
            .unwrap_err();
        assert_eq!(overlap, DiagnosticError::HoldAlreadyActive);
        assert_eq!(
            active_hold_plane(&host),
            Some(DiagnosticPlane::Delivery),
            "overlap rejection must not replace the active hold"
        );

        host.diagnostic_release();
        task.await.unwrap().unwrap();
        assert_eq!(active_hold_plane(&host), None);
    }

    #[tokio::test(start_paused = true)]
    async fn delivery_hold_overflow_queues_invalidated_before_replacement() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount_with_capacity(reg.clone(), Arc::clone(&tree), 2);
        let _ = await_snapshot_where(&host, |_| true).await;

        let holder = Arc::clone(&host);
        let task = tokio::spawn(async move {
            holder
                .diagnostic_hold(
                    DiagnosticPlane::Delivery,
                    std::time::Duration::from_millis(5000),
                )
                .await
        });
        await_hold_slot(&host, std::time::Duration::from_millis(50), |p| {
            p == Some(DiagnosticPlane::Delivery)
        })
        .await;
        for i in 0..10 {
            let n = format!("t{i}");
            reg.register(desc(&n), fake(&n)).unwrap();
        }

        // Observe the real default queue while delivery is held: the source
        // keeps running, overflow replaced the stale backlog, and the queue
        // head is `Invalidated` followed by the final-membership replacement.
        tokio::time::timeout(std::time::Duration::from_millis(1000), async {
            loop {
                {
                    let q = host
                        .inner
                        .default_consumer
                        .queue
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let last_full = matches!(
                        q.items.back(),
                        Some(ProjectionEvent::Snapshot(s)) if s.entries.len() == 10
                    );
                    if last_full {
                        assert!(
                            matches!(q.items.front(), Some(ProjectionEvent::Invalidated)),
                            "overflow must place Invalidated before the replacement"
                        );
                        assert!(q.items.len() <= 2, "capacity must not be resized");
                        break;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("source worker never queued the final replacement");
        assert!(host.current_snapshot().is_none_or(|s| s.entries.len() < 10));
        assert!(host.diagnostic_status().replacement_count > 0);

        host.diagnostic_release();
        task.await.unwrap().unwrap();
        let applied = await_snapshot_where(&host, |s| s.entries.len() == 10).await;
        assert_eq!(applied.entries.len(), 10);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_bypasses_active_hold() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;

        let holder = Arc::clone(&host);
        let _task = tokio::spawn(async move {
            holder
                .diagnostic_hold(
                    DiagnosticPlane::SourceIntake,
                    std::time::Duration::from_millis(5000),
                )
                .await
        });
        await_hold_slot(&host, std::time::Duration::from_millis(50), |p| p.is_some()).await;

        // Ordinary (non-diagnostic) close must not wait out the hold.
        let started = tokio::time::Instant::now();
        let outcome = Arc::clone(&host).close_and_await().await;
        assert!(outcome.source_joined && outcome.applier_joined);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(5000),
            "cancellation must bypass the hold, waited {:?}",
            started.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn diagnostic_close_timeout_stays_fail_closed() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;

        // Stall the real applier mid-delivery so the shared completion
        // boundary cannot be reached.
        host.inner
            .applier_test_gate
            .hold
            .store(true, Ordering::SeqCst);
        let entered = host.inner.applier_test_gate.entered.notified();
        tokio::pin!(entered);
        reg.register(desc("b"), fake("b")).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), &mut entered)
            .await
            .expect("real default applier did not enter the barrier");

        let started = tokio::time::Instant::now();
        let err = host.diagnostic_close().await.unwrap_err();
        assert_eq!(err, DiagnosticError::CloseTimeout { elapsed_ms: 5000 });
        assert!(started.elapsed() <= std::time::Duration::from_millis(5001));
        assert!(
            host.is_closing(),
            "timeout must leave the host close-requested"
        );
        assert_eq!(
            host.diagnostic_status().lifecycle,
            DiagnosticLifecycle::Closing
        );
        assert!(
            host.inner
                .completion
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .outcome
                .is_none(),
            "timeout must not fabricate completion"
        );
        // Shared authority is not closed by the projection close.
        reg.register(desc("c"), fake("c")).unwrap();

        // The retained joins still complete through the same boundary.
        host.inner
            .applier_test_gate
            .hold
            .store(false, Ordering::SeqCst);
        host.inner.applier_test_gate.release.notify_waiters();
        let outcome = Arc::clone(&host).close_and_await().await;
        assert!(outcome.source_joined && outcome.applier_joined);
        assert_eq!(
            host.diagnostic_status().lifecycle,
            DiagnosticLifecycle::Closed
        );
    }

    #[tokio::test]
    async fn disabled_mount_has_no_diagnostic_hold_path() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount_with_diagnostics(reg.clone(), Arc::clone(&tree), false);

        let err = host
            .diagnostic_hold(
                DiagnosticPlane::Delivery,
                std::time::Duration::from_millis(10),
            )
            .await
            .unwrap_err();
        assert_eq!(err, DiagnosticError::Closed);

        reg.register(desc("ordinary"), fake("ordinary")).unwrap();
        let snapshot =
            await_snapshot_where(&host, |snapshot| snapshot.entries.contains_key("ordinary")).await;
        assert!(snapshot.entries.contains_key("ordinary"));
        let _ = Arc::clone(&host).close_and_await().await;
    }

    #[tokio::test]
    async fn hold_on_closed_host_is_rejected() {
        let reg = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg, Arc::clone(&tree));
        let _ = Arc::clone(&host).close_and_await().await;
        let err = host
            .diagnostic_hold(
                DiagnosticPlane::Delivery,
                std::time::Duration::from_millis(10),
            )
            .await
            .unwrap_err();
        assert_eq!(err, DiagnosticError::Closed);
        assert_eq!(active_hold_plane(&host), None);
    }

    /// Deterministically await until `diagnostic_status()` satisfies `pred`,
    /// registering the private readiness `Notified` (re-checking the predicate
    /// after registration) -- no sleep and no yield-based ordering guess.
    async fn await_status_where(
        host: &ProjectionHost,
        pred: impl Fn(&DiagnosticStatus) -> bool,
    ) -> DiagnosticStatus {
        loop {
            let s = host.diagnostic_status();
            if pred(&s) {
                return s;
            }
            let ready = host.inner.readiness.notified();
            tokio::pin!(ready);
            let s = host.diagnostic_status();
            if pred(&s) {
                return s;
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), &mut ready)
                .await
                .expect("applier made no progress toward the awaited status");
        }
    }

    /// RED: a plain initial-mount Snapshot is NOT a replacement (no preceding
    /// `Invalidated` cleared the slot). After mount, the applier applies the
    /// initial Snapshot with `awaiting_replacement == false`, so the receipt
    /// counters MUST stay at zero and `last_replacement_*` MUST stay empty.
    #[tokio::test]
    async fn applied_replacement_count_starts_zero_after_mount() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;

        let status = host.diagnostic_status();
        assert_eq!(status.applied_replacement_count, 0);
        assert_eq!(status.applied_invalidation_count, 0);
        assert_eq!(status.last_replacement_registry_cursor, None);
        assert!(status.last_replacement_tool_ids.is_empty());
    }

    /// RED: a consumed `Invalidated` event with NO follow-up replacement
    /// MUST bump `applied_invalidation_count` but MUST NOT touch the
    /// replacement receipts (count, cursor, tool ids). The applied snapshot
    /// is cleared (fail-closed contract).
    #[tokio::test]
    async fn bare_invalidated_bumps_invalidation_count_only() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let _ = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;
        assert!(host.current_snapshot().is_some());

        // Push JUST an `Invalidated` (no replacement Snapshot) onto the
        // default consumer's queue and wake the applier. We bypass
        // `invalidate_all` deliberately: that helper enqueues the mandated
        // Invalidated + replacement Snapshot PAIR. This test isolates the
        // bare-Invalidated branch of the applier.
        {
            let mut q = host
                .inner
                .default_consumer
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            q.items.push_back(ProjectionEvent::Invalidated);
        }
        host.inner.default_consumer.wake.notify_one();

        let status = await_status_where(&host, |s| s.applied_invalidation_count > 0).await;
        assert_eq!(status.applied_invalidation_count, 1);
        assert_eq!(status.applied_replacement_count, 0);
        assert_eq!(status.last_replacement_registry_cursor, None);
        assert!(status.last_replacement_tool_ids.is_empty());
        assert!(
            host.current_snapshot().is_none(),
            "bare Invalidated must clear applied snapshot (fail-closed)"
        );
    }

    /// RED: an `Invalidated` + replacement `Snapshot` pair (the production
    /// `invalidate_all` contract) MUST bump BOTH counters and record the
    /// replacement snapshot's cursor + tool ids in the same lock cut. No
    /// sleep: deterministic via the readiness notifier pattern. The cursor
    /// is the one carried by the replacement snapshot; `invalidate_all`
    /// does NOT advance the registry cursor (only a registry change does),
    /// so the assertion checks the cursor is recorded verbatim, not that it
    /// advanced.
    #[tokio::test]
    async fn invalidated_pair_bumps_both_counts_and_records_replacement() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("a"), fake("a")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        let initial = await_snapshot_where(&host, |s| s.entries.contains_key("a")).await;
        let initial_cursor = initial.registry_cursor;

        // Production invalidation contract: appends Invalidated + a fresh
        // replacement Snapshot (synchronously, before the applier drains).
        invalidate_all(&host.inner);

        let status = await_status_where(&host, |s| s.applied_replacement_count > 0).await;
        assert_eq!(status.applied_invalidation_count, 1);
        assert_eq!(status.applied_replacement_count, 1);
        let cursor = status
            .last_replacement_registry_cursor
            .expect("replacement cursor must be set after pair");
        assert_eq!(
            cursor, initial_cursor,
            "invalidate_all does NOT advance the registry cursor; the              recorded cursor is the one carried by the replacement snapshot"
        );
        assert!(
            status.last_replacement_tool_ids.iter().any(|n| n == "a"),
            "replacement must carry the registered tool name"
        );
    }

    /// RED round-1 fix (review Important I1): prove that
    ///   (a) enqueue of an `Invalidated` + replacement `Snapshot` pair does
    ///       NOT yet bump the applier-side replacement receipts (the source-
    ///       side enqueue counter has moved, the applier has not consumed
    ///       the replacement yet), AND
    ///   (b) the moment the real default applier has consumed the
    ///       `Invalidated` but is held at the gate BEFORE consuming the
    ///       replacement `Snapshot`, the applied-state shows
    ///       `applied_invalidation_count == 1`, `applied_replacement_count
    ///       == 0`, `last_replacement_*` still empty, `current_snapshot()
    ///       == None`, AND
    ///   (c) after releasing the gate, the actual consumed replacement
    ///       snapshot bumps the receipt and the recorded cursor + tool-id
    ///       set are STRICTLY equal to the replacement payload (a real
    ///       registry change so the replacement cursor and ids differ
    ///       from the initial applied snapshot).
    ///
    /// Uses the existing `applier_test_gate` (the `Snapshot`-arm barrier
    /// at projection_host.rs:1510-1516) — the `Invalidated` arm has no
    /// gate check, so consuming the `Invalidated` first and then being
    /// held at the next `Snapshot` is exactly what the gate is for. No
    /// sleep / no yield ordering guess — the entered `Notified` is the
    /// deterministic wake, the readiness `Notified` re-check pattern is
    /// the deterministic progress wait.
    #[tokio::test]
    async fn gated_invalidation_pair_separates_enqueue_from_applied() {
        let reg = ToolHandlerRegistry::new();
        reg.register(desc("alpha"), fake("alpha")).unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(reg.clone(), Arc::clone(&tree));
        // Drain the initial snapshot install.
        let initial = await_snapshot_where(&host, |s| s.entries.contains_key("alpha")).await;
        let initial_cursor = initial.registry_cursor;
        let initial_ids: std::collections::BTreeSet<String> =
            initial.entries.keys().cloned().collect();
        assert_eq!(
            initial_ids,
            std::collections::BTreeSet::from(["alpha".to_string()]),
            "initial snapshot must reflect the registered tool before any              registry change"
        );

        // Real registry changes that advance the cursor AND change the
        // tool-id membership, so the eventual replacement snapshot has
        // BOTH a strictly greater cursor AND a strictly different tool-id
        // set than the initial snapshot. This is what makes assertion (c)
        // meaningful: an implementation that fabricated receipts from the
        // initial state (or from the registry head instead of the actual
        // applied payload) cannot satisfy it.
        // Serialize causal setup mutations so each publication is applied;
        // this avoids an incidental overtaken resync before the explicit
        // production invalidation contract is exercised below.
        reg.unregister("alpha").expect("unregister alpha");
        let _ = await_snapshot_where(&host, |s| {
            !s.entries.contains_key("alpha") && s.registry_cursor > initial_cursor
        })
        .await;
        reg.register(desc("beta"), fake("beta")).unwrap();
        let _ = await_snapshot_where(&host, |s| {
            s.entries.contains_key("beta") && !s.entries.contains_key("alpha")
        })
        .await;
        reg.register(desc("gamma"), fake("gamma")).unwrap();
        let _ = await_snapshot_where(&host, |s| {
            s.entries.contains_key("gamma") && !s.entries.contains_key("alpha")
        })
        .await;

        // Sanity: causal setup keeps publications current and avoids overflow,
        // so no replacement has occurred before the explicit invalidation.
        assert_eq!(
            host.inner.replacement_count.load(Ordering::SeqCst),
            0,
            "pre-gate: source-side replacement_count must stay zero when              only ordinary registry changes have flowed"
        );

        // Arm the Snapshot-arm barrier, then enqueue the Invalidated +
        // replacement Snapshot pair. The applier will pop the Invalidated
        // first (no gate check -> bumps invalidation_count, clears the
        // applied snapshot, sets awaiting_replacement) and then hold on
        // the replacement Snapshot.
        let entered = host.test_arm_applier_gate();
        tokio::pin!(entered);
        invalidate_all(&host.inner);

        // Wait for the real default applier to enter the barrier.
        tokio::time::timeout(std::time::Duration::from_secs(10), &mut entered)
            .await
            .expect("real default applier did not enter the gate; the                      production worker may have been disabled or the                      cfg(test) seam regressed");

        // (a) + (b) — enqueue has happened but the applier has not yet
        // consumed the replacement Snapshot.
        let status = host.diagnostic_status();
        // Source-side enqueue counter has advanced (invalidate_all bumped
        // it synchronously under the publish lock).
        assert_eq!(
            status.replacement_count, 1,
            "after invalidate_all the source-side enqueue counter MUST              reflect the queued pair; the real applier has not yet              consumed the replacement Snapshot so the applied counter is              still zero"
        );
        assert_eq!(
            status.applied_replacement_count, 0,
            "while the replacement Snapshot is held at the gate, the              applied replacement count MUST be zero"
        );
        // The Invalidated arm has run, so the applied slot was cleared
        // and the counter moved.
        assert_eq!(status.applied_invalidation_count, 1);
        assert!(
            host.current_snapshot().is_none(),
            "the Invalidated arm must clear the applied snapshot before              the replacement Snapshot is consumed; the gate is still              holding the replacement, so the snapshot stays cleared"
        );
        // Receipts from any prior replacement must not leak; the
        // replacement has NOT yet been consumed.
        assert_eq!(
            status.last_replacement_registry_cursor, None,
            "no replacement consumed yet; last_replacement cursor MUST              stay None"
        );
        assert!(
            status.last_replacement_tool_ids.is_empty(),
            "no replacement consumed yet; last_replacement ids MUST stay              empty"
        );

        // Release the barrier; the real default applier pops the held
        // Snapshot and applies it.
        host.test_release_applier_gate();
        let status = await_status_where(&host, |s| s.applied_replacement_count > 0).await;

        // (c) — the recorded cursor + tool-id set are STRICTLY equal to
        // the actual replacement payload. The replacement payload was
        // built by `invalidate_all` from the CURRENT registry state at
        // the moment of the call: entries = ["beta", "gamma"], cursor =
        // the registry revision AFTER the third mutation.
        let expected_registry_state = reg.snapshot_state();
        let expected_cursor = Cursor(expected_registry_state.revision());
        let expected_ids: std::collections::BTreeSet<String> =
            expected_registry_state.entries().keys().cloned().collect();
        assert_eq!(
            status.applied_invalidation_count, 1,
            "exactly one Invalidated was consumed"
        );
        assert_eq!(
            status.applied_replacement_count, 1,
            "exactly one replacement Snapshot was consumed"
        );
        let recorded_cursor = status
            .last_replacement_registry_cursor
            .expect("replacement cursor must be set after release");
        assert_eq!(
            recorded_cursor, expected_cursor,
            "recorded cursor MUST equal the actual applied replacement              payload's cursor (registry state at invalidate_all time), not              the initial cursor and not the registry head"
        );
        assert!(
            recorded_cursor > initial_cursor,
            "the replacement cursor MUST be strictly greater than the              initial cursor; an implementation that fabricated the receipt              from the initial snapshot would fail this"
        );
        let recorded_ids: std::collections::BTreeSet<String> =
            status.last_replacement_tool_ids.iter().cloned().collect();
        assert_eq!(
            recorded_ids, expected_ids,
            "recorded tool-id set MUST exactly equal the actual applied              replacement payload's entries (a set equality, not `any`); an              implementation that recorded the initial set or a stale set              would fail this"
        );
        assert!(
            recorded_ids.iter().all(|n| n != "alpha"),
            "the replacement set MUST NOT contain the initial tool;              proving the receipt came from the post-mutation payload"
        );
        assert!(
            recorded_ids.contains("beta") && recorded_ids.contains("gamma"),
            "the replacement set MUST contain exactly the post-mutation              tools"
        );
        assert_eq!(
            host.current_snapshot()
                .expect("replacement applied -> snapshot present")
                .registry_cursor,
            expected_cursor,
            "current applied snapshot cursor MUST equal the replacement              payload cursor (same lock cut, no two-cut pairing)"
        );
    }
}
