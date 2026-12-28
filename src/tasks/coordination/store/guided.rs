//! Durable dependencies. Only the bound step waits, siblings remain runnable.
use super::{runs_graph::guided_step, SqliteCoordTaskStore};
use crate::approval::guided::{
    coordinator::{AttemptId, Coordinator, GrantError as ResumeError},
    recovery::{OnlineState, ResumeEvent},
};
use crate::gateway::security::store::{current_timestamp_ms, SecurityStore};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

// A manual unpause cannot replace a verified, still-current dependency.
pub(crate) fn dispatch_allowed(
    db: &rusqlite::Connection,
    task: &str,
    store: Option<&SecurityStore>,
) -> rusqlite::Result<bool> {
    let mut q = db.prepare(
        "SELECT attempt,state,revision,expires_at_ms FROM guided_steps WHERE task_id=?1",
    )?;
    let mut rows = q.query([task])?;
    while let Some(row) = rows.next()? {
        let Some(store) = store else { return Ok(false) };
        if row.get::<_, String>(1)? != "scheduled"
            || row.get::<_, i64>(3)? <= current_timestamp_ms()
        {
            return Ok(false);
        }
        let Ok(id) = row.get::<_, String>(0)?.parse() else {
            return Ok(false);
        };
        if !matches!(store.resume_current(id, row.get(2)?), Ok(true)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn expire_on(db: &mut rusqlite::Connection) -> Result<usize, ResumeError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = current_timestamp_ms();
    tx.execute(
        "UPDATE coord_tasks SET status='failed',completed_at=?2 WHERE status='paused' AND
        id IN (SELECT task_id FROM guided_steps WHERE state IN ('waiting','requested') AND
        expires_at_ms<=?1)",
        params![now, now / 1000],
    )?;
    let count = tx.execute(
        "UPDATE guided_steps SET state='expired' WHERE state IN ('waiting','requested') AND
        expires_at_ms<=?1",
        [now],
    )?;
    tx.commit()?;
    Ok(count)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResumeDisposition {
    AlreadyProcessed,
    Scheduled,
    Unauthorized,
}

impl SqliteCoordTaskStore {
    pub(crate) async fn wait_guided(
        &self,
        store: &SecurityStore,
        id: AttemptId,
        deadline: Option<i64>,
    ) -> Result<(), ResumeError> {
        let e = store.guided_identity(id)?;
        let mut db = self.conn.lock().await;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = current_timestamp_ms();
        let until = deadline.unwrap_or(now + 86_400_000);
        if tx.path().is_none_or(str::is_empty) || until <= now {
            return Err(ResumeError::Stale);
        }
        let task = guided_step(&tx, &e)?;
        if task.is_some() {
            return Err(ResumeError::Unauthorized);
        }
        tx.execute(
            "INSERT INTO
                guided_steps(attempt,tenant,requester,session,root,step,task_id,expires_at_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id.to_string(),
                e.tenant,
                e.requester,
                e.session,
                e.task,
                e.step,
                task,
                until
            ],
        )?;
        tx.commit()?;
        self.arm_guided_deadline(until);
        Ok(())
    }
    fn arm_guided_deadline(&self, until: i64) {
        let weak = std::sync::Arc::downgrade(&self.conn);
        tokio::spawn(async move {
            let delay = until.saturating_sub(current_timestamp_ms()).max(0) as u64;
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            if let Some(conn) = weak.upgrade() {
                let mut db = conn.lock().await;
                if let Err(error) = expire_on(&mut db) {
                    tracing::warn!(?error, "Could not expire guided waits");
                }
            }
        });
    }
    pub(crate) async fn recover_guided(&self, store: &SecurityStore) -> Result<(), ResumeError> {
        {
            let mut db = self.conn.lock().await;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ids = tx
                .prepare(
                    "SELECT attempt,NULL FROM guided_steps WHERE state='waiting'
                    UNION ALL SELECT w.attempt,g.target FROM guided_steps w
                    JOIN guided_claims g USING(task_id) WHERE w.state='requested'",
                )?
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<[u8; 32]>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (old, target) in ids {
                let id = old.parse().map_err(|_| ResumeError::Storage)?;
                let latest = if let Some(target) = target {
                    let Some(attempt) = store.interrupt_requested(&old, target)? else {
                        continue;
                    };
                    attempt
                } else {
                    store.interrupt_native(id)?
                };
                if latest != id {
                    tx.execute(
                        "UPDATE guided_steps SET attempt=?1,state='waiting' WHERE attempt=?2 AND state IN ('requested','waiting')",
                        params![latest.to_string(), old],
                    )?;
                }
            }
            tx.commit()?;
        }
        self.expire_guided().await?;
        self.deliver_guided(store).await?;
        let db = self.conn.lock().await;
        let mut q =
            db.prepare("SELECT DISTINCT expires_at_ms FROM guided_steps WHERE state IN ('waiting','requested')")?;
        for deadline in q.query_map([], |row| row.get::<_, i64>(0))? {
            self.arm_guided_deadline(deadline?);
        }
        Ok(())
    }
    pub(crate) fn apply_resume(
        &self,
        event: &ResumeEvent,
    ) -> Result<ResumeDisposition, ResumeError> {
        let mut db = self.conn.try_lock().map_err(|_| ResumeError::Storage)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = event.attempt.to_string();
        let row = tx
            .query_row(
                "SELECT task_id,state,expires_at_ms FROM guided_steps WHERE attempt=?1 AND
                    tenant=?2 AND requester=?3 AND session=?4 AND root=?5 AND step=?6",
                params![
                    id,
                    event.tenant,
                    event.requester,
                    event.session,
                    event.task,
                    event.step
                ],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((task, state, expires)) = row else {
            return Ok(ResumeDisposition::Unauthorized);
        };
        if state == "scheduled" || state == "consumed" {
            return Ok(ResumeDisposition::AlreadyProcessed);
        }
        if state != "waiting"
            || expires <= current_timestamp_ms()
            || guided_step(&tx, event)? != task
        {
            return Ok(ResumeDisposition::Unauthorized);
        }
        if let Some(task) = task {
            if !claim_current(&tx, &task)? {
                return Ok(ResumeDisposition::Unauthorized);
            }
            if tx.execute(
                "UPDATE coord_tasks SET status='pending',claim_id=NULL,locked_by=NULL,locked_at=NULL,started_at=NULL WHERE id=?1 AND status='paused' AND claim_id=(SELECT claim FROM guided_claims WHERE task_id=?1)",
                [task],
            )? != 1
            {
                return Ok(ResumeDisposition::Unauthorized);
            }
        }
        tx.execute(
            "UPDATE guided_steps SET state='scheduled',revision=?2 WHERE attempt=?1",
            params![id, event.revision],
        )?;
        tx.commit()?;
        self.workflow_changed.notify_one();
        Ok(ResumeDisposition::Scheduled)
    }
    pub(crate) async fn deliver_guided(&self, store: &SecurityStore) -> Result<usize, ResumeError> {
        let mut count = 0;
        for event in store.pending_resumes()? {
            if store.deliver_resume(self, &event, true)? == ResumeDisposition::Scheduled {
                count += 1;
            }
        }
        Ok(count)
    }
    pub(crate) async fn expire_guided(&self) -> Result<usize, ResumeError> {
        let mut db = self.conn.lock().await;
        expire_on(&mut db)
    }
    #[cfg(test)]
    pub(crate) async fn ready_chats(
        &self,
        store: &SecurityStore,
    ) -> Result<Vec<(String, String)>, ResumeError> {
        let db = self.conn.lock().await;
        let mut q = db.prepare(
            "SELECT attempt,session,revision FROM guided_steps WHERE task_id IS NULL AND
            state='scheduled' AND expires_at_ms>?1",
        )?;
        let rows = q.query_map([current_timestamp_ms()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u64>(2)?,
            ))
        })?;
        let mut ready = Vec::new();
        for row in rows {
            let (id, session, revision) = row?;
            if store.resume_current(id.parse().map_err(|_| ResumeError::Storage)?, revision)? {
                ready.push((id, session));
            }
        }
        Ok(ready)
    }
}

impl SqliteCoordTaskStore {
    pub(crate) async fn chat_ready(
        &self,
        store: &SecurityStore,
        id: AttemptId,
    ) -> Result<bool, ResumeError> {
        self.guided_ready(store, id, false).await
    }
    pub(crate) async fn guided_ready(
        &self,
        store: &SecurityStore,
        id: AttemptId,
        coordinated: bool,
    ) -> Result<bool, ResumeError> {
        let db = self.conn.lock().await;
        let revision = db
            .query_row(
                "SELECT revision FROM guided_steps WHERE attempt=?1 AND (task_id IS NOT NULL)=?3 AND
                    state='scheduled' AND expires_at_ms>?2",
                params![id.to_string(), current_timestamp_ms(),coordinated],
                |r| r.get::<_, u64>(0),
            )
            .optional()?;
        match revision {
            Some(revision) => store.resume_current(id, revision),
            None => Ok(false),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OnlineWait {
    pub root: String,
    pub step: String,
    pub target: [u8; 32],
    pub intent: String,
    pub call: String,
    pub until: i64,
    pub coordinated: bool,
    previous: AttemptId,
    pub interrupted: Option<AttemptId>,
    pub verification: Option<AttemptId>,
}

fn claim_current(db: &rusqlite::Connection, task: &str) -> rusqlite::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM guided_claims g JOIN coord_tasks t ON t.id=g.task_id AND t.claim_id=g.claim
        JOIN workflow_archive_children c ON c.child=g.child AND c.dispatch=g.claim AND c.direct=1
        JOIN workflow_archive_dispatches d ON d.dispatch=c.dispatch
        JOIN coord_run_steps s ON s.run_id=d.run AND s.step_id=d.step AND s.task_id=t.id
        JOIN coord_runs r ON r.run_id=s.run_id AND r.session=c.parent
        WHERE t.id=?1 AND t.status='paused')",[task],|r|r.get(0))
}

impl SqliteCoordTaskStore {
    pub(crate) async fn pending_submission(
        &self,
        id: AttemptId,
    ) -> Result<tokio::sync::OwnedMutexGuard<rusqlite::Connection>, ResumeError> {
        let db = self.connection_handle().lock_owned().await;
        let task=db.query_row("SELECT task_id FROM guided_steps WHERE attempt=?1 AND state='waiting' AND expires_at_ms>?2",params![id.to_string(),current_timestamp_ms()],|r|r.get::<_,Option<String>>(0))?;
        if let Some(task) = task {
            if !claim_current(&db, &task)? {
                return Err(ResumeError::Stale);
            }
        }
        Ok(db)
    }
    pub(crate) async fn reapply_guided<'a>(
        &self,
        store: &SecurityStore,
        old: AttemptId,
        begin: impl FnOnce() -> Result<(Coordinator<'a>, AttemptId), ResumeError>,
    ) -> Result<(Coordinator<'a>, AttemptId), ResumeError> {
        // Keep the original step, claim and deadline. Only its current attempt changes.
        let mut db = self.pending_submission(old).await?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (next, id) = begin()?;
        let moved = tx.execute("UPDATE guided_steps SET attempt=?1 WHERE attempt=?2 AND state='waiting' AND expires_at_ms>?3",
            params![id.to_string(),old.to_string(),current_timestamp_ms()]);
        if !matches!(moved, Ok(1)) || tx.commit().is_err() {
            store.record_guided_event(id, crate::approval::guided::Event::Cancel)?;
            return Err(ResumeError::Stale);
        }
        Ok((next, id))
    }

    pub(crate) async fn verification_current(
        &self,
        store: &SecurityStore,
        id: AttemptId,
        target: [u8; 32],
    ) -> Result<bool, ResumeError> {
        let db = self.pending_submission(id).await?;
        let event = store.guided_identity(id)?;
        let Some(task) = guided_step(&db, &event)? else {
            return Ok(false);
        };
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM guided_steps w JOIN guided_claims g USING(task_id)
             WHERE w.attempt=?1 AND w.task_id=?2 AND g.target=?3 AND w.tenant=?4
             AND w.requester=?5 AND w.session=?6 AND w.root=?7 AND w.step=?8)",
            params![
                id.to_string(),
                task,
                target,
                event.tenant,
                event.requester,
                event.session,
                event.task,
                event.step
            ],
            |row| row.get(0),
        )?)
    }
    pub(crate) async fn child_requester(
        &self,
        child: &str,
        turn: &str,
    ) -> Result<String, ResumeError> {
        let db = self.conn.lock().await;
        Ok(db.query_row("SELECT r.principal FROM workflow_archive_children c JOIN workflow_archive_dispatches d USING(dispatch) JOIN coord_runs r ON r.run_id=d.run AND r.session=c.parent WHERE c.child=?1 AND c.turn=?2 AND c.direct=1",params![child,turn],|r|r.get(0))?)
    }
    // A child can propose a published target. Only a fresh paired parent can approve it.
    pub(crate) async fn request_guided_child(
        &self,
        child: &str,
        turn: &str,
        target: [u8; 32],
    ) -> Result<(), ResumeError> {
        let mut db = self.conn.lock().await;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = current_timestamp_ms();
        let until = now + 86_400_000;
        let id = AttemptId::new_v4().to_string();
        let (task,claim):(String,String)=tx.query_row("SELECT t.id,t.claim_id FROM workflow_archive_children c
            JOIN workflow_archive_dispatches d USING(dispatch) JOIN coord_runs r ON r.run_id=d.run AND r.session=c.parent
            JOIN coord_run_steps s ON s.run_id=d.run AND s.step_id=d.step
            JOIN coord_tasks t ON t.id=s.task_id AND t.claim_id=d.dispatch
            JOIN coord_task_runs a ON a.task_id=t.id AND a.id=t.claim_id
            WHERE c.child=?1 AND c.turn=?2 AND c.direct=1 AND t.status='in_progress' AND a.status='running'",params![child,turn],|r|Ok((r.get(0)?,r.get(1)?)))?;
        tx.execute(
            "INSERT INTO guided_claims(task_id,claim,child,target) VALUES(?1,?2,?3,?4)",
            params![task, claim, child, target],
        )?;
        tx.execute("INSERT INTO guided_steps(attempt,tenant,requester,session,root,step,task_id,expires_at_ms,state)
            SELECT ?1,'personal:'||r.principal,r.principal,r.session,r.run_id,s.step_id,s.task_id,?2,'requested' FROM coord_run_steps s JOIN coord_runs r USING(run_id) WHERE s.task_id=?3",params![id,until,task])?;
        tx.execute("UPDATE coord_tasks SET status='paused' WHERE id=?1 AND claim_id=?2 AND status='in_progress'",params![task,claim])?;
        tx.execute("UPDATE coord_task_runs SET status='abandoned',ended_at=?2,error='Waiting for native authorization' WHERE id=?1 AND status='running'",params![claim,now/1000])?;
        tx.commit()?;
        self.arm_guided_deadline(until);
        Ok(())
    }
    pub(crate) async fn online_waits(
        &self,
        store: &SecurityStore,
        owner: &str,
        session: &str,
    ) -> Result<Vec<OnlineWait>, ResumeError> {
        let db = self.conn.lock().await;
        let mut q=db.prepare("SELECT attempt,root,step,g.target,w.task_id,state,expires_at_ms FROM guided_steps w LEFT JOIN guided_claims g USING(task_id) WHERE requester=?1 AND session=?2 AND state IN ('waiting','requested') AND expires_at_ms>?3")?;
        let mut rows = q.query(params![owner, session, current_timestamp_ms()])?;
        let mut waits = Vec::new();
        while let Some(r) = rows.next()? {
            let previous: AttemptId = r
                .get::<_, String>(0)?
                .parse()
                .map_err(|_| ResumeError::Storage)?;
            let task = r.get::<_, Option<String>>(4)?;
            if let Some(task) = &task {
                if !claim_current(&db, task)? {
                    continue;
                }
            }
            let mut verification = None;
            let (target, intent, call) = if r.get::<_, String>(5)? == "requested" {
                (r.get(3)?, previous.to_string(), previous.to_string())
            } else if let Some(details) = store.online_target(previous, OnlineState::Interrupted)? {
                details
            } else if let Some(task) = &task {
                let Some(details) = store.online_target(previous, OnlineState::Submitted)? else {
                    continue;
                };
                let event = store.guided_identity(previous)?;
                if event.requester != owner
                    || event.session != session
                    || event.task != r.get::<_, String>(1)?
                    || event.step != r.get::<_, String>(2)?
                    || details.0 != r.get::<_, [u8; 32]>(3)?
                    || guided_step(&db, &event)?.as_ref() != Some(task)
                {
                    continue;
                }
                verification = Some(previous);
                details
            } else {
                continue;
            };
            waits.push(OnlineWait {
                root: r.get(1)?,
                step: r.get(2)?,
                target,
                intent,
                call,
                until: r.get(6)?,
                coordinated: task.is_some(),
                previous,
                interrupted: (verification.is_none() && r.get::<_, String>(5)? == "waiting")
                    .then_some(previous),
                verification,
            });
        }
        Ok(waits)
    }
    pub(crate) async fn begin_and_claim_online(
        &self,
        store: &SecurityStore,
        wait: &OnlineWait,
        begin: impl FnOnce() -> Result<AttemptId, ResumeError>,
    ) -> Result<AttemptId, ResumeError> {
        // Cancellation while waiting for the task lock must leave both stores untouched.
        let mut db = self.conn.lock().await;
        let id = begin()?;
        if let Err(error) = Self::claim_online_locked(&mut db, store, id, wait) {
            let _ = store.record_guided_event(id, crate::approval::guided::Event::Disconnected);
            return Err(error);
        }
        Ok(id)
    }
    #[cfg(test)]
    pub(crate) async fn claim_online(
        &self,
        store: &SecurityStore,
        id: AttemptId,
        wait: &OnlineWait,
    ) -> Result<(), ResumeError> {
        let mut db = self.conn.lock().await;
        Self::claim_online_locked(&mut db, store, id, wait)
    }
    fn claim_online_locked(
        db: &mut rusqlite::Connection,
        store: &SecurityStore,
        id: AttemptId,
        wait: &OnlineWait,
    ) -> Result<(), ResumeError> {
        let e = store.guided_identity(id)?;
        let (target, intent, call) = store
            .online_target(id, OnlineState::Fresh)?
            .ok_or(ResumeError::Stale)?;
        if wait.verification.is_some()
            || intent != wait.intent
            || call != wait.call
            || target != wait.target
            || e.task != wait.root
            || e.step != wait.step
            || id == wait.previous
        {
            return Err(ResumeError::Unauthorized);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = guided_step(&tx, &e)?;
        if wait.coordinated != task.is_some() {
            return Err(ResumeError::Unauthorized);
        }
        if let Some(task) = &task {
            if !claim_current(&tx, task)?
                || !tx.query_row(
                    "SELECT target=?2 FROM guided_claims WHERE task_id=?1",
                    params![task, target],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(ResumeError::Stale);
            }
        }
        let changed = tx.execute(
            "UPDATE guided_steps SET attempt=?1,state='waiting'
             WHERE tenant=?2 AND attempt=?3 AND requester=?4 AND session=?5 AND root=?6
               AND step=?7 AND task_id IS ?8 AND expires_at_ms>?9 AND state IN ('requested','waiting')",
            params![id.to_string(),e.tenant,wait.previous.to_string(),e.requester,e.session,e.task,e.step,task,current_timestamp_ms()],
        )?;
        if changed != 1 {
            return Err(ResumeError::Stale);
        }
        tx.commit()?;
        Ok(())
    }
}

use crate::tasks::coordination::runtime::CoordRuntime;
impl SecurityStore {
    /// Bind the existing runtime without prolonging the lifetime of Tasks.
    pub fn bind_guided_tasks(&self, runtime: &std::sync::Arc<CoordRuntime>) {
        let _ = self.guided_tasks.set(std::sync::Arc::downgrade(runtime));
    }
    pub(crate) async fn guided_store(&self) -> Result<SqliteCoordTaskStore, ResumeError> {
        let runtime = self
            .guided_tasks
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or(ResumeError::Storage)?;
        let slot = runtime
            .store(None)
            .await
            .map_err(|_| ResumeError::Storage)?;
        slot.as_ref().cloned().ok_or(ResumeError::Storage)
    }
}
