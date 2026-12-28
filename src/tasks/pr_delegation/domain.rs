use crate::scope::ScopeId;
use crate::session::events::RunHandoff;
use aleph_protocol::pr_delegation::{Check, Draft};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DelegationError {
    #[error("invalid PR delegation confirmation")]
    InvalidConfirmation,
    #[error("PR delegation binding changed")]
    BindingChanged,
    #[error("invalid PR delegation target")]
    InvalidTarget,
    #[error("PR delegation requires a positive read budget")]
    InvalidBudget,
    #[error("PR delegation deadline has passed or is out of range")]
    InvalidDeadline,
    #[error("invalid PR check snapshot")]
    InvalidSnapshot,
    #[error("PR check snapshot is outside the granted scope")]
    ScopeMismatch,
    /// The local dispatch record is durable. Even a wire refusal must settle that record.
    #[error("PR read failed after dispatch admission: {reason:?}")]
    ReadFailed {
        reason: aleph_protocol::pr_delegation::Reason,
        retry_at: Option<i64>,
        not_dispatched: bool,
    },
    #[error("PR delegation service temporarily unavailable")]
    Unavailable,
    #[error("PR delegation version or operation conflict")]
    Conflict,
    #[error("PR delegation not found")]
    NotFound,
    #[error("unsupported PR delegation schema version")]
    UnsupportedVersion,
    #[error("invalid persisted PR delegation row")]
    InvalidRow,
    #[error("PR delegation storage busy")]
    StorageBusy,
    #[error("PR delegation simulation read ceiling reached")]
    SimulationLimit,
    #[error("PR delegation service stopping")]
    Stopping,
    #[error("PR delegation storage error: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, DelegationError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Binding(BindingRecord);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BindingRecord {
    pub(super) principal: String,
    pub(super) scope: ScopeId,
    pub(super) session: String,
    pub(super) handoff: RunHandoff,
    pub(super) agent_stamp: uuid::Uuid,
    pub(super) source_instance: String,
    pub(super) source_version: u64,
    pub(super) recipient: String,
    pub(super) destination_instance: String,
    pub(super) destination_version: u64,
}

