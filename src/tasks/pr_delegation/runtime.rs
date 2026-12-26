use super::{
    control::Control,
    delivery::Receiver,
    domain::{DelegationError as Error, Result, Snapshot},
    identity::{Action, Authority},
    observe::Observer,
    store::{retry_busy, Store},
    transition::{Attempt, AttemptState, Change, Due, Row, Settlement},
};
use aleph_protocol::pr_delegation::{
    AttemptId, AttemptKind, DelegationId, Operation, Phase, Reason,
};
use futures::future::BoxFuture;
use std::{
    collections::HashMap,
    fs::File,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::Mutex,
    time::{timeout, Instant},
};
use tokio_util::sync::CancellationToken;

const BATCH: usize = 32;

pub(super) struct Stop {
    local: CancellationToken,
    run: std::sync::OnceLock<CancellationToken>,
    failure: std::sync::OnceLock<Error>,
    #[cfg(test)]
    cancel_at_commit: std::sync::OnceLock<AttemptKind>,
    // With serial dispatch, only the final synchronous transfer can race terminal cancellation.
    refused: std::sync::OnceLock<AttemptId>,
}

impl Stop {
    pub(super) fn before_transfer(&self, attempt: &Attempt) -> Result<()> {
        #[cfg(test)]
        if self.cancel_at_commit.get() == Some(&attempt.kind) {
            self.local.cancel();
        }
        self.check().inspect_err(|_| {
            // The caller has committed dispatch, but has not invoked the executor. Preserve
            // this fact across cancellation of the tick, including while SQLite is busy.
            let _ = self.refused.set(attempt.id.clone());
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        if self.local.is_cancelled() || self.run.get().is_some_and(CancellationToken::is_cancelled)
        {
            Err(Error::Stopping)
        } else if let Some(error) = self.failure.get() {
            Err(error.clone())
        } else {
            Ok(())
        }
    }
}

pub(crate) struct Exclusive {
    pub(super) file: File,
    pub(super) store: Store,
    enabled: AtomicBool,
    stop: Arc<Stop>,
}

impl Drop for Exclusive {
    fn drop(&mut self) {
        // A concurrent fork can retain the open file description until exec. Only the
        // last Arc owner may release the lock while such a descriptor is still open.
        if let Err(error) = fs2::FileExt::unlock(&self.file) {
            tracing::error!(%error, "failed to release PR delegation scheduler lock");
        }
    }
}

impl Exclusive {
    #[cfg(any(test, all(target_os = "linux", feature = "pr-delegation-qa")))]
    pub(crate) fn acquire(store: &Store) -> Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(Error::Unavailable);
        }
        let conn = store.connect()?;
        let path = std::fs::canonicalize(conn.path().ok_or(Error::InvalidTarget)?)
            .map_err(|_| Error::InvalidTarget)?;
        // Closing an unrelated descriptor for the database can release SQLite's POSIX locks.
        let directory = path.parent().ok_or(Error::InvalidTarget)?;
        let mut name = path.as_os_str().to_owned();
        name.push(".pr-delegation.lock");
        let mut options = File::options();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options
            .read(true)
            .append(true)
            .create(true)
            .truncate(false)
            .open(name)
            .map_err(|_| Error::Unavailable)?;
        fs2::FileExt::try_lock_exclusive(&file).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                Error::Conflict
            } else {
                Error::Unavailable
            }
        })?;
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata().map_err(|_| Error::Unavailable)?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(Error::InvalidTarget);
            }
        }
        // A retirement record must survive loss of the process that first created the lock.
        File::open(directory)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| Error::Storage(e.to_string()))?;
        Ok(Self {
            file,
            store: store.clone(),
            enabled: AtomicBool::new(false),
            stop: Arc::new(Stop {
                local: CancellationToken::new(),
                run: std::sync::OnceLock::new(),
                failure: std::sync::OnceLock::new(),
                #[cfg(test)]
                cancel_at_commit: std::sync::OnceLock::new(),
                refused: std::sync::OnceLock::new(),
            }),
        })
    }

    pub(super) fn fail(&self, error: &Error) {
        if self.stop.failure.set(error.clone()).is_ok() {
            tracing::error!("PR delegation scheduling stopped; owner controls retained");
            self.store.wake.notify_one();
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire) && self.stop.failure.get().is_none()
    }

    pub(super) fn permits_control(&self, op: &Operation) -> bool {
        self.enabled.load(Ordering::Acquire)
            && (self.stop.failure.get().is_none()
                || matches!(
                    op,
                    Operation::List { .. }
                        | Operation::Get { .. }
                        | Operation::Lookup { .. }
                        | Operation::Revoke { .. }
                        | Operation::Pause { .. }
                ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boundary {
    BeforeRead,
    ReadClaimed,
    BeforeSend,
    SendClaimed,
    BeforeReceipt,
}

type Barrier = Arc<dyn Fn(Boundary, DelegationId) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Settings {
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub(crate) read_timeout: Duration,
    pub(crate) send_timeout: Duration,
    pub(crate) barrier: Option<Barrier>,
    pub(crate) read_ceiling: Option<u32>,
}

impl Settings {
    #[cfg(any(test, all(target_os = "linux", feature = "pr-delegation-qa")))]
    pub(crate) fn new(clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self {
            clock: Arc::new(clock),
            read_timeout: Duration::from_secs(30),
            send_timeout: Duration::from_secs(10),
            barrier: None,
            read_ceiling: None,
        }
    }
    pub(super) fn now(&self) -> i64 {
        (self.clock)()
    }
    pub(super) async fn reach(&self, stage: Boundary, id: &DelegationId) {
        if let Some(barrier) = &self.barrier {
            barrier(stage, id.clone()).await
        }
    }
}

struct Scheduler {
    owner: Option<Arc<Exclusive>>,
    receivers: HashMap<String, Receiver>,
    earliest: HashMap<DelegationId, Instant>,
    cursor: Vec<u8>,
    blocked_until: Option<Instant>,
}

pub(crate) struct Runtime {
    store: Store,
    control: Arc<Control>,
    observer: Arc<Observer>,
    settings: Settings,
    scheduler: Mutex<Scheduler>,
    stop: Arc<Stop>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(owner) = &self.scheduler.get_mut().owner {
            owner.enabled.store(false, Ordering::Release);
        }
    }
}

impl Runtime {
    pub(crate) fn new(
        owner: Arc<Exclusive>,
        sources: impl IntoIterator<Item = Authority>,
        observer: Arc<Observer>,
        settings: Settings,
    ) -> Result<Self> {
        let store = owner.store.clone();
        let stop = owner.stop.clone();
        let clock = settings.clock.clone();
        let mut control = Control::new(store.clone(), sources, move || clock())?;
        control.owner = Some(Arc::downgrade(&owner));
        let mut receivers = HashMap::new();
        for authority in control.sources.values() {
            let registration = authority.registration();
            let instance = registration.manifest.destination_instance.to_string();
            if let std::collections::hash_map::Entry::Vacant(slot) = receivers.entry(instance) {
                slot.insert(Receiver::start(
                    registration,
                    owner.clone(),
                    settings.clone(),
                )?);
            }
        }
        Ok(Self {
            store,
            control: Arc::new(control),
            observer,
            settings,
            scheduler: Mutex::new(Scheduler {
                owner: Some(owner),
                receivers,
                earliest: HashMap::new(),
                cursor: Vec::new(),
                blocked_until: None,
            }),
            stop,
        })
    }

    #[cfg(test)]
    pub(super) fn cancel_at_commit(&self, kind: AttemptKind) {
        self.stop.cancel_at_commit.set(kind).unwrap()
    }

    pub(crate) fn control(&self) -> Arc<Control> {
        self.control.clone()
    }
    pub(crate) fn wake(&self) {
        self.store.wake.notify_one()
    }

    pub(crate) async fn recover(&self, now: i64) -> Result<()> {
        let scheduler = self.scheduler.lock().await;
        let owner = scheduler.owner.as_ref().ok_or(Error::Unavailable)?;
        self.stop.check()?;
        if !owner.enabled() {
            let recovery = async {
                if let Some(limit) = self.settings.read_ceiling {
                    self.store.tighten_ceiling(limit)?;
                }
                self.scan(now, false).await
            }
            .await;
            if let Err(error) = recovery {
                if error != Error::StorageBusy {
                    owner.fail(&error);
                    owner.enabled.store(true, Ordering::Release);
                }
                return Err(error);
            }
            owner.enabled.store(true, Ordering::Release);
        }
        Ok(())
    }

    async fn scan(&self, now: i64, stopping: bool) -> Result<()> {
        let rollback = self.store.rollback(now)?;
        let mut cursor = Vec::new();
        loop {
            let page = self.store.page(&cursor, None, BATCH)?;
            if page.is_empty() {
                break;
            }
            for key in page {
                cursor = key;
                let Some(mut row) = self.store.scheduled(&cursor)? else {
                    continue;
                };
                let due = row.due();
                if let Some(attempt) = row.latest.as_ref().filter(|a| a.pending()) {
                    if self.stop.refused.get() == Some(&attempt.id) {
                        self.settle(attempt, Settlement::TransferRefused, now)?;
                        row = self.store.get(&due.id)?;
                    } else if stopping && attempt.state == AttemptState::Admitted {
                        self.settle(attempt, Settlement::NotDispatched(Reason::Restarted), now)?;
                        row = self.store.get(&due.id)?;
                    }
                }
                self.store.apply(Change::Recover(row.due()), now)?;
                let last = row.latest.as_ref();
                if rollback
                    || now < row.confirmed_at
                    || last.is_some_and(|a| {
                        now < a.admitted_at
                            || a.dispatched_at.is_some_and(|t| now < t)
                            || a.settled_at.is_some_and(|t| now < t)
                    })
                {
                    let row = self.store.get(&due.id)?;
                    self.store
                        .apply(Change::Blocked(row.due(), Reason::ClockRollback), now)?;
                }
            }
            tokio::task::yield_now().await;
        }
        self.store.apply(Change::Cleanup, now)?;
        Ok(())
    }

    pub(crate) async fn run(&self, cancel: CancellationToken) -> Result<()> {
        self.stop
            .run
            .set(cancel.clone())
            .map_err(|_| Error::Conflict)?;
        let run = async {
            let mut backoff = Duration::from_millis(50);
            loop {
                if let Some(error) = self.stop.failure.get() {
                    return Err(error.clone());
                }
                let now = self.settings.now();
                let step = async {
                    self.recover(now).await?;
                    self.tick(now).await
                }
                .await;
                match step {
                    Err(Error::StorageBusy) => {
                        tracing::warn!("PR delegation storage busy; deferring due scan");
                        self.scheduler.lock().await.cursor.clear();
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                        continue;
                    }
                    Err(Error::Stopping) => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(_) => {
                        backoff = Duration::from_millis(50);
                    }
                }
                let next = retry_busy(|| self.store.next_after(now)).await?;
                let wait = {
                    let scheduler = self.scheduler.lock().await;
                    if !scheduler.cursor.is_empty() {
                        Duration::ZERO
                    } else {
                        let mut delay = Duration::from_secs(3600);
                        if let Some(next) = next {
                            delay = delay.min(elapsed_ms(next, self.settings.now()));
                        }
                        if let Some(until) = scheduler.blocked_until {
                            delay = delay.min(until.saturating_duration_since(Instant::now()));
                        }
                        delay
                    }
                };
                // Do not consume a wake for a row behind the cursor while draining a page.
                if wait.is_zero() {
                    tokio::task::yield_now().await;
                } else {
                    tokio::select! {
                        _=self.store.wake.notified()=>(),
                        _=tokio::time::sleep(wait)=>(),
                    }
                }
            }
        };
        let result: Result<()> = tokio::select! {biased; _=cancel.cancelled()=>Ok(()),_=self.stop.local.cancelled()=>Ok(()), result=run=>result};
        // A shutdown request may race a failed retirement, even while a barrier is held.
        if let Some(error) = self.stop.failure.get() {
            return Err(error.clone());
        }
        if let Err(error) = result {
            // The host retains this runtime and the exclusive lock for owner inspection and revocation.
            if let Some(owner) = &self.scheduler.lock().await.owner {
                owner.fail(&error);
            }
            return Err(error);
        }
        self.shutdown().await
    }

    pub(crate) async fn shutdown(&self) -> Result<()> {
        self.stop.local.cancel();
        let mut scheduler = self.scheduler.lock().await;
        let Some(owner) = scheduler.owner.take() else {
            return Ok(());
        };
        // Only admissions made after our own recovery can be proven undispatched on shutdown.
        let recovered = owner.enabled();
        owner.enabled.store(false, Ordering::Release);
        let mut result = Ok(());
        for receiver in scheduler.receivers.values_mut() {
            result = result.and(receiver.stop().await);
        }
        scheduler.receivers.clear();
        // Each SQLite write may already wait for its busy timeout. Limit shutdown
        // to two retries and leave unsettled attempts for recovery on the next start.
        let deadline = Instant::now() + Duration::from_secs(5);
        for delay_ms in [0, 50, 100] {
            if delay_ms != 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                if Instant::now() >= deadline {
                    break;
                }
            }
            match self.scan(self.settings.now(), recovered).await {
                Err(Error::StorageBusy) if Instant::now() < deadline => continue,
                Err(Error::StorageBusy) => break,
                settled => return result.and(settled),
            }
        }
        Err(Error::StorageBusy)
    }

    pub(crate) async fn tick(&self, now: i64) -> Result<usize> {
        tokio::select! {
            biased;
            _=self.stop.local.cancelled()=>Err(Error::Stopping),
            result=self.tick_batch(now)=>result,
        }
    }

    async fn tick_batch(&self, now: i64) -> Result<usize> {
        let mut scheduler = self.scheduler.lock().await;
        self.stop.check()?;
        if !scheduler
            .owner
            .as_ref()
            .is_some_and(|owner| owner.enabled())
        {
            return Err(Error::Unavailable);
        }
        if self.store.rollback(now)? {
            self.scan(now, false).await?;
        }
        if scheduler.cursor.is_empty() {
            scheduler.blocked_until = None;
            scheduler.earliest.retain(|_, v| *v > Instant::now());
            self.store.apply(Change::Cleanup, now)?;
        }
        let page = self.store.page(&scheduler.cursor, Some(now), BATCH)?;
        let count = page.len();
        for key in page {
            scheduler.cursor = key;
            self.stop.check()?;
            let Some(row) = self.store.scheduled(&scheduler.cursor)? else {
                continue;
            };
            match self.tick_row(&mut scheduler, row).await {
                Err(Error::InvalidRow) => continue,
                result => result?,
            }
        }
        if count < BATCH {
            scheduler.cursor.clear()
        }
        Ok(count)
    }

    async fn tick_row(&self, scheduler: &mut Scheduler, row: Row) -> Result<()> {
        let due = row.due();
        let current = self.settings.now();
        if current >= row.grant.draft().deadline {
            self.store.apply(Change::Retire(due), current)?;
            return Ok(());
        }
        if let Some(until) = scheduler
            .earliest
            .get(&row.id)
            .copied()
            .filter(|&v| v > Instant::now())
        {
            let expiry = elapsed_ms(row.grant.draft().deadline, current);
            let until = Instant::now()
                .checked_add(expiry)
                .map_or(until, |v| until.min(v));
            scheduler.blocked_until = Some(scheduler.blocked_until.map_or(until, |v| v.min(until)));
            return Ok(());
        }
        if row.phase() != Phase::Waiting {
            return Ok(());
        }
        let Some(receiver) = scheduler
            .receivers
            .get(&row.binding.record().destination_instance)
        else {
            return self.block(row.due(), Error::ScopeMismatch);
        };
        let Some(read) = self.claim(&row, AttemptKind::Read, receiver).await? else {
            return Ok(());
        };
        let start = Instant::now();
        let snapshot = self.read(&read).await?;
        let latest = retry_busy(|| self.store.get(&row.id)).await?;
        if let Some(next) = latest.progress.next_read {
            if let Some(until) = start.checked_add(elapsed_ms(next, read.admitted_at)) {
                scheduler.earliest.insert(row.id.clone(), until);
            }
        }
        if let Some(snapshot) = snapshot.filter(|_| {
            latest.phase() == Phase::Candidate && latest.control_version == read.control_version
        }) {
            self.send(receiver, &latest, &snapshot).await?;
        }
        Ok(())
    }

    async fn claim(
        &self,
        row: &Row,
        kind: AttemptKind,
        receiver: &Receiver,
    ) -> Result<Option<Attempt>> {
        self.stop.check()?;
        let (boundary, action, limit) = match kind {
            AttemptKind::Read => (
                Boundary::BeforeRead,
                Action::Read,
                self.settings.read_timeout,
            ),
            AttemptKind::Send => (
                Boundary::BeforeSend,
                Action::Send,
                self.settings.send_timeout,
            ),
        };
        let mut delay = Duration::from_millis(50);
        loop {
            self.stop.check()?;
            let admit = async {
                let permit = self
                    .control
                    .source(&row.grant)?
                    .authorize(row, action)
                    .await?;
                let permit = if kind == AttemptKind::Read {
                    self.observer.prepare(permit)?
                } else {
                    permit
                };
                self.settings.reach(boundary, &row.id).await;
                self.stop.check()?;
                if let Err(error) = receiver.available() {
                    let reason = if error == Error::Unavailable {
                        Reason::Disconnected
                    } else {
                        Reason::InvalidSnapshot
                    };
                    self.store
                        .apply(Change::Blocked(row.due(), reason), self.settings.now())?;
                    return Ok(None);
                }
                permit
                    .until_stop(&self.stop)
                    .admit(|| self.settings.now())
                    .await
                    .map(Some)
            };
            match timeout(limit, admit)
                .await
                .unwrap_or(Err(Error::Unavailable))
            {
                Ok(attempt) => return Ok(attempt),
                // Only an uncommitted admission is retried. Drop the permit and reacquire
                // every lease, then compare the original Due under the write transaction.
                Err(Error::StorageBusy) => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
                Err(Error::SimulationLimit) => {
                    retry_busy(|| {
                        self.store.apply(
                            Change::Suspend(row.due(), Reason::RateLimited),
                            self.settings.now(),
                        )
                    })
                    .await?;
                    return Ok(None);
                }
                Err(error) => {
                    retry_busy(|| self.block(row.due(), error.clone())).await?;
                    return Ok(None);
                }
            }
        }
    }

    fn block(&self, due: Due, error: Error) -> Result<()> {
        if matches!(
            error,
            Error::StorageBusy
                | Error::Stopping
                | Error::InvalidRow
                | Error::Storage(_)
                | Error::UnsupportedVersion
        ) {
            return Err(error);
        }
        let now = self.settings.now();
        let row = self.store.get(&due.id)?;
        if row.due() != due {
            return Ok(());
        }
        if now >= row.grant.draft().deadline {
            self.store.apply(Change::Retire(due), now)?;
        } else {
            let (reason, _) = self.failure(&error, now)?;
            self.store.apply(Change::Blocked(due, reason), now)?;
        }
        Ok(())
    }

    async fn read(&self, attempt: &Attempt) -> Result<Option<Snapshot>> {
        let read = async {
            let row = self.store.get(&attempt.delegation_id)?;
            let permit = self
                .control
                .source(&row.grant)?
                .authorize(&row, Action::Read)
                .await?;
            self.settings.reach(Boundary::ReadClaimed, &row.id).await;
            self.stop.check()?;
            self.observer
                .read(attempt, permit.until_stop(&self.stop))
                .await
        };
        match timeout(self.settings.read_timeout, read)
            .await
            .unwrap_or(Err(Error::Unavailable))
        {
            Ok(snapshot) => {
                let observed_at = self.settings.now();
                retry_busy(|| {
                    self.settle(attempt, Settlement::Observed(snapshot.clone()), observed_at)
                })
                .await?;
                Ok(Some(snapshot))
            }
            Err(error) => {
                self.failed(attempt, error).await?;
                Ok(None)
            }
        }
    }

    async fn send(&self, receiver: &Receiver, row: &Row, snapshot: &Snapshot) -> Result<()> {
        let Some(attempt) = self.claim(row, AttemptKind::Send, receiver).await? else {
            return Ok(());
        };
        let submit = async {
            let row = self.store.get(&attempt.delegation_id)?;
            let permit = self
                .control
                .source(&row.grant)?
                .authorize(&row, Action::Send)
                .await?;
            self.settings.reach(Boundary::SendClaimed, &row.id).await;
            self.stop.check()?;
            receiver
                .submit(&attempt, permit.until_stop(&self.stop), snapshot)
                .await
        };
        if let Err(error) = timeout(self.settings.send_timeout, submit)
            .await
            .unwrap_or(Err(Error::Unavailable))
        {
            self.failed(&attempt, error).await?;
        }
        Ok(())
    }

    fn failure(&self, error: &Error, now: i64) -> Result<(Reason, Option<i64>)> {
        let (reason, retry_at) = match error {
            Error::ReadFailed {
                reason, retry_at, ..
            } => (*reason, *retry_at),
            Error::StorageBusy | Error::Unavailable => (Reason::Unavailable, None),
            Error::InvalidSnapshot => (Reason::InvalidSnapshot, None),
            Error::BindingChanged => (Reason::BindingChanged, None),

            _ => (Reason::Forbidden, None),
        };
        Ok((
            if self.store.rollback(now)? {
                Reason::ClockRollback
            } else {
                reason
            },
            retry_at,
        ))
    }

    async fn failed(&self, attempt: &Attempt, error: Error) -> Result<()> {
        if matches!(
            error,
            Error::Stopping | Error::InvalidRow | Error::Storage(_) | Error::UnsupportedVersion
        ) {
            return Err(error);
        }
        retry_busy(|| {
            let now = self.settings.now();
            let (reason, retry_at) = self.failure(&error, now)?;
            self.settle(attempt, Settlement::Failed { reason, retry_at }, now)
        })
        .await
    }

    fn settle(&self, attempt: &Attempt, result: Settlement, now: i64) -> Result<()> {
        self.store.apply(
            Change::Settle {
                id: attempt.delegation_id.clone(),
                attempt: attempt.id.clone(),
                result,
            },
            now,
        )?;
        Ok(())
    }
}

fn elapsed_ms(later: i64, earlier: i64) -> Duration {
    Duration::from_millis(later.saturating_sub(earlier).max(0) as u64)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn last_exclusive_owner_releases_lock_even_with_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("tasks.db")).unwrap();
        let owner = Arc::new(Exclusive::acquire(&store).unwrap());
        // A dup shares the same open file description as a child between fork and exec.
        let inherited = owner.file.try_clone().unwrap();
        assert!(matches!(Exclusive::acquire(&store), Err(Error::Conflict)));
        let active = owner.clone();
        drop(owner);
        assert!(matches!(Exclusive::acquire(&store), Err(Error::Conflict)));
        drop(active);
        let successor = Exclusive::acquire(&store).unwrap();
        drop(inherited);
        assert!(matches!(Exclusive::acquire(&store), Err(Error::Conflict)));
        drop(successor);
    }
}
