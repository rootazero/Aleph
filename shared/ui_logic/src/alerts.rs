//! Connection-local Panel projection for Gateway system alerts.

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertLevel {
    None,
    Info,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SystemAlert {
    pub key: String,
    pub level: AlertLevel,
    pub count: Option<u32>,
    pub message: Option<String>,
}

/// `None` means the same alert key was cleared by Core.
pub fn alert_event<'a>(topic: &'a str, data: &Value) -> Option<(&'a str, Option<SystemAlert>)> {
    let key = topic
        .strip_prefix("alerts.")
        .filter(|key| !key.is_empty())?;
    let alert = data
        .get("severity")
        .and_then(Value::as_str)
        .map(|severity| {
            let level = match severity {
                "info" => AlertLevel::Info,
                "warning" => AlertLevel::Warning,
                "error" | "critical" => AlertLevel::Critical,
                _ => AlertLevel::None,
            };
            SystemAlert {
                key: key.to_owned(),
                level,
                count: data
                    .get("count")
                    .and_then(Value::as_u64)
                    .map(|count| count as u32),
                message: data
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        });
    Some((key, alert))
}

fn is_visible(alert: &SystemAlert, dismissed: &HashSet<String>) -> bool {
    alert.level != AlertLevel::None && !dismissed.contains(&alert.key)
}

/// Display active alerts by severity, with stable order within a severity.
pub fn visible_alerts(
    alerts: &HashMap<String, SystemAlert>,
    dismissed: &HashSet<String>,
) -> Vec<SystemAlert> {
    let mut visible: Vec<_> = alerts
        .values()
        .filter(|alert| is_visible(alert, dismissed))
        .cloned()
        .collect();
    visible.sort_by(|left, right| {
        right
            .level
            .cmp(&left.level)
            .then_with(|| left.key.cmp(&right.key))
    });
    visible
}

pub fn unread_count(alerts: &HashMap<String, SystemAlert>, dismissed: &HashSet<String>) -> usize {
    alerts
        .values()
        .filter(|alert| is_visible(alert, dismissed))
        .count()
}

#[derive(Default)]
pub struct AlertProjection {
    alerts: HashMap<String, SystemAlert>,
    dismissed: HashSet<String>,
}

impl AlertProjection {
    pub fn receive(&mut self, topic: &str, data: &Value) -> bool {
        let Some((key, alert)) = alert_event(topic, data) else {
            return false;
        };
        match alert {
            Some(alert) if self.alerts.get(key) == Some(&alert) => false,
            Some(alert) => {
                self.alerts.insert(key.to_owned(), alert);
                true
            }
            None => self.alerts.remove(key).is_some(),
        }
    }

    pub fn dismiss(&mut self, key: &str) {
        if self.alerts.contains_key(key) {
            self.dismissed.insert(key.to_owned());
        }
    }

    pub fn dismiss_all(&mut self) {
        self.dismissed.extend(self.alerts.keys().cloned());
    }

    pub fn visible(&self) -> Vec<SystemAlert> {
        visible_alerts(&self.alerts, &self.dismissed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_orders_dismisses_and_clears_alerts() {
        let mut view = AlertProjection::default();
        assert!(!view.receive("other.warning", &json!({"severity":"warning"})));
        assert!(view.receive(
            "alerts.system.health",
            &json!({"severity":"warning","message":"Warning"})
        ));
        assert!(view.receive(
            "alerts.system.shutdown",
            &json!({"severity":"error","count":2})
        ));
        assert!(!view.receive(
            "alerts.system.shutdown",
            &json!({"severity":"error","count":2})
        ));
        assert_eq!(view.visible()[0].key, "system.shutdown");
        view.dismiss("system.shutdown");
        assert_eq!(view.visible()[0].key, "system.health");
        assert!(view.receive("alerts.system.health", &json!({})));
        assert!(view.visible().is_empty());
        assert!(AlertProjection::default().visible().is_empty());
    }
}
