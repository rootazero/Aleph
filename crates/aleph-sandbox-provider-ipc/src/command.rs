use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SandboxOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// True when either stream was shortened to fit `max_output_bytes`.
    /// Derived from `stdout_truncated_bytes` / `stderr_truncated_bytes` so
    /// older readers that only check this flag keep working.
    pub truncated: bool,
    /// Bytes dropped from stdout to satisfy `max_output_bytes`. Lets the
    /// model see *how much* it lost, not just the boolean.
    #[serde(default)]
    pub stdout_truncated_bytes: u64,
    /// Bytes dropped from stderr to satisfy `max_output_bytes`.
    #[serde(default)]
    pub stderr_truncated_bytes: u64,
    /// At least one output pipe did not reach EOF within the drain budget.
    /// Unread bytes are not counted as capacity truncation.
    #[serde(default)]
    pub drain_incomplete: bool,
    pub duration_ms: u64,
    /// Set when the OS backend's own denial dialect appeared in `stderr` —
    /// see [`SandboxDenialHint`]. `None` when the driver declares no dialect
    /// or no driver denial was detected.
    #[serde(default)]
    pub denial_hint: Option<SandboxDenialHint>,
}

/// Evidence that the OS sandbox — rather than the command's own logic — may
/// have refused an effect: the running backend's denial dialect appeared in
/// stderr.
///
/// Recorded by `WorkspaceSandbox` right after the OS driver returns, because
/// that is the only place the *active* driver is in hand: every consumer
/// downstream holds a plain [`SandboxOutput`] and cannot tell which backend
/// produced the bytes.
///
/// This is a substring match, not a verdict. An application's own refusal (an
/// `ssh` publickey rejection, a `sudo` prompt) is byte-identical to a Landlock
/// one, so consumers must phrase it as a possibility and never as a cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxDenialHint {
    /// `OsSandboxDriverTrait::platform()` of the driver that ran the command.
    pub platform: String,
    /// The entry from that backend's `denial_signatures()` that matched,
    /// verbatim — evidence a consumer can quote rather than paraphrase.
    pub signature: String,
}

impl SandboxDenialHint {
    /// Match `stderr` against one backend's denial dialect, case-insensitively.
    ///
    /// `signatures` must come from the driver that actually ran the command: a
    /// union across backends would claim a denial in a dialect the running
    /// backend cannot emit.
    #[must_use]
    pub fn detect(platform: &str, signatures: &[&'static str], stderr: &[u8]) -> Option<Self> {
        if signatures.is_empty() {
            return None;
        }
        let haystack = String::from_utf8_lossy(stderr).to_lowercase();
        signatures
            .iter()
            .find(|sig| haystack.contains(&sig.to_lowercase()))
            .map(|sig| Self {
                platform: platform.to_string(),
                signature: (*sig).to_string(),
            })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("sandbox disabled: set [sandbox] enabled = true in config to execute commands")]
    Disabled,

    #[error("sandbox backend {platform} unavailable: {reason}")]
    BackendUnavailable {
        platform: &'static str,
        reason: String,
    },

    #[error("capability denied: {reason}")]
    CapabilityDenied { reason: String },

    #[error("seatbelt profile generation failed: {0}")]
    ProfileGeneration(String),

    #[error("io error: {0}")]
    Io(String),

    /// The wall clock expired, and the direct child was reaped. Captured
    /// output is retained even when its pipes did not reach EOF.
    #[error("timeout after {elapsed_ms}ms")]
    Timeout {
        elapsed_ms: u64,
        partial_stdout: Vec<u8>,
        partial_stderr: Vec<u8>,
        drain_incomplete: bool,
    },

    #[error("execution failed: {0}")]
    ExecutionFailed(String),

    /// The requested policy combination is not implementable on the current
    /// platform with the currently-wired sandbox mechanism. Callers should
    /// either downgrade the policy or wait for the relevant follow-up spec
    /// (Landlock+seccomp on Linux, WFP on Windows, proxy-based hostname
    /// filtering on macOS).
    #[error("sandbox policy unsupported on {platform}: {feature} — {reason}")]
    UnsupportedPolicy {
        platform: &'static str,
        feature: String,
        reason: String,
    },

    /// DNS pre-resolution for `NetworkPolicy::AllowHosts` failed. The hostname
    /// could not be turned into one or more IP literals to feed the OS
    /// sandbox's IP-allowlist mechanism. Fail-closed: the command is refused
    /// rather than running with an empty allowlist (which would deny all
    /// outbound traffic confusingly).
    #[error("dns resolution failed for host '{hostname}': {source}")]
    DnsResolutionFailed {
        hostname: String,
        #[source]
        source: std::io::Error,
    },

    #[error("{0}")]
    Other(String),
}
