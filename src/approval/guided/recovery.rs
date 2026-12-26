//! The security outbox and task inbox commit independently. Nothing in recovery
//! constructs a grant, releases a host operation or restores a connection.
use super::{
    coordinator::{AttemptId, GrantError},
    transition, AuthorizationAttempt, Event, Observation, SubmissionPhase,
};
use crate::gateway::security::store::SecurityStore;
use crate::tasks::coordination::store::{guided::ResumeDisposition, SqliteCoordTaskStore};
use aleph_desktop::shell_auth::NativeStatus;
use rusqlite::{params, Connection, OptionalExtension};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeEvent {
    pub attempt: AttemptId,
    pub task: String,
    pub step: String,
    pub tenant: String,
    pub requester: String,
    pub session: String,
    pub revision: u64,
}

fn identity(db: &Connection, id: AttemptId) -> Result<ResumeEvent, GrantError> {
    db.query_row(
        "SELECT i.root,i.step,i.tenant,i.requester,c.session,a.revision FROM
        guided_attempts a JOIN guided_intents i ON i.id=a.intent JOIN guided_intent_context
        c ON c.intent=i.id WHERE a.id=?1",
        [id.to_string()],
        |r| {
            Ok(ResumeEvent {
                attempt: id,
                task: r.get(0)?,
                step: r.get(1)?,
                tenant: r.get(2)?,
                requester: r.get(3)?,
                session: r.get(4)?,
                revision: r.get(5)?,
            })
        },
    )
    .optional()?
    .ok_or(GrantError::Stale)
}

