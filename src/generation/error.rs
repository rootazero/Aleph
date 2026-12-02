//! Translate shared generation errors into Core errors.

use crate::error::AlephError;
#[cfg(test)]
use std::time::Duration;

pub use aleph_generation_api::error::{GenerationError, GenerationResult};

/// Convert `GenerationError` to `AlephError` for integration with core error handling.
///
/// The conversion preserves as much of the typed information as the receiving
/// `AlephError` variant can carry: status_code (when the receiving variant has
/// one), retry_after (folded into the suggestion string since `AlephError`'s
/// rate-limit variant has no `retry_after` field), provider name, and the
/// correct error classifier (e.g. `SerializationError` is `other`, not `IoError`,
/// so downstream classifiers that key on `IoError` for transport problems are
/// not falsely tripped).
pub(crate) fn into_aleph_error(err: GenerationError) -> AlephError {
    // A provider failure the user can fix (a wrong key, an exhausted
    // quota, a filtered prompt, an unknown model) — or one that another
    // provider could serve — carries one actionable sentence. Without it
    // the model only sees the raw provider message and cannot tell the
    // user what to change.
    let actionable_hint = if err.needs_user_action() || err.should_fallback() {
        format!(" {}", err.user_friendly_message())
    } else {
        String::new()
    };
    match err {
        GenerationError::AuthenticationError { message, provider } => {
            AlephError::authentication(provider, format!("{message}{actionable_hint}"))
        }
        GenerationError::RateLimitError {
            message,
            retry_after,
        } => {
            // Surface the upstream-supplied `Retry-After` hint in the
            // suggestion string so gateway/voice/outbound.rs retry
            // classifiers can wait the right amount instead of falling
            // back to the Aleph-side default (60 s). AlephError's
            // rate-limit variant has no retry_after field of its own,
            // so we bake the hint into the suggestion.
            let suggestion = match retry_after {
                Some(d) if !d.is_zero() => Some(format!(
                    "Wait {} seconds or upgrade your API plan",
                    d.as_secs().max(1)
                )),
                Some(_) => Some(
                    "Wait a moment, then retry. Upgrade your API plan if this persists."
                        .to_string(),
                ),
                None => Some("Wait 60 seconds or upgrade your API plan".to_string()),
            };
            AlephError::RateLimitError {
                message,
                suggestion,
            }
        }
        GenerationError::QuotaExceededError { message, resets_at } => {
            let reset_hint = resets_at
                .map(|r| format!(" (resets at: {r})"))
                .unwrap_or_default();
            AlephError::rate_limit(format!(
                "Quota exceeded: {message}{reset_hint}{actionable_hint}"
            ))
        }
        GenerationError::TimeoutError { duration } => AlephError::Timeout {
            suggestion: Some(format!(
                "Generation timed out after {} seconds. Try a simpler request.",
                duration.as_secs()
            )),
        },
        GenerationError::NetworkError { message } => AlephError::network(message),
        GenerationError::InvalidParametersError { message, parameter } => {
            let param_hint = parameter
                .map(|p| format!(" (parameter: {p})"))
                .unwrap_or_default();
            AlephError::invalid_config(format!("{message}{param_hint}{actionable_hint}"))
        }
        GenerationError::ContentFilteredError { message, category } => {
            let cat_hint = category
                .map(|c| format!(" (category: {c})"))
                .unwrap_or_default();
            AlephError::provider(format!(
                "Content filtered: {message}{cat_hint}{actionable_hint}"
            ))
        }
        GenerationError::UnsupportedFeatureError { message, .. } => {
            AlephError::provider(format!("{message}{actionable_hint}"))
        }
        GenerationError::ProviderError {
            message,
            provider,
            status_code,
        } => {
            // Preserve provider name + status code in the message so the
            // AlephError downstream retains the diagnostic info the typed
            // GenerationError had. AlephError::provider() would discard both.
            let provider_hint = if provider.is_empty() {
                String::new()
            } else {
                format!(" (provider: {provider})")
            };
            let status_hint = status_code
                .map(|c| format!(" (HTTP {c})"))
                .unwrap_or_default();
            AlephError::provider(format!("{message}{provider_hint}{status_hint}"))
        }
        GenerationError::Cancelled => AlephError::cancelled(),
        GenerationError::InternalError { message } => AlephError::other(message),
        GenerationError::ModelNotFoundError { model, provider } => AlephError::invalid_config(
            format!("Model '{model}' not found on {provider}{actionable_hint}"),
        ),
        GenerationError::UnsupportedGenerationTypeError {
            generation_type,
            provider,
        } => AlephError::provider(format!(
            "{provider} does not support {generation_type} generation{actionable_hint}"
        )),
        GenerationError::UnsupportedFormatError { format, .. } => {
            AlephError::invalid_config(format!("Unsupported format: {format}{actionable_hint}"))
        }
        GenerationError::UnsupportedDimensionError { message, .. } => {
            AlephError::invalid_config(format!("{message}{actionable_hint}"))
        }
        GenerationError::JobFailedError { message, job_id } => {
            let job_hint = job_id
                .map(|j| format!(" (job_id: {j})"))
                .unwrap_or_default();
            AlephError::provider(format!("{message}{job_hint}"))
        }
        GenerationError::DownloadError {
            message,
            url,
            status_code,
        } => {
            // Preserve the URL and status code hint in the message so the
            // AlephError downstream retains the diagnostic info the
            // typed GenerationError had. AlephError::network() would
            // discard it.
            let url_hint = url.map(|u| format!(" (url: {u})")).unwrap_or_default();
            let status_hint = status_code
                .map(|c| format!(" (HTTP {c})"))
                .unwrap_or_default();
            AlephError::network(format!("{message}{url_hint}{status_hint}"))
        }
        // SerializationError is a data-shape mismatch (JSON parse, schema
        // mismatch), NOT a transport problem. Mapping it to AlephError::IoError
        // would trip downstream classifiers that key on IoError for transport
        // retries — leading to bogus retry budget on a payload that will
        // never parse differently on retry. Use `other` so the message
        // survives but no transport-retry classification kicks in.
        GenerationError::SerializationError { message } => AlephError::other(message),
        GenerationError::DuplicateProvider { name } => AlephError::invalid_config(format!(
            "Duplicate generation provider '{name}' — remove the duplicate \
                 [generation.{name}] section from your config"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // === Factory method tests ===

    #[test]
    fn test_authentication_error() {
        let err = GenerationError::authentication("Invalid API key", "openai");

        assert!(matches!(err, GenerationError::AuthenticationError { .. }));
        assert!(err.to_string().contains("Authentication failed"));
        assert!(err.to_string().contains("Invalid API key"));
    }

    #[test]
    fn test_rate_limit_error() {
        let err = GenerationError::rate_limit("Too many requests", Some(Duration::from_secs(60)));

        assert!(matches!(err, GenerationError::RateLimitError { .. }));
        assert_eq!(err.retry_after(), Some(Duration::from_secs(60)));
    }

    #[test]
    fn test_timeout_error() {
        let err = GenerationError::timeout(Duration::from_secs(30));

        assert!(matches!(err, GenerationError::TimeoutError { .. }));
        assert!(err.to_string().contains("30"));
    }

    #[test]
    fn test_network_error() {
        let err = GenerationError::network("Connection refused");

        assert!(matches!(err, GenerationError::NetworkError { .. }));
        assert!(err.to_string().contains("Connection refused"));
    }

    #[test]
    fn test_content_filtered_error() {
        let err = GenerationError::content_filtered(
            "Prompt contained inappropriate content",
            Some("violence".to_string()),
        );

        assert!(matches!(err, GenerationError::ContentFilteredError { .. }));
    }

    #[test]
    fn test_unsupported_feature_error() {
        let err = GenerationError::unsupported_feature(
            "4K resolution not available",
            "4k_resolution",
            "dall-e-3",
        );

        assert!(matches!(
            err,
            GenerationError::UnsupportedFeatureError { .. }
        ));
        assert_eq!(err.provider_name(), Some("dall-e-3"));
    }

    #[test]
    fn test_provider_error() {
        let err = GenerationError::provider("Internal server error", Some(500), "openai");

        assert!(matches!(err, GenerationError::ProviderError { .. }));
        assert_eq!(err.provider_name(), Some("openai"));
    }

    #[test]
    fn test_model_not_found_error() {
        let err = GenerationError::model_not_found("dall-e-4", "openai");

        assert!(matches!(err, GenerationError::ModelNotFoundError { .. }));
        assert_eq!(err.provider_name(), Some("openai"));
    }

    #[test]
    fn test_unsupported_format_error() {
        let err =
            GenerationError::unsupported_format("gif", vec!["png".to_string(), "webp".to_string()]);

        assert!(matches!(
            err,
            GenerationError::UnsupportedFormatError { .. }
        ));
    }

    // === Classification tests ===

    #[test]
    fn test_is_retryable() {
        // Retryable errors
        assert!(GenerationError::rate_limit("test", None).is_retryable());
        assert!(GenerationError::timeout(Duration::from_secs(1)).is_retryable());
        assert!(GenerationError::network("test").is_retryable());
        assert!(GenerationError::provider("test", Some(500), "test").is_retryable());
        assert!(GenerationError::provider("test", Some(503), "test").is_retryable());
        assert!(GenerationError::provider("test", Some(429), "test").is_retryable());
        assert!(GenerationError::provider("test", Some(408), "test").is_retryable());
        assert!(GenerationError::download("test", None).is_retryable());
        // 5xx and 408 (transport-class) downloads remain retryable.
        assert!(GenerationError::download_with_status("test", None, Some(503)).is_retryable());
        assert!(GenerationError::download_with_status("test", None, Some(408)).is_retryable());
        // 404 (expired signed URL) and 403 (region-locked asset) are NOT
        // retryable — retrying them would burn the budget without progress.
        assert!(!GenerationError::download_with_status("test", None, Some(404)).is_retryable());
        assert!(!GenerationError::download_with_status("test", None, Some(403)).is_retryable());

        // Non-retryable errors
        assert!(!GenerationError::authentication("test", "test").is_retryable());
        assert!(!GenerationError::invalid_parameters("test", None).is_retryable());
        assert!(!GenerationError::content_filtered("test", None).is_retryable());
        assert!(!GenerationError::cancelled().is_retryable());
    }

    #[test]
    fn test_needs_user_action() {
        // Requires user action
        assert!(GenerationError::authentication("test", "test").needs_user_action());
        assert!(GenerationError::quota_exceeded("test", None).needs_user_action());
        assert!(GenerationError::invalid_parameters("test", None).needs_user_action());
        assert!(GenerationError::content_filtered("test", None).needs_user_action());
        assert!(GenerationError::model_not_found("test", "test").needs_user_action());

        // Does not require user action
        assert!(!GenerationError::rate_limit("test", None).needs_user_action());
        assert!(!GenerationError::timeout(Duration::from_secs(1)).needs_user_action());
        assert!(!GenerationError::network("test").needs_user_action());
    }

    #[test]
    fn test_should_fallback() {
        // Should fallback
        assert!(GenerationError::unsupported_feature("test", "feat", "prov").should_fallback());
        assert!(GenerationError::unsupported_generation_type("image", "prov").should_fallback());
        assert!(GenerationError::unsupported_format("gif", vec![]).should_fallback());
        assert!(GenerationError::unsupported_dimension("test", None).should_fallback());
        assert!(GenerationError::model_not_found("model", "prov").should_fallback());

        // Should not fallback
        assert!(!GenerationError::authentication("test", "test").should_fallback());
        assert!(!GenerationError::rate_limit("test", None).should_fallback());
        assert!(!GenerationError::network("test").should_fallback());
    }

    #[test]
    fn test_retry_after() {
        let with_retry = GenerationError::rate_limit("test", Some(Duration::from_secs(60)));
        assert_eq!(with_retry.retry_after(), Some(Duration::from_secs(60)));

        let without_retry = GenerationError::rate_limit("test", None);
        assert_eq!(without_retry.retry_after(), None);

        let other_error = GenerationError::network("test");
        assert_eq!(other_error.retry_after(), None);
    }

    #[test]
    fn test_provider_extraction() {
        assert_eq!(
            GenerationError::authentication("test", "openai").provider_name(),
            Some("openai")
        );
        assert_eq!(
            GenerationError::provider("test", None, "claude").provider_name(),
            Some("claude")
        );
        assert_eq!(
            GenerationError::model_not_found("model", "gemini").provider_name(),
            Some("gemini")
        );

        // No provider
        assert_eq!(GenerationError::network("test").provider_name(), None);
        assert_eq!(
            GenerationError::timeout(Duration::from_secs(1)).provider_name(),
            None
        );
    }

    // === User-friendly message tests ===

    #[test]
    fn test_user_friendly_message_auth() {
        let err = GenerationError::authentication("Invalid key", "openai");
        let msg = err.user_friendly_message();

        assert!(msg.contains("openai"));
        assert!(msg.contains("API key"));
    }

    #[test]
    fn test_user_friendly_message_rate_limit_with_retry() {
        let err = GenerationError::rate_limit("limit reached", Some(Duration::from_secs(60)));
        let msg = err.user_friendly_message();

        assert!(msg.contains("60"));
        assert!(msg.contains("seconds"));
    }

    #[test]
    fn test_user_friendly_message_rate_limit_without_retry() {
        let err = GenerationError::rate_limit("limit reached", None);
        let msg = err.user_friendly_message();

        assert!(msg.contains("wait"));
    }

    #[test]
    fn test_user_friendly_message_content_filtered() {
        let err = GenerationError::content_filtered("inappropriate", Some("violence".to_string()));
        let msg = err.user_friendly_message();

        assert!(msg.contains("violence"));
        assert!(msg.contains("modify"));
    }

    #[test]
    fn test_user_friendly_message_unsupported_format() {
        let err =
            GenerationError::unsupported_format("gif", vec!["png".to_string(), "webp".to_string()]);
        let msg = err.user_friendly_message();

        assert!(msg.contains("gif"));
        assert!(msg.contains("png, webp"));
    }

    // === Conversion tests ===

    #[test]
    fn test_from_generation_error_to_aleph_error() {
        let gen_err = GenerationError::authentication("Invalid key", "openai");
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::AuthenticationError { .. }));
    }

    #[test]
    fn test_from_rate_limit_to_aleph_error() {
        let gen_err = GenerationError::rate_limit("Too many requests", None);
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::RateLimitError { .. }));
    }

    #[test]
    fn test_from_rate_limit_with_retry_after_to_aleph_error() {
        // The provider gave us a Retry-After: 30 hint. The From boundary
        // must fold it into the AlephError suggestion so gateway/voice/outbound
        // can wait 30s instead of the Aleph-side 60s default.
        let gen_err =
            GenerationError::rate_limit("Too many requests", Some(Duration::from_secs(30)));
        let aleph_err = into_aleph_error(gen_err);
        match aleph_err {
            AlephError::RateLimitError {
                message,
                suggestion,
            } => {
                assert_eq!(message, "Too many requests");
                let s = suggestion.expect("suggestion must be preserved");
                assert!(
                    s.contains("30 seconds"),
                    "suggestion must include the upstream Retry-After hint, got: {s}"
                );
            }
            other => panic!("expected RateLimitError, got {other:?}"),
        }
    }

    #[test]
    fn test_from_provider_error_to_aleph_error_preserves_status_and_provider() {
        // Provider returned 503 from openai. The From boundary must include
        // the status code AND the provider name in the AlephError message
        // so downstream classifiers retain the diagnostic info.
        let gen_err = GenerationError::provider("upstream error", Some(503), "openai");
        let aleph_err = into_aleph_error(gen_err);
        match aleph_err {
            AlephError::ProviderError { message, .. } => {
                assert!(
                    message.contains("openai"),
                    "message missing provider, got: {message}"
                );
                assert!(
                    message.contains("503"),
                    "message missing status, got: {message}"
                );
            }
            other => panic!("expected ProviderError, got {other:?}"),
        }
    }

    #[test]
    fn test_from_serialization_error_is_not_classified_as_io() {
        // SerializationError must NOT be wrapped as IoError, because IoError
        // classifiers treat it as transport-retryable and would loop on a
        // payload that will never parse differently on retry.
        let gen_err = GenerationError::serialization("bad json");
        let aleph_err = into_aleph_error(gen_err);
        assert!(
            !matches!(aleph_err, AlephError::IoError(_)),
            "SerializationError must not classify as IoError (got: {aleph_err:?})"
        );
    }

    #[test]
    fn test_from_timeout_to_aleph_error() {
        let gen_err = GenerationError::timeout(Duration::from_secs(30));
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::Timeout { .. }));
    }

    #[test]
    fn test_from_network_to_aleph_error() {
        let gen_err = GenerationError::network("Connection failed");
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::NetworkError { .. }));
    }

    #[test]
    fn test_from_cancelled_to_aleph_error() {
        let gen_err = GenerationError::cancelled();
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::Cancelled));
    }

    #[test]
    fn test_from_provider_error_to_aleph_error() {
        let gen_err = GenerationError::provider("Server error", Some(500), "openai");
        let aleph_err = into_aleph_error(gen_err);

        assert!(matches!(aleph_err, AlephError::ProviderError { .. }));
    }

    #[test]
    fn test_cancelled_error() {
        let err = GenerationError::cancelled();

        assert!(matches!(err, GenerationError::Cancelled));
        assert!(!err.is_retryable());
        assert!(!err.needs_user_action());
        assert!(!err.should_fallback());
        assert_eq!(err.user_friendly_message(), "Generation was cancelled.");
    }

    #[test]
    fn test_internal_error() {
        let err = GenerationError::internal("Unexpected state");

        assert!(matches!(err, GenerationError::InternalError { .. }));
        assert!(!err.is_retryable());
    }

    #[test]
    fn test_job_failed_error() {
        let err = GenerationError::job_failed("Processing failed", Some("job-123".to_string()));

        assert!(matches!(err, GenerationError::JobFailedError { .. }));
        let msg = err.user_friendly_message();
        assert!(msg.contains("job-123"));
    }
}
