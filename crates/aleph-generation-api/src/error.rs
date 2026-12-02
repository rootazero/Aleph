/// Error types for the media generation module
///
/// This module defines all error types that can occur during generation operations.
/// Errors are categorized to help with retry logic, user feedback, and fallback decisions.
///
/// # Error Categories
///
/// - **Retryable**: Temporary failures that may succeed on retry (rate limits, timeouts)
/// - **User Action Required**: Errors that need user intervention (invalid API key, quota exceeded)
/// - **Fallback Recommended**: Errors where switching providers may help (unsupported feature)
use std::time::Duration;
use thiserror::Error;

/// Errors that can occur during media generation operations
///
/// # Example
///
/// ```rust
/// use aleph_generation_api::GenerationError;
/// use std::time::Duration;
///
/// let error = GenerationError::rate_limit("Too many requests", Some(Duration::from_secs(60)));
///
/// assert!(error.is_retryable());
/// assert!(!error.needs_user_action());
/// ```
#[derive(Debug, Error, serde::Deserialize, serde::Serialize)]
pub enum GenerationError {
    /// Invalid or missing API key
    #[error("Authentication failed: {message}")]
    AuthenticationError { message: String, provider: String },

    /// Rate limit exceeded
    #[error("Rate limit exceeded: {message}")]
    RateLimitError {
        message: String,
        /// Time to wait before retrying
        retry_after: Option<Duration>,
    },

    /// Usage quota exceeded (monthly/daily limits)
    #[error("Quota exceeded: {message}")]
    QuotaExceededError {
        message: String,
        /// When the quota resets
        resets_at: Option<String>,
    },

    /// Request timed out
    #[error("Generation timed out after {duration:?}")]
    TimeoutError { duration: Duration },

    /// Network connectivity error
    #[error("Network error: {message}")]
    NetworkError { message: String },

    /// Invalid request parameters
    #[error("Invalid parameters: {message}")]
    InvalidParametersError {
        message: String,
        /// Which parameter is invalid
        parameter: Option<String>,
    },

    /// Content was rejected by safety filters
    #[error("Content filtered: {message}")]
    ContentFilteredError {
        message: String,
        /// Category of content that was filtered
        category: Option<String>,
    },

    /// Requested feature not supported by provider
    #[error("Feature not supported: {message}")]
    UnsupportedFeatureError {
        message: String,
        /// The feature that is not supported
        feature: String,
        /// Provider that doesn't support it
        provider: String,
    },

    /// Provider returned an error response
    #[error("Provider error: {message}")]
    ProviderError {
        message: String,
        /// HTTP status code if available
        status_code: Option<u16>,
        /// Provider name
        provider: String,
    },

    /// Generation was cancelled
    #[error("Generation cancelled")]
    Cancelled,

    /// Internal processing error
    #[error("Internal error: {message}")]
    InternalError { message: String },

    /// Model not found or not available
    #[error("Model not found: {model}")]
    ModelNotFoundError { model: String, provider: String },

    /// Generation type not supported by provider
    #[error("Generation type {generation_type} not supported by {provider}")]
    UnsupportedGenerationTypeError {
        generation_type: String,
        provider: String,
    },

    /// Output format not supported
    #[error("Output format '{format}' not supported")]
    UnsupportedFormatError {
        format: String,
        /// Supported formats for reference
        supported: Vec<String>,
    },

    /// Size/dimension not supported
    #[error("Dimension not supported: {message}")]
    UnsupportedDimensionError {
        message: String,
        /// Suggested dimensions
        suggested: Option<String>,
    },

    /// Async generation job failed
    #[error("Generation job failed: {message}")]
    JobFailedError {
        message: String,
        job_id: Option<String>,
    },

    /// Failed to download generated content
    ///
    /// `status_code` carries the HTTP status the download attempt saw, when
    /// one was available. `None` means the failure was transport-level
    /// (timeout, reset, TLS) and IS retryable; `Some(code)` lets
    /// [`Self::is_retryable`] gate retries on a sensible status range —
    /// retrying a 404 (expired signed URL) or a 403 (region-locked asset)
    /// would burn the budget without making progress.
    #[error("Download failed: {message}")]
    DownloadError {
        message: String,
        url: Option<String>,
        status_code: Option<u16>,
    },

    /// Serialization/deserialization error
    #[error("Serialization error: {message}")]
    SerializationError { message: String },

