//! Durable, id-addressed artifact store.
//!
//! An "artifact" is a byte blob a session produced or received: an image a tool
//! generated, a file a user uploaded, an exported transcript. The store is the
//! **authoritative settlement** for those bytes — not any wire event.
//!
//! This matters because the `agent_trace` stream is best-effort (a lagging
//! receiver of the run's bounded broadcast flow channel drops frames rather
//! than backpressuring the agent loop). A UI
//! that treated a live event as the record of truth would show permanent ghosts
//! whenever a frame is dropped. So live notifications are content-free
//! invalidation pings and every consumer re-reads [`ArtifactStore::list`].
//!
//! # Layout
//!
//! ```text
//! <root>/<encoded_session>/<id>.bin     raw bytes
//! <root>/<encoded_session>/<id>.json    the [`ArtifactRecord`] sidecar
//! ```
//!
//! There is no index file and no database table: [`ArtifactStore::list`] is a
//! `read_dir` over the sidecars. Records are immutable once written, and writes
//! go through a temp file + rename so a crash never publishes a half-written
//! blob.
//!
//! Sessions are isolated *structurally*: a session's artifacts only exist under
//! the directory its key encodes to, and [`encode_session_key`] is injective
//! (`%` is itself encoded, and the empty key maps to a reserved name the
//! encoder can never produce), so no two distinct keys can collide on one
//! directory. A reader holding session A's key cannot name a path into session
//! B's directory.

mod store;
pub(crate) mod tray;

pub use store::{ArtifactStore, MAX_ARTIFACTS_PER_SESSION, MAX_ARTIFACT_BYTES};

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use crate::utils::paths::is_windows_reserved_name;

/// Percent-encode set for turning a session key into one path component.
///
/// Keeps only `[A-Za-z0-9]`, `-` and `_`; everything else — including `:`,
/// `/`, `\`, `.` and `%` itself — is escaped. Three properties fall out:
///
/// * **Windows-safe.** Session keys look like `agent:main:main`, and `:` is
///   illegal in a Windows path component. Joining the raw key made
///   `create_dir_all` fail on Windows (the bug this set exists to prevent).
/// * **Traversal-safe.** `.` is encoded, so the result can never be `.` or
///   `..`, and no separator survives.
/// * **Injective.** `%` is encoded, so distinct keys always encode distinctly.
///   The empty key is the one key the encoding alone cannot distinguish: it
///   maps to a reserved directory name (see [`EMPTY_SESSION_DIR`]) that no
///   encoded key can produce, so it cannot collide with a real key either.
const SESSION_KEY_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_');

/// Directory name used when a session key encodes to nothing (the empty key).
///
/// Must be unreachable through the encoder: `_` is not, because `_` is one of
/// the characters the encode set leaves alone, so `encode_session_key("_")`
/// would collide with the empty key. A name holding a bare `%` is unreachable,
/// because the encoder escapes `%` itself and never emits one.
///
/// Renaming this renames the directory of an already-stored empty-key
/// session: its artifacts stay under the previous name and are no longer
/// listed. Keys that are not empty keep their encoding, so every other
/// session's directory is unaffected.
const EMPTY_SESSION_DIR: &str = "%empty";

/// Encode a raw session key (e.g. `agent:main:main`) into a single, portable
/// path component.
///
/// Shared with the media cache so both agree on where a session's files live —
/// see `SESSION_KEY_ENCODE_SET` for the guarantees this provides.
///
/// On Windows, a key that encodes to a device name (`CON`, `NUL`, `COM1`, …)
/// gets a leading `%`: Win32 resolves such a component to the device rather
/// than a directory, so it could not hold a session's artifacts at all. `%` is
/// a spelling the encoder never emits (it escapes `%` itself), so the mapping
/// stays injective. Other platforms keep the original encoding, preserving
/// access to existing directories whose names are valid there.
#[must_use]
pub fn encode_session_key(session_key: &str) -> String {
    let encoded = utf8_percent_encode(session_key, SESSION_KEY_ENCODE_SET).to_string();
    if encoded.is_empty() {
        return EMPTY_SESSION_DIR.to_string();
    }
    #[cfg(windows)]
    if is_windows_reserved_name(&encoded) {
        return format!("%{encoded}");
    }
    encoded
}