fn current(db: &Connection, id: AttemptId) -> Result<AuthorizationAttempt, GrantError> {
    let (mut a, phase, status) = db
        .query_row("SELECT
            intent,revision,binding_generation,phase,status,refused,cancelled
            FROM guided_attempts WHERE id=?1", [id.to_string()], |r| {
            Ok((
                AuthorizationAttempt {
                    intent_id: r.get(0)?,
                    id: id.to_string(),
                    revision: r.get(1)?,
                    binding_generation: r.get(2)?,
                    phase: SubmissionPhase::NotSubmitted,
                    status: NativeStatus::Unknown,
                    refused: r.get(5)?,
                    cancelled: r.get(6)?,
                },
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .optional()?
        .ok_or(GrantError::Stale)?;
    a.phase = match phase.as_str() {
        "NotSubmitted" => SubmissionPhase::NotSubmitted,
        "SubmissionRecorded" => SubmissionPhase::SubmissionRecorded,
        "Observed" => SubmissionPhase::Observed,
        _ => return Err(GrantError::Storage),
    };
    a.status = match status.as_str() {
        "AwaitingConsent" => NativeStatus::AwaitingConsent,
        "NeedsOperator" => NativeStatus::NeedsOperator,
        "Verifying" => NativeStatus::Verifying,
        "Verified" => NativeStatus::Verified,
        "Denied" => NativeStatus::Denied,
        "Unknown" => NativeStatus::Unknown,
        "Unavailable" => NativeStatus::Unavailable,
        _ => return Err(GrantError::Storage),
    };
    Ok(a)
}

fn eligible(db: &Connection, id: AttemptId) -> Result<bool, GrantError> {
    Ok(current(db, id)?.can_resume()
        && db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM guided_decisions d JOIN guided_delegations g ON
            g.id=d.delegation WHERE d.attempt=?1 AND g.revoked_at_ms IS NOT NULL) AND NOT
            EXISTS(SELECT 1 FROM guided_attempts a JOIN guided_intents i ON i.id=a.intent JOIN
            guided_refusals r ON r.refusal=i.refusal JOIN guided_intent_context c ON
            c.intent=i.id WHERE a.id=?1 AND (c.original_card IS NULL OR r.intent=i.id))",
            [id.to_string()],
            |r| r.get::<_, bool>(0),
        )?)
}

// Reconnect and restart both retire the old grant without extending the task deadline.
fn interrupt_unsubmitted(db: &Connection, id: AttemptId, now: i64) -> Result<(), GrantError> {
    let changed = db.execute(
        "UPDATE guided_attempts SET phase='Observed',status='Unavailable',
         expires_at_ms=min(expires_at_ms,?2),revision=revision+1
         WHERE id=?1 AND phase='NotSubmitted' AND refused=0 AND cancelled=0",
        params![id.to_string(), now],
    )?;
    if changed == 1 {
        db.execute(
            "INSERT INTO guided_events(attempt,revision,kind,created_at_ms)
             SELECT id,revision,'Interrupted',?2 FROM guided_attempts WHERE id=?1",
            params![id.to_string(), now],
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum OnlineState {
    Fresh,
    Interrupted,
    Submitted,
}

impl SecurityStore {
    pub(crate) fn record_observation(
        &self,
        id: AttemptId,
        observed: Observation,
    ) -> Result<(), GrantError> {
        self.record_guided_event(id, Event::Observed(observed))
    }
    pub(crate) fn record_guided_event(
        &self,
        id: AttemptId,
        event: Event,
    ) -> Result<(), GrantError> {
        self.guided_tx(|db, now| {
            let a = current(db, id)?;
            if a.cancelled
                && a.phase == SubmissionPhase::Observed
                && !a.refused
                && matches!(event, Event::Disconnected | Event::Cancel)
            {
                return Ok(());
            }
            // A guided refusal can also close the legacy one-shot waiter.
            if a.refused
                && a.phase == SubmissionPhase::Observed
                && a.status == NativeStatus::Denied
                && matches!(event, Event::Refused(Observation::NotExecuted))
            {
                return Ok(());
            }
            if matches!(event, Event::Observed(_)) && a.phase == SubmissionPhase::NotSubmitted {
                return Err(GrantError::Stale);
            }
            if matches!(event, Event::Disconnected) && a.phase == SubmissionPhase::NotSubmitted {
                return interrupt_unsubmitted(db, id, now);
            }
            let mut next = match transition(&a, event) {
                Ok(next) => next,
                Err(_) if matches!(event, Event::Cancel) && a.can_resume() => {
                    AuthorizationAttempt {
                        cancelled: true,
                        revision: a.revision + 1,
                        ..a.clone()
                    }
                }
                Err(_)
                    if matches!(event, Event::Observed(_))
                        && a.phase != SubmissionPhase::NotSubmitted =>
                {
                    return Ok(())
                }
                Err(_) => return Err(GrantError::Stale),
            };
            if next.phase == SubmissionPhase::NotSubmitted {
                next.phase = SubmissionPhase::Observed;
            }
            if next.refused {
                db.execute(
                    "INSERT OR IGNORE INTO guided_refusals SELECT refusal,id,?2 FROM guided_intents
                    WHERE id=?1",
                    params![a.intent_id, now],
                )?;
            }
            db.execute(
                "UPDATE guided_attempts SET phase=?2,status=?3,revision=?4,refused=?5,cancelled=?6
                    WHERE id=?1",
                params![
                    a.id,
                    format!("{:?}", next.phase),
                    format!("{:?}", next.status),
                    next.revision,
                    next.refused,
                    next.cancelled
                ],
            )?;
            db.execute(
                "UPDATE guided_events SET kind='Invalidated' WHERE attempt=?1 AND kind='Resume' AND
                delivered_at_ms IS NULL",
                [&a.id],
            )?;
            db.execute(
                "INSERT INTO guided_events(attempt,revision,kind,created_at_ms)
                    VALUES(?1,?2,?3,?4)",
                params![
                    a.id,
                    next.revision,
                    if next.can_resume() {
                        "Resume"
                    } else {
                        "Observation"
                    },
                    now
                ],
            )?;
            Ok(())
        })
    }
    // A requested step still carries the intent UUID until its first claim commits.
    pub(crate) fn interrupt_requested(
        &self,
        intent: &str,
        target: [u8; 32],
    ) -> Result<Option<AttemptId>, GrantError> {
        self.guided_tx(|db, now| {
            let candidate = db.query_row(
                "SELECT a.id FROM guided_attempts a JOIN guided_native n ON n.attempt=a.id
                 JOIN guided_intent_context c ON c.intent=a.intent
                 WHERE a.intent=?1 AND c.call=?1 AND n.target=?2 AND NOT a.refused AND NOT a.cancelled
                 AND (a.phase='NotSubmitted' OR EXISTS(SELECT 1 FROM guided_events
                     WHERE attempt=a.id AND revision=a.revision AND kind='Interrupted'))
                 AND NOT EXISTS(SELECT 1 FROM guided_attempts b WHERE b.intent=a.intent AND b.rowid>a.rowid)",
                params![intent, target], |r| r.get::<_,String>(0),
            ).optional()?;
            let Some(candidate) = candidate else { return Ok(None) };
            let id = candidate.parse().map_err(|_| GrantError::Storage)?;
            interrupt_unsubmitted(db, id, now)?;
            Ok(Some(id))
        })
    }
    // A retry commits in security before Tasks can replace its old attempt.
    // Retire the orphan first so a second crash can safely repeat this repair.
    pub(crate) fn interrupt_native(&self, id: AttemptId) -> Result<AttemptId, GrantError> {
        self.guided_tx(|db, now| {
            let latest = db.query_row(
                "SELECT a.id FROM guided_attempts old JOIN guided_attempts a ON a.intent=old.intent
                 WHERE old.id=?1 AND a.rowid>old.rowid AND NOT EXISTS(
                    SELECT 1 FROM guided_attempts b WHERE b.intent=a.intent AND (
                    b.phase='SubmissionRecorded' OR b.refused OR b.cancelled OR
                    EXISTS(SELECT 1 FROM guided_events WHERE attempt=b.id AND kind='SubmissionRecorded') OR
                    (b.phase!='NotSubmitted' AND NOT EXISTS(SELECT 1 FROM guided_events WHERE
                     attempt=b.id AND revision=b.revision AND kind='Interrupted'))))
                 ORDER BY a.rowid DESC LIMIT 1",
                [id.to_string()],
                |r| r.get::<_, String>(0),
            ).optional()?
                .map(|s| s.parse().map_err(|_| GrantError::Storage))
                .transpose()?
                .unwrap_or(id);
            interrupt_unsubmitted(db, latest, now)?;
            Ok(latest)
        })
    }
    pub(crate) fn online_target(
        &self,
        id: AttemptId,
        state: OnlineState,
    ) -> Result<Option<([u8; 32], String, String)>, GrantError> {
        self.guided_tx(|db, now| {
            Ok(db.query_row(
            "SELECT n.target,i.id,c.call FROM guided_native n JOIN guided_attempts a ON n.attempt=a.id
            JOIN guided_intents i ON i.id=a.intent JOIN guided_intent_context c ON c.intent=i.id
            WHERE a.id=?1 AND a.refused=0 AND a.cancelled=0 AND NOT EXISTS(SELECT 1 FROM guided_refusals r
                WHERE r.refusal=i.refusal AND (c.original_card IS NULL OR r.intent=i.id)) AND
            ((?2 AND EXISTS(SELECT 1 FROM guided_events WHERE attempt=a.id AND revision=a.revision AND kind='Interrupted')) OR
             (?3 AND a.phase='NotSubmitted' AND a.expires_at_ms>?4) OR (?5 AND a.phase='SubmissionRecorded'))",
             params![id.to_string(), matches!(state, OnlineState::Interrupted),
                 matches!(state, OnlineState::Fresh), now, matches!(state, OnlineState::Submitted)],
             |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            ).optional()?)
        })
    }
    pub(crate) fn guided_identity(&self, id: AttemptId) -> Result<ResumeEvent, GrantError> {
        self.guided_tx(|db, _| identity(db, id))
    }
    pub(crate) fn pending_resumes(&self) -> Result<Vec<ResumeEvent>, GrantError> {
        self.guided_tx(|db, _| {
            let mut q = db.prepare(
                "SELECT e.attempt FROM guided_events e JOIN guided_attempts a ON e.attempt=a.id AND
                e.revision=a.revision WHERE e.kind='Resume' AND e.delivered_at_ms IS NULL ORDER BY
                e.created_at_ms",
            )?;
            let rows = q.query_map([], |r| r.get::<_, String>(0))?;
            rows.map(|r| identity(db, r?.parse().map_err(|_| GrantError::Storage)?))
                .collect()
        })
    }
    // Serialize the task commit with refusal/revocation. Never await the task lock
    // here. If busy, the unacknowledged outbox row remains available for redelivery.
    pub(crate) fn deliver_resume(
        &self,
        tasks: &SqliteCoordTaskStore,
        event: &ResumeEvent,
        ack: bool,
    ) -> Result<ResumeDisposition, GrantError> {
        self.guided_tx(|db, now| {
            let disposition =
                if identity(db, event.attempt)? != *event || !eligible(db, event.attempt)? {
                    ResumeDisposition::Unauthorized
                } else {
                    tasks.apply_resume(event)?
                };
            if ack {
                db.execute(
                    "UPDATE guided_events SET delivered_at_ms=?3 WHERE attempt=?1 AND revision=?2 AND
                        kind='Resume' AND delivered_at_ms IS NULL",
                    params![event.attempt.to_string(), event.revision, now],
                )?;
            }
            Ok(disposition)
        })
    }
}

pub(crate) struct RecoveryStep {
    pub event: ResumeEvent,
    pub phase: SubmissionPhase,
    pub target: [u8; 32],
    pub generation: u64,
}

impl SecurityStore {
    pub(crate) fn recovery_steps(
        &self,
        session: &str,
        root: &str,
    ) -> Result<Vec<RecoveryStep>, GrantError> {
        self.guided_tx(|db, _| {
            let mut q = db.prepare(
                "SELECT a.id,n.target FROM guided_attempts a JOIN guided_intents i ON i.id=a.intent
                JOIN guided_intent_context c ON c.intent=i.id JOIN guided_native n ON
                n.attempt=a.id WHERE c.session=?1 AND i.root=?2 AND NOT (
                    a.refused=1 AND a.cancelled=0 AND EXISTS(
                        SELECT 1 FROM guided_intent_context next JOIN guided_intents replacement ON replacement.id=next.intent
                        JOIN guided_attempts retry ON retry.intent=replacement.id
                        WHERE next.original_card=a.id AND next.session=c.session AND replacement.root=i.root
                        AND replacement.refusal=i.refusal AND replacement.step=i.step)) AND NOT EXISTS(
                    SELECT 1 FROM guided_events WHERE attempt=a.id AND kind='Interrupted'
                    AND EXISTS(SELECT 1 FROM guided_attempts newer WHERE newer.intent=a.intent AND newer.rowid>a.rowid))",
            )?;
            let rows = q.query_map(params![session, root], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, [u8; 32]>(1)?))
            })?;
            rows.map(|r| {
                let (id, target) = r?;
                let id = id.parse().map_err(|_| GrantError::Storage)?;
                let a = current(db, id)?;
                if a.cancelled || a.refused {
                    return Err(GrantError::Refused);
                }
                Ok(RecoveryStep {
                    event: identity(db, id)?,
                    target,
                    phase: a.phase,
                    generation: a.binding_generation,
                })
            })
            .collect()
        })
    }
    pub(crate) fn resume_current(&self, id: AttemptId, revision: u64) -> Result<bool, GrantError> {
        self.guided_tx(|db, _| Ok(current(db, id)?.revision == revision && eligible(db, id)?))
    }
}