    /// A provider with this name is already registered in the registry.
    ///
    /// This is a configuration-level error (a duplicate
    /// `[generation.<name>]` section), NOT an internal failure — mapping it
    /// to `InternalError` used to tell the user to "try again" for a bug
    /// that retrying can never fix.
    #[error("Provider '{name}' is already registered")]
    DuplicateProvider { name: String },
}

impl GenerationError {
    // === Factory methods ===

    /// Create an authentication error
    pub fn authentication<S: Into<String>, P: Into<String>>(message: S, provider: P) -> Self {
        Self::AuthenticationError {
            message: message.into(),
            provider: provider.into(),
        }
    }

    /// Create a rate limit error
    pub fn rate_limit<S: Into<String>>(message: S, retry_after: Option<Duration>) -> Self {
        Self::RateLimitError {
            message: message.into(),
            retry_after,
        }
    }

    /// Create a quota exceeded error
    pub fn quota_exceeded<S: Into<String>>(message: S, resets_at: Option<String>) -> Self {
        Self::QuotaExceededError {
            message: message.into(),
            resets_at,
        }
    }

    /// Create a timeout error
    #[must_use]
    pub const fn timeout(duration: Duration) -> Self {
        Self::TimeoutError { duration }
    }

    /// Create a network error
    pub fn network<S: Into<String>>(message: S) -> Self {
        Self::NetworkError {
            message: message.into(),
        }
    }

    /// Create an invalid parameters error
    pub fn invalid_parameters<S: Into<String>>(message: S, parameter: Option<String>) -> Self {
        Self::InvalidParametersError {
            message: message.into(),
            parameter,
        }
    }

    /// Create a content filtered error
    pub fn content_filtered<S: Into<String>>(message: S, category: Option<String>) -> Self {
        Self::ContentFilteredError {
            message: message.into(),
            category,
        }
    }

    /// Create an unsupported feature error
    pub fn unsupported_feature<S: Into<String>, F: Into<String>, P: Into<String>>(
        message: S,
        feature: F,
        provider: P,
    ) -> Self {
        Self::UnsupportedFeatureError {
            message: message.into(),
            feature: feature.into(),
            provider: provider.into(),
        }
    }

    /// Create a provider error
    pub fn provider<S: Into<String>, P: Into<String>>(
        message: S,
        status_code: Option<u16>,
        provider: P,
    ) -> Self {
        Self::ProviderError {
            message: message.into(),
            status_code,
            provider: provider.into(),
        }
    }

    /// Create a cancelled error
    #[must_use]
    pub const fn cancelled() -> Self {
        Self::Cancelled
    }

    /// Create an internal error
    pub fn internal<S: Into<String>>(message: S) -> Self {
        Self::InternalError {
            message: message.into(),
        }
    }

    /// Create a model not found error
    pub fn model_not_found<M: Into<String>, P: Into<String>>(model: M, provider: P) -> Self {
        Self::ModelNotFoundError {
            model: model.into(),
            provider: provider.into(),
        }
    }

    /// Create an unsupported generation type error
    pub fn unsupported_generation_type<G: Into<String>, P: Into<String>>(
        generation_type: G,
        provider: P,
    ) -> Self {
        Self::UnsupportedGenerationTypeError {
            generation_type: generation_type.into(),
            provider: provider.into(),
        }
    }

    /// Create an unsupported format error
    pub fn unsupported_format<F: Into<String>>(format: F, supported: Vec<String>) -> Self {
        Self::UnsupportedFormatError {
            format: format.into(),
            supported,
        }
    }

    /// Create an unsupported dimension error
    pub fn unsupported_dimension<S: Into<String>>(message: S, suggested: Option<String>) -> Self {
        Self::UnsupportedDimensionError {
            message: message.into(),
            suggested,
        }
    }

    /// Create a job failed error
    pub fn job_failed<S: Into<String>>(message: S, job_id: Option<String>) -> Self {
        Self::JobFailedError {
            message: message.into(),
            job_id,
        }
    }

    /// Create a download error
    pub fn download<S: Into<String>>(message: S, url: Option<String>) -> Self {
        Self::download_with_status(message, url, None)
    }

    /// Create a download error that also carries the HTTP status code
    /// observed on the failed download. Pass `None` for transport-level
    /// failures (timeout, reset, TLS handshake) where retrying is the right
    /// response.
    pub fn download_with_status<S: Into<String>>(
        message: S,
        url: Option<String>,
        status_code: Option<u16>,
    ) -> Self {
        Self::DownloadError {
            message: message.into(),
            url,
            status_code,
        }
    }

