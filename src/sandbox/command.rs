//! `SandboxCommand`, `SandboxOutput`, `SandboxError`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::sandbox::capabilities::SandboxCapabilities;
use crate::session::service::SessionId;

#[derive(Debug, Clone)]
pub struct SandboxCommand {
    pub session_id: SessionId,
    /// Which *tool* asked for this execution — `"bash"`, `"code_exec:python"`,
    /// `"code_check"`. Distinct from [`Self::program`], which is the OS binary
    /// that will be spawned: `code_check` runs its checker through `bash`, so
    /// keying anything on `program` cannot tell the two apart.
    ///
    /// Required rather than `Option`, and deliberately not defaulted: this is
    /// the identity the admission hooks bucket, log and audit on, and a new
    /// producer that stays silent about it would silently inherit whichever
    /// bucket `program` happens to land in. A compile error is the only thing
    /// that reliably makes the next producer answer the question.
    ///
    /// Not to be confused with the `ALEPH_TOOL_NAME` entry in [`Self::env`]:
    /// that one exists so the *child script* can self-identify, it is part of
    /// a bag whose contents a future producer could plumb from model input,
    /// and it is absent entirely on two of the three producers. The hooks read
    /// this field and never that one.
    pub tool_name: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub stdin: Option<Vec<u8>>,
    pub cwd: Option<PathBuf>,
    pub capabilities: SandboxCapabilities,
    pub timeout: Option<Duration>,
}

pub use aleph_sandbox_provider_ipc::command::{SandboxDenialHint, SandboxError, SandboxOutput};

#[cfg(test)]
mod tests {
    use super::*;

    const SEATBELT: &[&str] = &["operation not permitted"];

    #[test]
    fn detect_quotes_the_signature_that_matched() {
        let hint = SandboxDenialHint::detect(
            "macos/seatbelt",
            SEATBELT,
            b"open: /etc/hosts: Operation not permitted\n",
        )
        .expect("seatbelt dialect present in stderr");
        assert_eq!(hint.platform, "macos/seatbelt");
        // Verbatim from the signature table, not from the stderr casing — the
        // consumer quotes a declared dialect entry, not whatever the OS typed.
        assert_eq!(hint.signature, "operation not permitted");
    }

    #[test]
    fn detect_is_silent_when_the_backend_declares_no_dialect() {
        // The defaulted `denial_signatures()` returns `&[]`; a driver that has
        // not declared a dialect must stay silent even on stderr that another
        // backend would have matched. This is the "never a union" invariant
        // enforced at the matcher rather than only at the call site.
        assert!(SandboxDenialHint::detect(
            "fake",
            &[],
            b"open: /etc/hosts: Operation not permitted\n"
        )
        .is_none());
    }

    #[test]
    fn detect_is_silent_on_a_foreign_dialect() {
        // bwrap's EROFS text under a seatbelt signature table: no match. A
        // union table would have reported a denial macOS never emits.
        assert!(SandboxDenialHint::detect(
            "macos/seatbelt",
            SEATBELT,
            b"touch: Read-only file system"
        )
        .is_none());
    }

    #[test]
    fn detect_survives_non_utf8_stderr() {
        let mut stderr = vec![0xff, 0xfe];
        stderr.extend_from_slice(b" bash: fork: Operation not permitted");
        assert!(SandboxDenialHint::detect("macos/seatbelt", SEATBELT, &stderr).is_some());
    }

    #[test]
    fn denial_hint_defaults_to_absent_on_older_records() {
        // `SandboxOutput` is persisted; a record written before this field
        // existed must still deserialize.
        let out: SandboxOutput = serde_json::from_str(
            r#"{"stdout":[],"stderr":[],"exit_code":0,"signal":null,"truncated":false,"duration_ms":1}"#,
        )
        .expect("legacy record deserializes");
        assert!(out.denial_hint.is_none());
    }
}
