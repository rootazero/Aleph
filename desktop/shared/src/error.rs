//! Desktop capability error types.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors that can occur when using desktop capabilities.
#[derive(Debug, Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopError {
    /// The requested capability is not available on this platform or configuration.
    #[error("desktop capability not available: {0}")]
    NotAvailable(String),

    /// Screen capture failed.
    #[error("screen capture failed: {0}")]
    ScreenCapture(String),

    /// Input automation (mouse/keyboard) failed.
    #[error("input action failed: {0}")]
    InputFailed(String),

    /// OCR processing failed.
    #[error("OCR failed: {0}")]
    OcrFailed(String),

    /// Window management operation failed.
    #[error("window operation failed: {0}")]
    WindowFailed(String),

    /// The requested method is not yet implemented.
    #[error("not implemented: {0}")]
    NotImplemented(String),

    /// The installed recognizer has no model for the requested language.
    #[error("unsupported language: {0}")]
    UnsupportedLanguage(String),

    /// The aleph-bridge Swift CLI binary failed or produced unexpected output.
    #[error("bridge failed: {0}")]
    BridgeFailed(String),

    /// The bridge accepted the request but did not reply within the
    /// per-call deadline. The helper is left running; only this call fails.
    /// Distinct from `BridgeFailed` so callers can surface "the desktop
    /// helper is unresponsive" rather than a generic failure.
    #[error("bridge timed out: {0}")]
    BridgeTimeout(String),

    /// A spawn was requested while the helper is cooling down inside its
    /// restart-backoff window. The call did not run; the caller may retry
    /// after the indicated delay. Distinct from `BridgeDisabled` (permanent
    /// give-up) — this is transient pacing that keeps a crash loop from
    /// burning through the restart window in milliseconds.
    #[error("desktop bridge backing off: {0}")]
    BridgeBackoff(String),

    /// The bridge has been disabled after too many crashes inside the
    /// restart window. Callers should surface this explicitly rather than
    /// retrying.
    #[error("desktop bridge disabled: {0}")]
    BridgeDisabled(String),

    /// A platform-level error occurred (e.g. `IOPMAssertion` failure).
    #[error("platform error: {0}")]
    PlatformError(String),

    /// A native accessibility reference or its observation scope was refused.
    #[error("native AX reference: {message}")]
    AxReference {
        code: aleph_protocol::desktop_bridge::methods::ax::AxReferenceError,
        message: String,
    },

    /// A TCC permission was denied. The embedded `PermissionGuide` carries a
    /// deep link, human-readable steps, and a rationale that the LLM should
    /// relay to the user instead of just saying "permission denied".
    #[error("permission denied: {kind:?}")]
    PermissionDenied {
        kind: aleph_protocol::desktop_bridge::methods::perm::PermissionKind,
        guide: Box<aleph_protocol::desktop_bridge::methods::perm::PermissionGuide>,
    },
}

/// Convenience result type for desktop operations.
pub type Result<T> = std::result::Result<T, DesktopError>;
