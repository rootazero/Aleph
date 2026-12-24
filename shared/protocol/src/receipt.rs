//! Stable wire codes for user-facing failure receipts.
//!
//! One source for the classification both halves of the system already need:
//! the server picks a bucket (`gateway::i18n::ReceiptKind`) and puts its code
//! on `StreamEvent::RunError.error_code`; the Panel has to render that bucket.
//!
//! Before this module existed the Panel did not read the code at all — it
//! lower-cased the message and keyword-matched its way to a *second*, smaller
//! taxonomy with no bucket for `CANCELLED`, `AGENT_BUSY`, `AUTH`, or
//! `SPEND_EXHAUSTED`. That is the same defect the server deleted from
//! `inbound_router::executor` (re-classifying an already-typed error from its
//! string), one crate over.
//!
//! Living here rather than in either side is what makes a rename a compile
//! error instead of a silent reclassification: `aleph-protocol` is depended on
//! by both `alephcore` and `aleph-panel`.

use serde::{Deserialize, Serialize};

/// A user-facing failure bucket, as carried on the wire.
///
/// The `as_wire` strings are API. New variants may be added; **existing
/// spellings may never change** — a shipped client switches on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReceiptCode {
    /// The run exceeded its wall-clock budget.
    Timeout,
    /// The user (or an `Interrupt`-mode message) stopped the run.
    Cancelled,
    /// The session was busy and the message could not be steered or queued —
    /// including a queued message rejected at the lane cap or timed out
    /// waiting.
    AgentBusy,
    /// Every provider in the chain reported rate limiting.
    RateLimited,
    /// Credential rejected (401 / invalid API key). Retrying will not help,
    /// so a surface that renders this as "try again" is actively misleading.
    Auth,
    /// Network / upstream outage across the whole provider chain.
    ProvidersUnreachable,
    /// Anything else. Deliberately opaque — the raw chain stays in the server
    /// log and never reaches the wire.
    Failed,
    /// A spend ceiling was reached.
    SpendExhausted,
}

impl ReceiptCode {
    /// Every variant. Both sides derive their reconciliation expectations from
    /// this rather than restating a literal list, so a new bucket cannot be
    /// added on one side only.
    pub const ALL: &'static [Self] = &[
        Self::Timeout,
        Self::Cancelled,
        Self::AgentBusy,
        Self::RateLimited,
        Self::Auth,
        Self::ProvidersUnreachable,
        Self::Failed,
        Self::SpendExhausted,
    ];

    /// The stable wire spelling. **Never rename an existing one.**
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Timeout => "TIMEOUT",
            Self::Cancelled => "CANCELLED",
            Self::AgentBusy => "AGENT_BUSY",
            Self::RateLimited => "RATE_LIMITED",
            Self::Auth => "AUTH",
            Self::ProvidersUnreachable => "PROVIDERS_UNREACHABLE",
            Self::Failed => "FAILED",
            Self::SpendExhausted => "SPEND_EXHAUSTED",
        }
    }

    /// Parse a wire code. `None` for anything this build does not know —
    /// a newer core may send a bucket an older client has never heard of, and
    /// guessing is what this module exists to stop.
    #[must_use]
    pub fn from_wire(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_wire() == s)
    }
}

/// Only ambiguous buckets need a display identifier alongside the legacy error.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptDisplay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "read_optional_args",
        skip_serializing_if = "Option::is_none"
    )]
    pub message_args: Option<ReceiptArgs>,
}

// Unsupported display metadata must not discard the terminal event or its text.
fn read_optional_args<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ReceiptArgs>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Spend receipts never carry the source error, tool arguments, or identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptArgs {
    pub reset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
}