/// Where an artifact came from.
///
/// Stamped by the call site, never sniffed from the bytes: only the caller
/// knows whether it is handling an upload, a tool result, or an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactOrigin {
    /// Received from the user / channel (an upload, an attachment).
    Inbound,
    /// Produced by a tool during a run (a generated image, a rendered chart).
    Outbound,
    /// Generated by Aleph on demand (an exported session transcript).
    Export,
    /// Published by the agent as the finished work product.
    ///
    /// This is the one origin that answers "what did you actually make for
    /// me?". A transcript export is the *conversation*; a deliverable is the
    /// report, the analysis, the document the conversation was for. Panel can
    /// offer a browser action for HTML rendered by the publishing tool.
    Deliverable,
}

/// Immutable metadata for one stored artifact.
///
/// Persisted verbatim as the `<id>.json` sidecar and returned as-is over the
/// gateway, so the field names are wire-visible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    /// UUID v4, lowercase hyphenated. Also the on-disk basename.
    pub id: String,
    /// Raw session key, e.g. `agent:main:main` (not the encoded directory).
    pub session_key: String,
    /// Run that produced it, when known.
    pub run_id: Option<String>,
    /// Who put it here.
    pub origin: ArtifactOrigin,
    /// Display name. Sanitized: never contains directory components.
    pub filename: String,
    /// MIME type as stamped by the call site, normalized.
    pub mime_type: String,
    /// Size of the blob in bytes.
    pub size: u64,
    /// Creation time, unix milliseconds.
    pub created_at: i64,
}

impl ArtifactRecord {
    /// HTML generated by Aleph's renderer can be served inline. HTML from a
    /// tool or an upload stays a download regardless of its stated MIME type.
    pub(crate) fn is_rendered_html(&self) -> bool {
        let rendered = match self.origin {
            ArtifactOrigin::Export | ArtifactOrigin::Deliverable => true,
            ArtifactOrigin::Inbound | ArtifactOrigin::Outbound => false,
        };
        let base = self.mime_type.split(';').next().unwrap_or_default();
        rendered && base.trim().eq_ignore_ascii_case("text/html")
    }
}

