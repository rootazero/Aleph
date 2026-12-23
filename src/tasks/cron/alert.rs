use crate::gateway::i18n::Locale;
use crate::tasks::cron::config::{CronJob, DeliveryTargetConfig, FailureAlertConfig};
use crate::tasks::shared::alert::FailureStreak;
use aleph_i18n::notifications;

/// Preserve the original English alert API for callers without a run snapshot.
#[must_use]
pub fn should_send_alert(
    job: &CronJob,
    alert_config: &FailureAlertConfig,
    now_ms: i64,
) -> Option<String> {
    failure_message(job, alert_config, now_ms, false, Locale::En)
}

/// Permanent failures bypass the shared threshold and cooldown.
pub(super) fn failure_message(
    job: &CronJob,
    alert_config: &FailureAlertConfig,
    now_ms: i64,
    permanent: bool,
    locale: Locale,
) -> Option<String> {
    let streak = FailureStreak {
        consecutive_errors: job.state.consecutive_errors,
        last_alert_at_ms: job.state.last_failure_alert_at_ms,
        last_error: job.state.last_error.as_deref(),
    };
    if !permanent && !streak.is_due(alert_config, now_ms) {
        return None;
    }
    // Memory is model input. Keep the diagnostic independent of UI settings.
    if matches!(alert_config.target, DeliveryTargetConfig::Memory { .. }) {
        return Some(streak.last_error.unwrap_or("unknown").to_owned());
    }
    let error = streak.last_error.map_or_else(
        || notifications::cron_error_unknown(locale.0),
        str::to_owned,
    );
    Some(if permanent {
        notifications::cron_permanent_failure(locale.0, &error, &job.id, &job.name)
    } else {
        notifications::cron_failure(
            locale.0,
            &streak.consecutive_errors.to_string(),
            &error,
            &job.id,
            &job.name,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::cron::config::ScheduleKind;

    fn make_test_job(id: &str) -> CronJob {
        let mut job = CronJob::new(
            id.to_string(),
            "agent".to_string(),
            "prompt".to_string(),
            ScheduleKind::Every {
                every_ms: 60_000,
                anchor_ms: None,
            },
        );
        job.id = id.to_string();
        job
    }

    fn make_alert_config() -> FailureAlertConfig {
        FailureAlertConfig {
            after: 2,
            cooldown_ms: 3_600_000,
            target: DeliveryTargetConfig::Webhook {
                url: "https://example.com".to_string(),
                method: None,
                headers: None,
            },
        }
    }

    #[test]
    fn i18n_cron_memory_keeps_raw_diagnostic_in_both_languages() {
        let mut job = make_test_job("memory-job");
        job.state.consecutive_errors = 3;
        job.state.last_error = Some("upstream {name} <error>".into());
        let mut config = make_alert_config();
        config.target = DeliveryTargetConfig::Memory {
            tags: vec![],
            importance: None,
        };
        for permanent in [false, true] {
            let content = [Locale::Zh, Locale::En].map(|locale| {
                let message = failure_message(&job, &config, 0, permanent, locale).unwrap();
                let payload = crate::tasks::shared::alert::failure_alert_payload(
                    "cron",
                    &job.name,
                    &job.id,
                    &message,
                    Some(locale.tag().into()),
                );
                crate::tasks::shared::targets::memory_content(&payload)
            });
            assert_eq!(content[0], content[1]);
            assert!(content[0].ends_with(": upstream {name} <error>"));
        }
    }

    #[test]
    fn i18n_cron_alert_keeps_error_and_name_verbatim() {
        let mut job = make_test_job("job-2");
        job.name = "<daily>{error}".into();
        job.state.last_error = Some("upstream {name}".into());
        let msg = failure_message(&job, &make_alert_config(), 0, true, Locale::Zh).unwrap();
        assert!(msg.contains("不再重试"));
        assert!(msg.contains("<daily>{error}"));
        assert!(msg.contains("upstream {name}"));
    }

    #[test]
    fn no_alert_below_threshold() {
        let mut job = make_test_job("job-1");
        job.state.consecutive_errors = 1;
        let config = make_alert_config();
        assert!(should_send_alert(&job, &config, 1_000_000).is_none());
    }

    #[test]
    fn alert_at_threshold() {
        let mut job = make_test_job("job-2");
        job.state.consecutive_errors = 2;
        job.state.last_error = Some("connection timeout".to_string());
        let config = make_alert_config();

        let msg = should_send_alert(&job, &config, 1_000_000);
        assert!(msg.is_some());
        let msg = msg.unwrap();
        assert!(msg.contains("job-2"));
        assert!(msg.contains("2 times"));
        assert!(msg.contains("connection timeout"));
    }

    #[test]
    fn alert_respects_cooldown() {
        let mut job = make_test_job("job-3");
        job.state.consecutive_errors = 5;
        job.state.last_error = Some("server error".to_string());
        job.state.last_failure_alert_at_ms = Some(1_000_000);
        let config = make_alert_config();

        // Within cooldown (1h = 3_600_000ms)
        assert!(should_send_alert(&job, &config, 2_000_000).is_none());

        // After cooldown
        let msg = should_send_alert(&job, &config, 5_000_000);
        assert!(msg.is_some());
    }
}