    /// Create a serialization error
    pub fn serialization<S: Into<String>>(message: S) -> Self {
        Self::SerializationError {
            message: message.into(),
        }
    }

    // === Classification methods ===

    /// Check if this error is retryable
    ///
    /// Retryable errors are temporary failures that may succeed on retry.
    /// These include rate limits, timeouts, and transient network issues.
    ///
    /// # Example
    ///
    /// ```rust
    /// use aleph_generation_api::GenerationError;
    /// use std::time::Duration;
    ///
    /// let rate_limit = GenerationError::rate_limit("Too many requests", None);
    /// assert!(rate_limit.is_retryable());
    ///
    /// let auth_error = GenerationError::authentication("Invalid key", "openai");
    /// assert!(!auth_error.is_retryable());
    /// ```
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimitError { .. }
                | Self::TimeoutError { .. }
                | Self::NetworkError { .. }
                | Self::ProviderError {
                    status_code: Some(500..=599),
                    ..
                }
                | Self::ProviderError {
                    status_code: Some(429),
                    ..
                }
                | Self::ProviderError {
                    status_code: Some(408),
                    ..
                }
                | Self::DownloadError {
                    status_code: None,
                    ..
                }
                | Self::DownloadError {
                    status_code: Some(500..=599),
                    ..
                }
                | Self::DownloadError {
                    status_code: Some(408),
                    ..
                }
        )
    }

    /// Check if this error requires user action to resolve
    ///
    /// These errors cannot be fixed automatically and require the user
    /// to update settings, add credits, or modify their request.
    ///
    /// # Example
    ///
    /// ```rust
    /// use aleph_generation_api::GenerationError;
    ///
    /// let auth_error = GenerationError::authentication("Invalid key", "openai");
    /// assert!(auth_error.needs_user_action());
    ///
    /// let timeout = GenerationError::timeout(std::time::Duration::from_secs(30));
    /// assert!(!timeout.needs_user_action());
    /// ```
    #[must_use]
    pub const fn needs_user_action(&self) -> bool {
        matches!(
            self,
            Self::AuthenticationError { .. }
                | Self::QuotaExceededError { .. }
                | Self::InvalidParametersError { .. }
                | Self::ContentFilteredError { .. }
                | Self::ModelNotFoundError { .. }
        )
    }

    /// Check if switching to a different provider might help
    ///
    /// These errors indicate that the current provider cannot handle
    /// the request, but another provider might be able to.
    ///
    /// # Example
    ///
    /// ```rust
    /// use aleph_generation_api::GenerationError;
    ///
    /// let unsupported = GenerationError::unsupported_feature(
    ///     "Video generation not available",
    ///     "video",
    ///     "dall-e",
    /// );
    /// assert!(unsupported.should_fallback());
    ///
    /// let auth = GenerationError::authentication("Invalid key", "openai");
    /// assert!(!auth.should_fallback());
    /// ```
    #[must_use]
    pub const fn should_fallback(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedFeatureError { .. }
                | Self::UnsupportedGenerationTypeError { .. }
                | Self::UnsupportedFormatError { .. }
                | Self::UnsupportedDimensionError { .. }
                | Self::ModelNotFoundError { .. }
        )
    }

    /// Get the suggested retry delay if available
    ///
    /// Returns the recommended wait time before retrying,
    /// primarily used for rate limit errors.
    ///
    /// # Example
    ///
    /// ```rust
    /// use aleph_generation_api::GenerationError;
    /// use std::time::Duration;
    ///
    /// let error = GenerationError::rate_limit(
    ///     "Too many requests",
    ///     Some(Duration::from_secs(60))
    /// );
    ///
    /// assert_eq!(error.retry_after(), Some(Duration::from_secs(60)));
    /// ```
    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimitError { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Get the provider name if available
    #[must_use]
    pub fn provider_name(&self) -> Option<&str> {
        match self {
            Self::AuthenticationError { provider, .. } => Some(provider),
            Self::UnsupportedFeatureError { provider, .. } => Some(provider),
            Self::ProviderError { provider, .. } => Some(provider),
            Self::ModelNotFoundError { provider, .. } => Some(provider),
            Self::UnsupportedGenerationTypeError { provider, .. } => Some(provider),
            _ => None,
        }
    }

    /// Get a user-friendly error message
    ///
    /// Returns a message suitable for display in the UI,
    /// with actionable suggestions where applicable.
    #[must_use]
    pub fn user_friendly_message(&self) -> String {
        match self {
            Self::AuthenticationError { provider, .. } => {
                format!(
                    "Authentication failed for {provider}. Please check your API key in settings."
                )
            }
            Self::RateLimitError { retry_after, .. } => {
                if let Some(duration) = retry_after {
                    // Sub-second retries would otherwise render as
                    // "wait 0 seconds" — a useless instruction. Use
                    // sub-second units when the duration is < 1s, and
                    // a generic "moment" fallback for an exactly-zero
                    // duration (which should not happen in practice but
                    // the explicit case is cheap).
                    if duration.is_zero() {
                        "Rate limit exceeded. Please wait a moment before trying again.".to_string()
                    } else if duration.as_secs() == 0 {
                        format!(
                            "Rate limit exceeded. Please wait {} ms before trying again.",
                            duration.as_millis()
                        )
                    } else {
                        format!(
                            "Rate limit exceeded. Please wait {} seconds before trying again.",
                            duration.as_secs()
                        )
                    }
                } else {
                    "Rate limit exceeded. Please wait a moment before trying again.".to_string()
                }
            }
            Self::QuotaExceededError { resets_at, .. } => {
                if let Some(reset) = resets_at {
                    format!(
                        "Usage quota exceeded. Your quota resets at {reset}. Consider upgrading your plan."
                    )
                } else {
                    "Usage quota exceeded. Consider upgrading your plan or waiting for quota reset."
                        .to_string()
                }
            }
            Self::TimeoutError { duration } => {
                format!(
                    "Generation timed out after {} seconds. Try a simpler prompt or smaller output.",
                    duration.as_secs()
                )
            }
            Self::NetworkError { .. } => {
                "Network error. Please check your internet connection and try again.".to_string()
            }
            Self::InvalidParametersError { parameter, message } => {
                if let Some(param) = parameter {
                    format!("Invalid parameter '{param}': {message}. Please adjust your settings.")
                } else {
                    format!("Invalid parameters: {message}. Please check your request.")
                }
            }
            Self::ContentFilteredError { category, .. } => {
                if let Some(cat) = category {
                    format!("Content was filtered for '{cat}' category. Please modify your prompt.")
                } else {
                    "Content was filtered by safety systems. Please modify your prompt.".to_string()
                }
            }
            Self::UnsupportedFeatureError {
                feature, provider, ..
            } => {
                format!(
                    "The feature '{feature}' is not supported by {provider}. Try a different provider."
                )
            }
            Self::ProviderError {
                message,
                status_code,
                provider,
            } => {
                if let Some(code) = status_code {
                    format!("{provider} returned error {code}: {message}")
                } else {
                    format!("{provider} error: {message}")
                }
            }
            Self::Cancelled => "Generation was cancelled.".to_string(),
            Self::InternalError { message } => {
                format!("Internal error: {message}. Please try again.")
            }
            Self::ModelNotFoundError { model, provider } => {
                format!(
                    "Model '{model}' not found on {provider}. Check the model name or try a different model."
                )
            }
            Self::UnsupportedGenerationTypeError {
                generation_type,
                provider,
            } => {
                format!(
                    "{provider} does not support {generation_type} generation. Try a different provider."
                )
            }
            Self::UnsupportedFormatError { format, supported } => {
                format!(
                    "Output format '{}' is not supported. Supported formats: {}",
                    format,
                    supported.join(", ")
                )
            }
            Self::UnsupportedDimensionError { message, suggested } => {
                if let Some(sug) = suggested {
                    format!("{message}. Suggested: {sug}")
                } else {
                    message.clone()
                }
            }
            Self::JobFailedError { message, job_id } => {
                if let Some(id) = job_id {
                    format!("Generation job {id} failed: {message}")
                } else {
                    format!("Generation job failed: {message}")
                }
            }
            Self::DownloadError {
                message,
                url,
                status_code,
            } => {
                let status_hint = status_code
                    .map(|c| format!(" (HTTP {c})"))
                    .unwrap_or_default();
                if let Some(u) = url {
                    format!("Failed to download from {u}{status_hint}: {message}")
                } else {
                    format!("Download failed{status_hint}: {message}")
                }
            }
            Self::SerializationError { message } => {
                format!("Data processing error: {message}. Please try again.")
            }
            Self::DuplicateProvider { name } => {
                format!(
                    "Provider '{name}' is registered twice. Remove the duplicate \
                     [generation.{name}] section from your config and restart."
                )
            }
        }
    }
}

/// Result type alias for generation operations
pub type GenerationResult<T> = std::result::Result<T, GenerationError>;