/// Errors from artifact store operations.
#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    /// Payload is larger than [`MAX_ARTIFACT_BYTES`].
    #[error("artifact is {size} bytes, exceeding the {max} byte limit")]
    TooLarge { size: u64, max: u64 },

    /// The id is not a bare lowercase hyphenated UUID. Rejecting these is what
    /// keeps a client-supplied id from naming a path.
    #[error("invalid artifact id: {0}")]
    InvalidId(String),

    /// The requested download offset is past the end of the blob.
    #[error("artifact offset is outside the file")]
    InvalidOffset,

    /// No artifact with that id under that session.
    #[error("artifact not found: {0}")]
    NotFound(String),

    /// Sidecar could not be encoded or decoded.
    #[error("artifact metadata error: {0}")]
    Metadata(#[from] serde_json::Error),

    /// Filesystem failure.
    #[error("artifact I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// The Aleph data directory could not be resolved.
    #[error("cannot resolve artifact root: {0}")]
    Root(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_session_key_escapes_windows_illegal_chars() {
        let encoded = encode_session_key("agent:main:main");
        assert_eq!(encoded, "agent%3Amain%3Amain");
        assert!(!encoded.contains(':'), "colon is illegal on Windows");
    }

    #[test]
    fn encode_session_key_cannot_produce_traversal() {
        assert_eq!(encode_session_key(".."), "%2E%2E");
        assert_eq!(encode_session_key("."), "%2E");
        assert_eq!(encode_session_key("a/../b"), "a%2F%2E%2E%2Fb");
        assert_eq!(encode_session_key("a\\b"), "a%5Cb");
    }

    #[test]
    fn encode_session_key_is_injective() {
        // '%' is escaped, so a key that looks like an encoding of another key
        // does not collide with it.
        assert_ne!(encode_session_key("a:b"), encode_session_key("a%3Ab"));
        assert_eq!(encode_session_key("a%3Ab"), "a%253Ab");
        // The empty key maps to a reserved name the encoder cannot produce,
        // so it shares its directory with no other key — not with "_", which
        // the encode set leaves untouched.
        assert_ne!(encode_session_key(""), encode_session_key("_"));
        assert_ne!(encode_session_key(""), encode_session_key("%empty"));
        assert_ne!(encode_session_key("_"), encode_session_key("%empty"));
    }

    #[test]
    fn encode_session_key_handles_empty_key() {
        assert_eq!(encode_session_key(""), EMPTY_SESSION_DIR);
    }

    /// Win32 resolves a bare device name (case-insensitively) to the device
    /// even as a directory component, so the encoder must never hand one back
    /// verbatim: `create_dir_all` would fail or address the device.
    #[cfg(windows)]
    #[test]
    fn encode_session_key_avoids_windows_device_names() {
        for key in ["CON", "con", "NUL", "PRN", "COM1", "LPT9"] {
            let encoded = encode_session_key(key);
            assert!(
                !is_windows_reserved_name(&encoded),
                "{key:?} -> {encoded:?}"
            );
            assert_eq!(encoded, format!("%{key}"));
        }
        // Prefixing keeps the mapping injective: no other key encodes to the
        // same name, because the encoder escapes `%`.
        assert_ne!(encode_session_key("CON"), encode_session_key("%CON"));
        // Names the device rule does not match keep their encoding.
        assert_eq!(encode_session_key("console"), "console");
        assert_eq!(encode_session_key("agent:main:main"), "agent%3Amain%3Amain");
    }

    #[cfg(not(windows))]
    #[test]
    fn encode_session_key_preserves_non_windows_device_names() {
        for key in ["CON", "con", "NUL", "PRN", "COM1", "LPT9"] {
            assert_eq!(encode_session_key(key), key);
        }
        assert_eq!(encode_session_key("%CON"), "%25CON");
    }

    /// Drift guard against the shared wire vocabulary.
    ///
    /// The Panel matches `origin` as a bare string (so an origin it has never
    /// heard of still renders instead of failing to deserialize), which means
    /// nothing on that side would fail if this enum's `serde` spelling moved.
    /// Both sides read `aleph_protocol::artifact`; this asserts the enum still
    /// agrees with it. Written as an exhaustive `match` so a new variant cannot
    /// be added without deciding on its token here.
    #[test]
    fn every_origin_serializes_to_its_shared_token() {
        use aleph_protocol::artifact as wire;

        for origin in [
            ArtifactOrigin::Inbound,
            ArtifactOrigin::Outbound,
            ArtifactOrigin::Export,
            ArtifactOrigin::Deliverable,
        ] {
            let expected = match origin {
                ArtifactOrigin::Inbound => wire::ORIGIN_INBOUND,
                ArtifactOrigin::Outbound => wire::ORIGIN_OUTBOUND,
                ArtifactOrigin::Export => wire::ORIGIN_EXPORT,
                ArtifactOrigin::Deliverable => wire::ORIGIN_DELIVERABLE,
            };
            assert_eq!(
                serde_json::to_string(&origin).unwrap(),
                format!("\"{expected}\"")
            );
            assert_eq!(
                serde_json::from_str::<ArtifactOrigin>(&format!("\"{expected}\"")).unwrap(),
                origin
            );
        }
    }
}