impl ReceiptDisplay {
    /// Unknown or incomplete metadata leaves the original diagnostic intact.
    pub fn render(&self, code: Option<&str>, locale: aleph_i18n::Locale) -> Option<String> {
        use aleph_i18n::errors;
        use ReceiptCode as C;
        Some(match (C::from_wire(code?)?, self.message_id.as_deref()) {
            (C::Timeout, None) => errors::receipt_timeout(locale),
            (C::Cancelled, None) => errors::receipt_cancelled(locale),
            (C::AgentBusy, None) => errors::receipt_agent_busy(locale),
            (C::RateLimited, None) => errors::receipt_rate_limited(locale),
            (C::Auth, None) => errors::receipt_auth(locale),
            (C::ProvidersUnreachable, None) => errors::receipt_unreachable(locale),
            (C::Failed, Some("errors.receipt_resume_refused")) => {
                errors::receipt_resume_refused(locale)
            }
            (C::Failed, Some("errors.receipt_resume_pending")) => {
                errors::receipt_resume_pending(locale)
            }
            (C::Failed, Some("errors.receipt_failed")) => errors::receipt_failed(locale),
            (C::Failed, Some("errors.receipt_delivery_unconfirmed")) => {
                errors::receipt_delivery_unconfirmed(locale)
            }
            (C::SpendExhausted, Some("errors.receipt_total")) => {
                errors::receipt_total(locale, &self.message_args.as_ref()?.reset)
            }
            (C::SpendExhausted, Some("errors.receipt_per_user")) => {
                let args = self.message_args.as_ref()?;
                errors::receipt_per_user(
                    locale,
                    args.limit.as_deref()?,
                    &args.reset,
                    args.spent.as_deref()?,
                )
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire strings are API — a client switches on them. Renaming one
    /// silently reclassifies every error of that kind on every surface that
    /// has already shipped.
    #[test]
    fn wire_spellings_are_frozen() {
        assert_eq!(ReceiptCode::Timeout.as_wire(), "TIMEOUT");
        assert_eq!(ReceiptCode::Cancelled.as_wire(), "CANCELLED");
        assert_eq!(ReceiptCode::AgentBusy.as_wire(), "AGENT_BUSY");
        assert_eq!(ReceiptCode::RateLimited.as_wire(), "RATE_LIMITED");
        assert_eq!(ReceiptCode::Auth.as_wire(), "AUTH");
        // NOTE the asymmetry: the variant is `ProvidersUnreachable` and the
        // wire code is `PROVIDERS_UNREACHABLE`, but the server-side variant it
        // mirrors is named `Unreachable`. The wire string is the contract.
        assert_eq!(
            ReceiptCode::ProvidersUnreachable.as_wire(),
            "PROVIDERS_UNREACHABLE"
        );
        assert_eq!(ReceiptCode::Failed.as_wire(), "FAILED");
        assert_eq!(ReceiptCode::SpendExhausted.as_wire(), "SPEND_EXHAUSTED");
    }

    /// `ALL` is what both sides derive their expectations from, so a variant
    /// missing from it is a variant no reconciliation test can see.
    #[test]
    fn all_covers_every_variant_and_round_trips() {
        assert_eq!(ReceiptCode::ALL.len(), 8);
        for code in ReceiptCode::ALL {
            assert_eq!(
                ReceiptCode::from_wire(code.as_wire()),
                Some(*code),
                "{} does not round-trip",
                code.as_wire()
            );
        }
        assert_eq!(ReceiptCode::from_wire("NOT_A_CODE"), None);
    }
}

#[cfg(test)]
mod i18n_delivery {
    use super::*;
    use crate::events::StreamEvent;
    use aleph_i18n::Locale;

    #[test]
    fn resume_receipts_distinguish_denial_from_a_pending_check() {
        for (id, english, chinese) in [
            (
                "errors.receipt_resume_refused",
                "You do not have permission to resume this message.",
                "没有权限恢复这条消息。",
            ),
            (
                "errors.receipt_resume_pending",
                "Could not verify access. The message is still queued.",
                "暂时无法确认权限，消息仍在队列中。",
            ),
        ] {
            let receipt = ReceiptDisplay {
                message_id: Some(id.into()),
                message_args: None,
            };
            assert_eq!(
                receipt.render(Some("FAILED"), Locale::En).as_deref(),
                Some(english)
            );
            assert_eq!(
                receipt.render(Some("FAILED"), Locale::ZhHans).as_deref(),
                Some(chinese)
            );
            assert!(receipt.render(Some("AUTH"), Locale::En).is_none());
        }
    }

    #[test]
    fn ambiguous_legacy_and_unknown_errors_keep_original_text() {
        for code in [
            None,
            Some("FAILED"),
            Some("SPEND_EXHAUSTED"),
            Some("upstream"),
        ] {
            assert_eq!(ReceiptDisplay::default().render(code, Locale::En), None);
        }
        let future = ReceiptDisplay {
            message_id: Some("future".into()),
            message_args: None,
        };
        assert_eq!(future.render(Some("TIMEOUT"), Locale::En), None);
    }

    #[test]
    fn unsupported_display_arguments_leave_the_run_error_readable() {
        for (id, args) in [
            ("future.detail", serde_json::json!({"detail": "future"})),
            ("errors.receipt_total", serde_json::json!({})),
            ("errors.receipt_total", serde_json::json!({"reset": 42})),
            (
                "errors.receipt_per_user",
                serde_json::json!({"reset":"now", "limit":false}),
            ),
            ("errors.receipt_total", serde_json::json!([1])),
        ] {
            let wire = serde_json::json!({"type":"run_error", "run_id":"r", "seq":7,
                "error":"legacy {raw}", "error_code":"SPEND_EXHAUSTED", "message_id":id, "message_args":args});
            let StreamEvent::RunError {
                run_id,
                seq,
                error,
                error_code,
                receipt,
            } = serde_json::from_value(wire).unwrap()
            else {
                panic!()
            };
            assert_eq!(
                (run_id.as_str(), seq, error_code.as_deref()),
                ("r", 7, Some("SPEND_EXHAUSTED"))
            );
            assert_eq!(
                receipt
                    .render(error_code.as_deref(), Locale::En)
                    .unwrap_or(error),
                "legacy {raw}"
            );
        }
    }

    #[test]
    fn tagged_receipts_round_trip_with_legacy_text_and_stable_code() {
        let wire = serde_json::json!({"type":"run_error", "run_id":"r", "seq":1, "error":"原始文本", "error_code":"FAILED", "message_id":"errors.receipt_delivery_unconfirmed"});
        let event: StreamEvent = serde_json::from_value(wire.clone()).unwrap();
        let encoded = serde_json::to_value(&event).unwrap();
        assert_eq!(encoded, wire);
        #[derive(Deserialize)]
        struct LegacyError {
            error: String,
            error_code: String,
        }
        let legacy: LegacyError = serde_json::from_value(encoded).unwrap();
        assert_eq!(legacy.error, "原始文本");
        assert_eq!(legacy.error_code, "FAILED");
        let StreamEvent::RunError {
            receipt,
            error_code,
            ..
        } = event
        else {
            panic!()
        };
        let render = |locale| receipt.render(error_code.as_deref(), locale).unwrap();
        assert!(render(Locale::En).contains("delivery"));
        assert!(render(Locale::ZhHans).contains("送达"));
        assert!(receipt.render(Some("AUTH"), Locale::En).is_none());
    }
}
