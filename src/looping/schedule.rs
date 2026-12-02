//! Time calculations for session wakeups, shared with Gateway cron.

use chrono::{DateTime, Utc};

use super::Cadence;
use crate::tasks::shared::schedule::{compute_next_cron, compute_next_every};

/// Evaluate the first eligible future slot. Fixed clocks stay on their
/// registration grid. Adaptive clocks start counting from the latest outcome.
pub(crate) fn next_after(cadence: &Cadence, anchor_ms: u64, now_ms: u64) -> Option<u64> {
    match cadence {
        Cadence::Fixed { interval_ms } => compute_next_every(
            i64::try_from(now_ms.checked_add(1)?).ok()?,
            i64::try_from(*interval_ms).ok()?,
            i64::try_from(anchor_ms).ok()?,
            None,
        )
        .and_then(|next| u64::try_from(next).ok()),
        Cadence::ModelPaced { fallback_ms } => now_ms.checked_add(*fallback_ms),
        Cadence::Calendar {
            expression,
            timezone,
        } => calendar_next(expression, timezone.as_deref(), now_ms)
            .ok()
            .flatten(),
        Cadence::Event { .. }
        | Cadence::Process { .. }
        | Cadence::Workflow { .. }
        | Cadence::Batch { .. } => None,
    }
}

pub(crate) fn calendar_next(
    expression: &str,
    timezone: Option<&str>,
    now_ms: u64,
) -> Result<Option<u64>, String> {
    let now = i64::try_from(now_ms)
        .ok()
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .ok_or("Session wakeup clock is out of range")?;
    compute_next_cron(expression, timezone, now)
        .map(|next| next.and_then(|milliseconds| u64::try_from(milliseconds).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_calendar_and_adaptive_use_eligible_future_slots() {
        let fixed = Cadence::Fixed {
            interval_ms: 60_000,
        };
        assert_eq!(next_after(&fixed, 2_500, 2_500), Some(62_500));
        assert_eq!(next_after(&fixed, 2_500, 122_500), Some(182_500));
        assert_eq!(next_after(&fixed, 2_500, 125_000), Some(182_500));

        let adaptive = Cadence::ModelPaced {
            fallback_ms: 600_000,
        };
        assert_eq!(next_after(&adaptive, 2_500, 125_000), Some(725_000));

        let calendar = Cadence::Calendar {
            expression: "0 0 9 * * *".into(),
            timezone: Some("America/New_York".into()),
        };
        let utc = |timestamp: &str| {
            timestamp
                .parse::<DateTime<Utc>>()
                .unwrap()
                .timestamp_millis() as u64
        };
        assert_eq!(
            next_after(&calendar, 0, utc("2026-03-07T14:00:00Z")),
            Some(utc("2026-03-08T13:00:00Z"))
        );
        assert!(calendar_next("0 0 9 * * *", Some("America/Unknown"), 0).is_err());
    }
}
