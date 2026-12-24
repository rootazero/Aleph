use super::{
    control::Control,
    delivery::Receiver,
    domain::{DelegationError as Error, Result, Snapshot},
    identity::{Action, Authority},
    observe::Observer,
    store::Store,
    transition::{Attempt, AttemptState, Change, Due, Row, Settlement},
};
use aleph_protocol::pr_delegation::{AttemptKind, DelegationId, Phase, Reason};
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

pub(crate) struct Exclusive {
    _file: File,
    pub(super) store: Store,
    enabled: AtomicBool,
}

impl Exclusive {
    pub(crate) fn acquire(store: &Store) -> Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(Error::Unavailable);
        }
        let conn = store.connect()?;
        let path = std::fs::canonicalize(conn.path().ok_or(Error::InvalidTarget)?)
            .map_err(|_| Error::InvalidTarget)?;
        // Closing an unrelated descriptor for the database can release SQLite's POSIX locks.
        let mut name = path.into_os_string();
        name.push(".pr-delegation.lock");
        let mut options = File::options();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options
            .read(true)
            .write(true)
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
        Ok(Self {
            _file: file,
            store: store.clone(),
            enabled: AtomicBool::new(false),
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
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
    cursor: String,
    blocked_until: Option<Instant>,
}

pub(crate) struct Runtime {
    store: Store,
    control: Arc<Control>,
    observer: Arc<Observer>,
    settings: Settings,
    scheduler: Mutex<Scheduler>,
    stop: CancellationToken,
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
        owner: Exclusive,
        sources: impl IntoIterator<Item = Authority>,
        observer: Arc<Observer>,
        settings: Settings,
    ) -> Result<Self> {
        let owner = Arc::new(owner);
        let store = owner.store.clone();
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
                cursor: String::new(),
                blocked_until: None,
            }),
            stop: CancellationToken::new(),
        })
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
        if !owner.enabled() {
            self.scan(now, false).await?;
            owner.enabled.store(true, Ordering::Release);
        }
        Ok(())
    }

    async fn scan(&self, now: i64, stopping: bool) -> Result<()> {
        let rollback = self.store.rollback(now)?;
        let mut cursor = String::new();
        loop {
            let page = self.store.page(Some(&cursor), None, BATCH)?;
            if page.is_empty() {
                break;
            }
            for due in page {
                cursor = due.id.0.clone();
                let mut row = self.store.get(&due.id)?;
                if stopping {
                    if let Some(attempt) = row
                        .latest
                        .as_ref()
                        .filter(|a| a.state == AttemptState::Admitted)
                    {
                        self.settle(attempt, Settlement::NotDispatched(Reason::Restarted))?;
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
        let run = async {
            self.recover(self.settings.now()).await?;
            loop {
                let now = self.settings.now();
                self.tick(now).await?;
                let wait = {
                    let scheduler = self.scheduler.lock().await;
                    if !scheduler.cursor.is_empty() {
                        Duration::ZERO
                    } else {
                        let mut delay = Duration::from_secs(3600);
                        if let Some(next) = self.store.next_after(now)? {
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
        let result: Result<()> = tokio::select! {biased; _=cancel.cancelled()=>Ok(()),_=self.stop.cancelled()=>Ok(()), result=run=>result};
        let stopped = self.shutdown().await;
        result.and(stopped)
    }

    pub(crate) async fn shutdown(&self) -> Result<()> {
        self.stop.cancel();
        let mut scheduler = self.scheduler.lock().await;
        let Some(owner) = scheduler.owner.take() else {
            return Ok(());
        };
        // Only admissions made after our own recovery can be proven undispatched on shutdown.
        let recovered = owner.enabled.swap(false, Ordering::AcqRel);
        let mut result = Ok(());
        for receiver in scheduler.receivers.values_mut() {
            result = result.and(receiver.stop().await);
        }
        scheduler.receivers.clear();
        result.and(self.scan(self.settings.now(), recovered).await)
    }

    pub(crate) async fn tick(&self, now: i64) -> Result<usize> {
        let mut scheduler = self.scheduler.lock().await;
        if !scheduler
            .owner
            .as_ref()
            .is_some_and(|owner| owner.enabled())
            || self.stop.is_cancelled()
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
        let page = self.store.page(Some(&scheduler.cursor), Some(now), BATCH)?;
        let count = page.len();
        for due in page {
            scheduler.cursor = due.id.0.clone();
            if self.stop.is_cancelled() {
                break;
            }
            let row = self.store.get(&due.id)?;
            if row.due() != due {
                continue;
            }
            let current = self.settings.now();
            if current >= row.grant.draft().deadline {
                self.store.apply(Change::Retire(due), current)?;
                continue;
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
                scheduler.blocked_until =
                    Some(scheduler.blocked_until.map_or(until, |v| v.min(until)));
                continue;
            }
            if row.phase() != Phase::Waiting {
                continue;
            }
            if self
                .settings
                .read_ceiling
                .is_some_and(|max| row.progress.reads_used >= max)
            {
                self.store
                    .apply(Change::Blocked(due, Reason::BudgetExhausted), current)?;
                continue;
            }
            let Some(read) = self.claim(&row, AttemptKind::Read).await? else {
                continue;
            };
            let start = Instant::now();
            let snapshot = self.read(&read).await?;
            let latest = self.store.get(&row.id)?;
            if let Some(next) = latest.progress.next_read {
                if let Some(until) = start.checked_add(elapsed_ms(next, read.admitted_at)) {
                    scheduler.earliest.insert(row.id.clone(), until);
                }
            }
            if let Some(snapshot) = snapshot.filter(|_| {
                latest.phase() == Phase::Candidate && latest.control_version == read.control_version
            }) {
                self.send(&scheduler, &latest, &snapshot).await?;
            }
        }
        if count < BATCH {
            scheduler.cursor.clear()
        }
        Ok(count)
    }

    async fn claim(&self, row: &Row, kind: AttemptKind) -> Result<Option<Attempt>> {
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
            permit.admit(|| self.settings.now()).await
        };
        match timeout(limit, admit)
            .await
            .unwrap_or(Err(Error::Unavailable))
        {
            Ok(attempt) => Ok(Some(attempt)),
            Err(error) => {
                self.block(row.due(), error)?;
                Ok(None)
            }
        }
    }

    fn block(&self, due: Due, error: Error) -> Result<()> {
        let now = self.settings.now();
        let row = self.store.get(&due.id)?;
        if row.due() != due {
            return Ok(());
        }
        if now >= row.grant.draft().deadline {
            self.store.apply(Change::Retire(due), now)?;
        } else {
            let (reason, _) = self.failure(error, now)?;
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
            self.observer.read(attempt, permit).await
        };
        match timeout(self.settings.read_timeout, read)
            .await
            .unwrap_or(Err(Error::Unavailable))
        {
            Ok(snapshot) => {
                self.settle(attempt, Settlement::Observed(snapshot.clone()))?;
                Ok(Some(snapshot))
            }
            Err(error) => {
                self.failed(attempt, error)?;
                Ok(None)
            }
        }
    }

    async fn send(&self, scheduler: &Scheduler, row: &Row, snapshot: &Snapshot) -> Result<()> {
        let Some(receiver) = scheduler
            .receivers
            .get(&row.binding.record().destination_instance)
        else {
            return self.block(row.due(), Error::ScopeMismatch);
        };
        if let Err(error) = receiver.available() {
            return self.block(row.due(), error);
        }
        let Some(attempt) = self.claim(row, AttemptKind::Send).await? else {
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
            receiver.submit(&attempt, permit, snapshot).await
        };
        if let Err(error) = timeout(self.settings.send_timeout, submit)
            .await
            .unwrap_or(Err(Error::Unavailable))
        {
            self.failed(&attempt, error)?;
        }
        Ok(())
    }

    fn failure(&self, error: Error, now: i64) -> Result<(Reason, Option<i64>)> {
        let (reason, retry_at) = match error {
            Error::ReadFailed {
                reason, retry_at, ..
            } => (reason, retry_at),
            Error::Unavailable => (Reason::Unavailable, None),
            Error::InvalidSnapshot => (Reason::InvalidSnapshot, None),
            Error::BindingChanged => (Reason::BindingChanged, None),
            Error::Storage(_) | Error::UnsupportedVersion => return Err(error),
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

    fn failed(&self, attempt: &Attempt, error: Error) -> Result<()> {
        let (reason, retry_at) = self.failure(error, self.settings.now())?;
        self.settle(attempt, Settlement::Failed { reason, retry_at })
    }

    fn settle(&self, attempt: &Attempt, result: Settlement) -> Result<()> {
        self.store.apply(
            Change::Settle {
                id: attempt.delegation_id.clone(),
                attempt: attempt.id.clone(),
                result,
            },
            self.settings.now(),
        )?;
        Ok(())
    }
}

fn elapsed_ms(later: i64, earlier: i64) -> Duration {
    Duration::from_millis(later.saturating_sub(earlier).max(0) as u64)
}
