use super::domain::{Binding, DelegationError, Grant, Result, Snapshot};
use super::schedule::next_read;
use aleph_protocol::pr_delegation::{
    AttemptId, AttemptKind, DelegationId, Delivery, Gap, Observation, OperationId, Phase, Reason,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    pub id: DelegationId,
    pub control_version: u64,
    pub observation_seq: u64,
}

#[derive(Debug, Serialize)]
pub enum Command {
    Pause(Reason),
    Revoke,
    Resume(Binding),
}

#[derive(Debug)]
pub enum Change {
    Confirm {
        op: OperationId,
        grant: Grant,
        binding: Binding,
    },
    Control {
        principal: String,
        op: OperationId,
        id: DelegationId,
        version: u64,
        command: Command,
    },
    ClaimRead(Due),
    ClaimSend(Due),
    Dispatched(Attempt),
    PipeDispatch(Attempt, Uuid),
    Blocked(Due, Reason),
    Suspend(Due, Reason),
    Settle {
        id: DelegationId,
        attempt: AttemptId,
        result: Settlement,
    },
    Recover(Due),
    Retire(Due),
    Cleanup,
}

#[derive(Debug)]
pub enum Outcome {
    Projection(Box<Row>),
    Attempt(Attempt),
    Noop,
}

#[derive(Debug)]
pub enum Settlement {
    NotDispatched(Reason),
    Failed {
        reason: Reason,
        retry_at: Option<i64>,
    },
    TransferRefused,
    Observed(Snapshot),
    Retry {
        reason: Reason,
        retry_at: Option<i64>,
    },
    Send(SendResult),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendResult {
    Delivered,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttemptState {
    Admitted,
    Dispatched,
    NotDispatched(Reason),
    Observed,
    Failed(Reason),
    Send(SendResult),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub id: AttemptId,
    pub delegation_id: DelegationId,
    pub control_version: u64,
    pub observation_seq: u64,
    pub kind: AttemptKind,
    pub target: String,
    pub admitted_at: i64,
    pub dispatched_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub state: AttemptState,
    pub conflicting_receipt: bool,
    #[serde(default)]
    pub(super) pipe: Option<Uuid>,
}

impl Attempt {
    pub(super) fn pending(&self) -> bool {
        matches!(
            self.state,
            AttemptState::Admitted | AttemptState::Dispatched
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    Waiting,
    Candidate,
    Paused(Reason),
    Revoked,
    Expired,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Progress {
    // Resuming changes the active binding, never the permissions needed to read earlier evidence.
    // An empty set means a legacy row has no complete history of agents.
    #[serde(default)]
    pub(super) history_agents: std::collections::BTreeSet<String>,
    mode: Mode,
    errors: u32,
    pub next_read: Option<i64>,
    pub reads_used: u32,
    pub observation: Option<Observation>,
    pub gap: Option<Gap>,
    pub(super) terminal_at: Option<i64>,
}

#[derive(Debug)]
pub struct Row {
    pub id: DelegationId,
    pub grant: Grant,
    pub binding: Binding,
    pub confirmed_at: i64,
    pub control_version: u64,
    pub observation_seq: u64,
    pub progress: Progress,
    pub latest: Option<Attempt>,
}

impl Row {
    pub(super) fn create(grant: Grant, binding: Binding, now: i64) -> Result<Self> {
        if grant.draft().session != binding.record().session {
            return Err(DelegationError::ScopeMismatch);
        }
        let grant = Grant::validate(grant.draft().clone(), now)?;
        let history_agents = [binding.record().handoff.agent_id.clone()].into();
        Ok(Self {
            id: DelegationId(Uuid::new_v4().to_string()),
            grant,
            binding,
            confirmed_at: now,
            control_version: 1,
            observation_seq: 0,
            latest: None,
            progress: Progress {
                history_agents,
                mode: Mode::Waiting,
                errors: 0,
                next_read: Some(now),
                reads_used: 0,
                observation: None,
                gap: None,
                terminal_at: None,
            },
        })
    }

    pub fn due(&self) -> Due {
        Due {
            id: self.id.clone(),
            control_version: self.control_version,
            observation_seq: self.observation_seq,
        }
    }

    pub fn remaining_reads(&self) -> u32 {
        self.grant
            .draft()
            .read_limit
            .saturating_sub(self.progress.reads_used)
    }

    pub fn remaining_sends(&self) -> u32 {
        u32::from(self.delivery() == Delivery::Unused)
    }

    pub fn delivery(&self) -> Delivery {
        let Some(send) = self.latest.as_ref().filter(|a| a.kind == AttemptKind::Send) else {
            return Delivery::Unused;
        };
        match send.state {
            AttemptState::Admitted | AttemptState::Dispatched => Delivery::Sending,
            AttemptState::NotDispatched(_) => Delivery::NotSent,
            AttemptState::Send(SendResult::Delivered) => Delivery::Delivered,
            AttemptState::Send(SendResult::Rejected) => Delivery::Rejected,
            AttemptState::Send(SendResult::Unknown)
            | AttemptState::Observed
            | AttemptState::Failed(_) => Delivery::Unknown,
        }
    }

    pub fn phase(&self) -> Phase {
        match self.progress.mode {
            Mode::Revoked => Phase::Revoked,
            Mode::Expired => Phase::Expired,
            Mode::Paused(_) => Phase::Paused,
            Mode::Candidate => Phase::Candidate,
            Mode::Waiting => match self.delivery() {
                Delivery::Sending => Phase::Sending,
                Delivery::Unused if self.pending() => Phase::Reading,
                Delivery::Unused => Phase::Waiting,
                _ => Phase::Completed,
            },
        }
    }

    pub fn reason(&self) -> Option<Reason> {
        match self.progress.mode {
            Mode::Paused(reason) => Some(reason),
            Mode::Revoked => Some(Reason::Revoked),
            Mode::Expired => Some(Reason::Expired),
            _ if self.delivery() == Delivery::Unknown => Some(Reason::UnknownOutcome),
            _ => self
                .progress
                .gap
                .as_ref()
                .filter(|gap| gap.end.is_none())
                .map(|gap| gap.reason),
        }
    }

    fn pending(&self) -> bool {
        self.latest.as_ref().is_some_and(Attempt::pending)
    }

    pub(super) fn due_at(&self) -> Option<i64> {
        let deadline = self.grant.draft().deadline;
        match self.phase() {
            Phase::Waiting => Some(self.progress.next_read.unwrap_or(deadline)),
            Phase::Candidate => self
                .progress
                .observation
                .as_ref()
                .map(|obs| obs.observed_at),
            Phase::Paused | Phase::Reading | Phase::Sending => Some(deadline),
            Phase::Revoked | Phase::Expired | Phase::Completed => None,
        }
    }

    fn gap(&mut self, start: i64, reason: Reason) {
        let start = self
            .progress
            .gap
            .as_ref()
            .filter(|gap| gap.end.is_none())
            .map_or(start, |gap| gap.start.min(start));
        self.progress.gap = Some(Gap {
            start,
            end: None,
            reason,
        });
    }

    pub(super) fn can_resume(&self, now: i64) -> Result<()> {
        if now >= self.grant.draft().deadline {
            return Err(DelegationError::InvalidDeadline);
        }
        if self.phase() != Phase::Paused || self.pending() {
            return Err(DelegationError::Conflict);
        }
        if self.remaining_reads() == 0 || self.remaining_sends() == 0 {
            return Err(DelegationError::InvalidBudget);
        }
        Ok(())
    }

    pub(super) fn control(
        &mut self,
        principal: &str,
        version: u64,
        command: Command,
        now: i64,
    ) -> Result<()> {
        if principal != self.binding.record().principal {
            return Err(DelegationError::ScopeMismatch);
        }
        if version != self.control_version {
            return Err(DelegationError::Conflict);
        }
        if self.progress.mode == Mode::Revoked && matches!(command, Command::Revoke) {
            return Ok(());
        }
        if self.progress.terminal_at.is_some() {
            return Err(DelegationError::Conflict);
        }
        if now >= self.grant.draft().deadline && !matches!(command, Command::Revoke) {
            return Err(DelegationError::InvalidDeadline);
        }
        self.progress.mode = match command {
            Command::Revoke => Mode::Revoked,
            Command::Pause(_) if matches!(self.progress.mode, Mode::Paused(_)) => {
                self.progress.mode
            }
            Command::Pause(reason) => {
                self.gap(now, reason);
                Mode::Paused(reason)
            }
            Command::Resume(binding) => {
                self.can_resume(now)?;
                if !self.binding.can_resume_with(&binding) {
                    return Err(DelegationError::ScopeMismatch);
                }
                if !self.progress.history_agents.is_empty() {
                    self.progress
                        .history_agents
                        .insert(binding.record().handoff.agent_id.clone());
                }
                self.binding = binding;
                Mode::Waiting
            }
        };
        self.control_version = self
            .control_version
            .checked_add(1)
            .ok_or(DelegationError::Conflict)?;
        Ok(())
    }

    pub(super) fn suspend(&mut self, reason: Reason, now: i64) -> Result<bool> {
        if self.progress.terminal_at.is_some() || matches!(self.progress.mode, Mode::Paused(_)) {
            return Ok(false);
        }
        self.gap(now, reason);
        self.progress.mode = Mode::Paused(reason);
        self.control_version = self
            .control_version
            .checked_add(1)
            .ok_or(DelegationError::Conflict)?;
        Ok(true)
    }

    pub(super) fn blocked(&mut self, reason: Reason, now: i64) -> Result<bool> {
        if self.progress.terminal_at.is_some() || matches!(self.progress.mode, Mode::Paused(_)) {
            return Ok(false);
        }
        if matches!(
            reason,
            Reason::Unavailable | Reason::Disconnected | Reason::RateLimited | Reason::Backoff
        ) {
            self.gap(now, reason);
            self.progress.errors = self.progress.errors.saturating_add(1);
            let previous = self.progress.next_read;
            self.schedule(now, previous);
            self.progress.mode = Mode::Waiting;
        } else {
            return self.suspend(reason, now);
        }
        Ok(true)
    }

    pub(super) fn claim(&mut self, kind: AttemptKind, now: i64) -> Option<Attempt> {
        if now >= self.grant.draft().deadline
            || self.pending()
            || self.remaining_sends() == 0
            || !self.due_at().is_some_and(|due| due <= now)
        {
            return None;
        }
        let target = match kind {
            AttemptKind::Read if self.phase() == Phase::Waiting && self.remaining_reads() > 0 => {
                self.progress.reads_used += 1;
                self.schedule(now, None);
                &self.binding.record().source_instance
            }
            AttemptKind::Send if self.phase() == Phase::Candidate => {
                self.progress.mode = Mode::Waiting;
                &self.binding.record().destination_instance
            }
            _ => return None,
        };
        let attempt = Attempt {
            id: AttemptId(Uuid::new_v4().to_string()),
            delegation_id: self.id.clone(),
            control_version: self.control_version,
            observation_seq: self.observation_seq,
            kind,
            target: target.clone(),
            admitted_at: now,
            dispatched_at: None,
            settled_at: None,
            state: AttemptState::Admitted,
            conflicting_receipt: false,
            pipe: None,
        };
        self.latest = Some(attempt.clone());
        Some(attempt)
    }

    fn schedule(&mut self, admitted_at: i64, retry_at: Option<i64>) {
        self.progress.next_read = next_read(
            admitted_at,
            self.grant.interval_ms(),
            self.progress.errors,
            retry_at,
            self.grant.draft().deadline,
        );
    }

    pub(super) fn dispatched(&mut self, attempt: &Attempt, now: i64) -> bool {
        if self.progress.mode != Mode::Waiting
            || now < attempt.admitted_at
            || now >= self.grant.draft().deadline
            || self.control_version != attempt.control_version
            || attempt.state != AttemptState::Admitted
            || self.latest.as_ref() != Some(attempt)
        {
            return false;
        }
        if let Some(current) = self.latest.as_mut() {
            current.state = AttemptState::Dispatched;
            current.dispatched_at = Some(now);
        }
        true
    }

    pub(super) fn settle(&mut self, id: &AttemptId, result: Settlement, now: i64) -> Result<bool> {
        let Some(mut attempt) = self.latest.clone().filter(|a| &a.id == id) else {
            return Ok(false);
        };
        // A local dispatch is durable even if the provider subsequently reports NotDispatched.
        if let Settlement::Failed { reason, retry_at } = result {
            if !attempt.pending() {
                return Ok(false);
            }
            let current = attempt.control_version == self.control_version
                && self.progress.mode == Mode::Waiting;
            let dispatched = attempt.dispatched_at.is_some();
            let failure = match (attempt.kind, dispatched) {
                (_, false) => Settlement::NotDispatched(match self.progress.mode {
                    Mode::Paused(reason) => reason,
                    Mode::Revoked => Reason::Revoked,
                    Mode::Expired => Reason::Expired,
                    _ if now >= self.grant.draft().deadline => Reason::Expired,
                    _ if !current => Reason::Conflict,
                    _ => reason,
                }),
                (AttemptKind::Read, true) => Settlement::Retry { reason, retry_at },
                (AttemptKind::Send, true) => Settlement::Send(SendResult::Unknown),
            };
            self.settle(id, failure, now)?;
            if current
                && matches!(
                    reason,
                    Reason::Forbidden
                        | Reason::InvalidSnapshot
                        | Reason::ClockRollback
                        | Reason::BindingChanged
                )
            {
                self.blocked(reason, now)?;
            } else if !dispatched
                && attempt.kind == AttemptKind::Read
                && (current || matches!(self.progress.mode, Mode::Paused(_)))
            {
                self.progress.errors = self.progress.errors.saturating_add(1);
                self.schedule(attempt.admitted_at, retry_at);
            }
            return Ok(true);
        }
        if attempt.dispatched_at.is_none() && !matches!(result, Settlement::NotDispatched(_)) {
            return Ok(false);
        }
        if !attempt.pending() {
            match (attempt.state, &result) {
                (
                    AttemptState::Send(SendResult::Unknown),
                    Settlement::Send(SendResult::Delivered | SendResult::Rejected),
                ) => (),
                (AttemptState::Send(old), Settlement::Send(new))
                    if old != *new && *new != SendResult::Unknown =>
                {
                    attempt.conflicting_receipt = true;
                    self.latest = Some(attempt);
                    return Ok(false);
                }
                _ => return Ok(false),
            }
        }
        let current =
            attempt.control_version == self.control_version && self.progress.mode == Mode::Waiting;
        if let (AttemptKind::Read, Settlement::Retry { retry_at, .. }) = (attempt.kind, &result) {
            if current || matches!(self.progress.mode, Mode::Paused(_)) {
                self.progress.errors = self.progress.errors.saturating_add(1);
                self.schedule(attempt.admitted_at, *retry_at);
            }
        }
        attempt.state = match (attempt.kind, result) {
            (_, Settlement::NotDispatched(reason)) if attempt.state == AttemptState::Admitted => {
                if current && attempt.kind == AttemptKind::Read {
                    self.gap(attempt.admitted_at, reason);
                }
                AttemptState::NotDispatched(reason)
            }
            (AttemptKind::Read, Settlement::Observed(_) | Settlement::Retry { .. })
                if attempt.dispatched_at.is_some_and(|at| now < at) =>
            {
                if current {
                    self.blocked(Reason::ClockRollback, now)?;
                }
                AttemptState::Failed(Reason::ClockRollback)
            }
            (AttemptKind::Read, Settlement::Observed(snapshot)) => {
                if !snapshot.in_scope(self.grant.draft()) {
                    return Err(DelegationError::ScopeMismatch);
                }
                if current && now < self.grant.draft().deadline {
                    self.progress.errors = 0;
                    self.schedule(attempt.admitted_at, None);
                    self.progress.observation = Some(Observation {
                        observed_at: now,
                        head: snapshot.head().into(),
                        run: snapshot.run().into(),
                        check: snapshot.check().clone(),
                    });
                    if let Some(gap) = &mut self.progress.gap {
                        gap.end.get_or_insert(now);
                    }
                    if snapshot.matches(&self.grant) {
                        self.progress.mode = Mode::Candidate;
                    }
                }
                AttemptState::Observed
            }
            (AttemptKind::Read, Settlement::Retry { reason, .. }) => {
                if current {
                    self.gap(attempt.admitted_at, reason);
                }
                AttemptState::Failed(reason)
            }
            (_, Settlement::TransferRefused) if attempt.state == AttemptState::Dispatched => {
                if current && attempt.kind == AttemptKind::Read {
                    self.gap(attempt.admitted_at, Reason::Unavailable);
                }
                AttemptState::NotDispatched(Reason::Unavailable)
            }
            (AttemptKind::Send, Settlement::Send(result)) => AttemptState::Send(result),
            _ => return Ok(false),
        };
        attempt.settled_at = Some(now);
        self.latest = Some(attempt);
        Ok(true)
    }

    pub(super) fn recover(&mut self, now: i64) -> bool {
        if let Some(attempt) = self.latest.as_mut().filter(|a| a.pending()) {
            attempt.settled_at = Some(now);
            attempt.state = match attempt.kind {
                AttemptKind::Read => AttemptState::Failed(Reason::Restarted),
                AttemptKind::Send => AttemptState::Send(SendResult::Unknown),
            };
            if attempt.kind == AttemptKind::Read && self.progress.mode == Mode::Waiting {
                let start = attempt.admitted_at;
                self.gap(start, Reason::Restarted);
            }
        } else if self.progress.mode == Mode::Candidate {
            self.progress.mode = Mode::Waiting;
            self.gap(now, Reason::Restarted);
        } else if let Some(due) = self.progress.next_read.filter(|&due| {
            due < now
                && self.phase() == Phase::Waiting
                && self
                    .progress
                    .gap
                    .as_ref()
                    .is_none_or(|gap| gap.end.is_some())
        }) {
            // The first missed read is known. The time the process stopped is not.
            self.gap(due, Reason::Restarted);
        } else {
            return self.progress.terminal_at.is_none() && now >= self.grant.draft().deadline;
        }
        true
    }

    pub(super) fn finish(&mut self, now: i64, background: bool) -> Result<()> {
        if background
            && self.progress.terminal_at.is_none()
            && !matches!(self.progress.mode, Mode::Paused(_))
        {
            self.observation_seq = self
                .observation_seq
                .checked_add(1)
                .ok_or(DelegationError::Conflict)?;
        }
        if self.progress.terminal_at.is_none()
            && self.progress.mode != Mode::Revoked
            && now >= self.grant.draft().deadline
        {
            self.progress.mode = Mode::Expired;
        }
        if self.phase() == Phase::Waiting && self.remaining_reads() == 0 {
            self.progress.mode = Mode::Paused(Reason::BudgetExhausted);
        }
        if matches!(
            self.phase(),
            Phase::Completed | Phase::Revoked | Phase::Expired
        ) {
            self.progress.terminal_at.get_or_insert(now);
        }
        Ok(())
    }
}