impl Binding {
    pub(super) fn restore(record: BindingRecord) -> Result<Self> {
        if record.principal != record.handoff.owner_user_id
            || [
                &record.principal,
                &record.session,
                &record.handoff.agent_id,
                &record.source_instance,
                &record.recipient,
                &record.destination_instance,
            ]
            .iter()
            .any(|value| !valid_identifier(value))
        {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(Self(record))
    }

    pub(super) fn record(&self) -> &BindingRecord {
        &self.0
    }

    pub(super) fn can_resume_with(&self, other: &Self) -> bool {
        let old = &self.0.handoff;
        let new = &other.0.handoff;
        if (new.agent_id == old.agent_id && self.0.agent_stamp != other.0.agent_stamp)
            || new.revision < old.revision
            || (new.revision == old.revision && new.agent_id != old.agent_id)
        {
            return false;
        }
        let mut expected = self.0.clone();
        expected.handoff = other.0.handoff.clone();
        expected.agent_stamp = other.0.agent_stamp;
        expected == other.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Grant {
    draft: Draft,
    interval_ms: i64,
}

pub(super) fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && value.trim() == value
        && !value.contains(char::is_control)
}

impl Grant {
    pub fn validate(draft: Draft, now: i64) -> Result<Self> {
        if draft.pr == 0
            || [
                &draft.session,
                &draft.source,
                &draft.account,
                &draft.repository,
                &draft.step,
                &draft.destination,
            ]
            .iter()
            .any(|value| !valid_identifier(value))
        {
            return Err(DelegationError::InvalidTarget);
        }
        if draft.read_limit == 0 {
            return Err(DelegationError::InvalidBudget);
        }
        let remaining = draft
            .deadline
            .checked_sub(now)
            .filter(|&ms| ms > 0)
            .ok_or(DelegationError::InvalidDeadline)?;
        let interval_ms = 1 + (remaining - 1) / i64::from(draft.read_limit);
        Ok(Self {
            draft,
            interval_ms: interval_ms.max(60_000),
        })
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    pub fn interval_ms(&self) -> i64 {
        self.interval_ms
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Report {
    account: String,
    repository: String,
    pr: u32,
    head: String,
    run: String,
    #[serde(flatten)]
    check: Check,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    source: String,
    report: Report,
}

impl Snapshot {
    pub fn parse(grant: &Grant, value: serde_json::Value) -> Result<Self> {
        let report: Report =
            serde_json::from_value(value).map_err(|_| DelegationError::InvalidSnapshot)?;
        if !valid_identifier(&report.head)
            || !valid_identifier(&report.run)
            || matches!(&report.check, Check::Failed { failed_step } if !valid_identifier(failed_step))
        {
            return Err(DelegationError::InvalidSnapshot);
        }
        let snapshot = Self {
            source: grant.draft.source.clone(),
            report,
        };
        if !snapshot.in_scope(&grant.draft) {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(snapshot)
    }

    pub(super) fn in_scope(&self, draft: &Draft) -> bool {
        self.source == draft.source
            && self.report.account == draft.account
            && self.report.repository == draft.repository
            && self.report.pr == draft.pr
    }

    pub fn matches(&self, grant: &Grant) -> bool {
        self.in_scope(&grant.draft)
            && matches!(&self.report.check, Check::Failed { failed_step } if failed_step == &grant.draft.step)
    }

    pub fn head(&self) -> &str {
        &self.report.head
    }

    pub fn run(&self) -> &str {
        &self.report.run
    }

    pub fn check(&self) -> &Check {
        &self.report.check
    }
}

#[cfg(test)]
mod tests {
    use super::super::schedule::next_read;
    use super::*;
    use serde_json::json;

    fn draft() -> Draft {
        Draft {
            session: "S".into(),
            source: "checks".into(),
            account: "A".into(),
            repository: "example/app".into(),
            pr: 412,
            step: "unit-test".into(),
            deadline: 3_600_000,
            read_limit: 12,
            destination: "inbox-a".into(),
        }
    }

    fn failed() -> serde_json::Value {
        json!({"account": "A", "repository": "example/app", "pr": 412,
            "head": "h2", "run": "r2", "status": "failed", "failed_step": "unit-test"})
    }

    #[test]
    fn step_and_budget() {
        let grant = Grant::validate(draft(), 0).unwrap();
        assert_eq!(grant.interval_ms(), 300_000);
        assert!(Snapshot::parse(&grant, failed()).unwrap().matches(&grant));
        let mut value = failed();
        value["failed_step"] = json!("unit-test-other");
        let other_step = Snapshot::parse(&grant, value).unwrap();
        assert!(!other_step.matches(&grant));
        assert_eq!(
            next_read(0, 300_000, 1, Some(1_200_000), 3_600_000),
            Some(1_200_000)
        );
        assert_eq!(next_read(3_300_000, 300_000, 0, None, 3_600_000), None);
    }

    #[test]
    fn follows_latest_head_and_run_without_a_previous_success() {
        let grant = Grant::validate(draft(), 0).unwrap();
        for (head, run) in [("h2", "r2"), ("h1", "r3"), ("h1", "r4")] {
            let mut value = failed();
            value["head"] = json!(head);
            value["run"] = json!(run);
            let observed = Snapshot::parse(&grant, value).unwrap();
            assert!(observed.matches(&grant));
            assert_eq!((observed.head(), observed.run()), (head, run));
        }
    }

    #[test]
    fn a_snapshot_does_not_transfer_to_another_source_or_object() {
        let grant = Grant::validate(draft(), 0).unwrap();
        let snapshot = Snapshot::parse(&grant, failed()).unwrap();
        for other in [
            Draft {
                source: "other".into(),
                ..draft()
            },
            Draft {
                account: "B".into(),
                ..draft()
            },
            Draft { pr: 413, ..draft() },
            Draft {
                repository: "example/other".into(),
                ..draft()
            },
        ] {
            assert!(!snapshot.matches(&Grant::validate(other, 0).unwrap()));
        }
    }

    #[test]
    fn non_failures_cannot_report_a_failed_step() {
        let grant = Grant::validate(draft(), 0).unwrap();
        for status in ["pending", "running", "passed"] {
            let mut value = failed();
            value["status"] = json!(status);
            assert!(Snapshot::parse(&grant, value.clone()).is_err());
            value.as_object_mut().unwrap().remove("failed_step");
            assert!(!Snapshot::parse(&grant, value).unwrap().matches(&grant));
        }
    }

    #[test]
    fn rejects_incomplete_malformed_and_out_of_scope_snapshots() {
        let grant = Grant::validate(draft(), 0).unwrap();
        for field in failed().as_object().unwrap().keys() {
            let mut value = failed();
            value.as_object_mut().unwrap().remove(field);
            assert!(Snapshot::parse(&grant, value).is_err(), "missing {field}");
        }
        for (field, replacement) in [
            ("account", json!("B")),
            ("repository", json!("example/other")),
            ("pr", json!(413)),
            ("pr", json!("412")),
            ("status", json!("unknown")),
            ("failed_step", json!(null)),
            ("failed_step", json!("  ")),
            ("run", json!("")),
            ("head", json!("h".repeat(1025))),
            ("head", json!("h2\n")),
            ("source", json!("other")),
        ] {
            let mut value = failed();
            value[field] = replacement;
            assert!(Snapshot::parse(&grant, value).is_err(), "{field}");
        }
    }

    #[test]
    fn grants_require_a_complete_target_and_finite_future_budget() {
        for invalid in [
            Draft {
                read_limit: 0,
                ..draft()
            },
            Draft {
                deadline: 0,
                ..draft()
            },
            Draft {
                deadline: -1,
                ..draft()
            },
            Draft { pr: 0, ..draft() },
            Draft {
                step: "  ".into(),
                ..draft()
            },
            Draft {
                step: "s".repeat(1025),
                ..draft()
            },
            Draft {
                account: "".into(),
                ..draft()
            },
            Draft {
                source: "".into(),
                ..draft()
            },
            Draft {
                session: "".into(),
                ..draft()
            },
            Draft {
                repository: "".into(),
                ..draft()
            },
            Draft {
                destination: "".into(),
                ..draft()
            },
        ] {
            assert!(Grant::validate(invalid, 0).is_err());
        }
        assert!(Grant::validate(draft(), i64::MIN).is_err());
        let grant = Grant::validate(draft(), 1).unwrap();
        assert_eq!(grant.interval_ms(), 300_000);
        assert_eq!(
            Grant::validate(draft(), 3_599_999).unwrap().interval_ms(),
            60_000
        );
        let long = Draft {
            deadline: i64::MAX,
            read_limit: 2,
            ..draft()
        };
        assert_eq!(Grant::validate(long, 0).unwrap().interval_ms(), 1_i64 << 62);
    }

    #[test]
    fn budget_sensitivity_for_two_minute_failures() {
        let hits = [6, 12, 24, 60].map(|read_limit| {
            let grant = Grant::validate(
                Draft {
                    read_limit,
                    ..draft()
                },
                0,
            )
            .unwrap();
            let reads: Vec<_> = std::iter::successors(Some(0), |last| {
                next_read(*last, grant.interval_ms(), 0, None, 3_600_000)
            })
            .take(read_limit as usize)
            .collect();
            (0..3600)
                .filter(|second| {
                    let start = second * 1000;
                    reads.iter().any(|&t| start <= t && t < start + 120_000)
                })
                .count()
        });
        assert_eq!(hits, [601, 1321, 2761, 3541]);
    }
}
