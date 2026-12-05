//! Durable, session-scoped operation receipts for Code worker effects.
//!
//! A successful [`Claim::Claimed`] is the exclusive authorization to start the
//! operation's effects. Every other claimant receives [`Claim::Existing`] and
//! must inspect the stored status (and any referenced run or candidate) rather
//! than repeating those effects. In particular, a pending receipt left by a
//! restart is not permission to launch again.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::utils::atomic_io::{with_file_lock, write_atomic};

/// Identity of one idempotent operation within its owning session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationKey<'a> {
    pub session_key: &'a str,
    pub operation_id: &'a str,
}

impl<'a> OperationKey<'a> {
    #[must_use]
    pub const fn new(session_key: &'a str, operation_id: &'a str) -> Self {
        Self {
            session_key,
            operation_id,
        }
    }
}

/// Whether the operation's effects still need recovery inspection or have a
/// terminal result recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptState {
    Pending,
    Settled,
}

/// Durable record for one operation.
///
/// `status` is deliberately opaque to this component. Its producer may store
/// any JSON value, including worker-specific progress and recovery references.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationReceipt {
    pub session_key: String,
    pub operation_id: String,
    pub request_fingerprint: String,
    pub revision: u64,
    pub state: ReceiptState,
    pub status: Value,
}

/// Result of atomically claiming an operation identity.
#[derive(Debug, Clone, PartialEq)]
pub enum Claim {
    /// This call persisted the first receipt and alone may start the effects.
    Claimed(OperationReceipt),
    /// The identity already existed. Validate and recover this receipt; do not
    /// start another launch or application merely because it is still pending.
    Existing(OperationReceipt),
}

impl Claim {
    #[must_use]
    pub fn receipt(&self) -> &OperationReceipt {
        match self {
            Self::Claimed(receipt) | Self::Existing(receipt) => receipt,
        }
    }

    #[must_use]
    pub fn into_receipt(self) -> OperationReceipt {
        match self {
            Self::Claimed(receipt) | Self::Existing(receipt) => receipt,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReceiptError {
    #[error("operation `{operation_id}` has no receipt")]
    NotFound { operation_id: String },
    #[error("operation identity was already claimed with a different request fingerprint")]
    FingerprintMismatch,
    #[error("receipt revision changed: expected {expected}, found {actual}")]
    RevisionMismatch { expected: u64, actual: u64 },
    #[error("settled receipt at revision {revision} is immutable")]
    AlreadySettled { revision: u64 },
    #[error("receipt revision cannot be advanced beyond u64::MAX")]
    RevisionExhausted,
    #[error("stored receipt identity does not match its session and operation path")]
    IdentityMismatch,
    #[error("receipt metadata error: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error("receipt I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Persistence interface for idempotent Code worker operations.
///
/// Implementations must make `claim` atomic across every caller sharing the
/// same durable store. `compare_and_transition` must perform fingerprint,
/// revision, and mutability checks in the same atomic boundary as its write.
pub trait OperationReceiptStore: Send + Sync {
    fn claim(
        &self,
        key: OperationKey<'_>,
        request_fingerprint: &str,
        pending_status: Value,
    ) -> Result<Claim, ReceiptError>;

    fn status(&self, key: OperationKey<'_>) -> Result<Option<OperationReceipt>, ReceiptError>;

    fn compare_and_transition(
        &self,
        key: OperationKey<'_>,
        request_fingerprint: &str,
        expected_revision: u64,
        next_state: ReceiptState,
        next_status: Value,
    ) -> Result<OperationReceipt, ReceiptError>;

    fn settle(
        &self,
        key: OperationKey<'_>,
        request_fingerprint: &str,
        expected_revision: u64,
        final_status: Value,
    ) -> Result<OperationReceipt, ReceiptError> {
        self.compare_and_transition(
            key,
            request_fingerprint,
            expected_revision,
            ReceiptState::Settled,
            final_status,
        )
    }
}

/// Filesystem-backed receipt store.
///
/// Each operation has one JSON receipt and one advisory-lock sidecar. The lock
/// makes check-and-write a single cross-process critical section; publication
/// uses the shared fsync-and-rename helper so readers never observe partial
/// JSON and the directory entry is durable before the method returns.
pub struct FileOperationReceiptStore {
    root: PathBuf,
}

impl FileOperationReceiptStore {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn session_dir(&self, session_key: &str) -> PathBuf {
        self.root.join(encode_path_segment(session_key))
    }

    fn receipt_path(&self, key: OperationKey<'_>) -> PathBuf {
        self.session_dir(key.session_key)
            .join(format!("{}.json", operation_path_segment(key.operation_id)))
    }

    fn lock_path(&self, key: OperationKey<'_>) -> PathBuf {
        self.session_dir(key.session_key)
            .join(format!("{}.lock", operation_path_segment(key.operation_id)))
    }
}

impl OperationReceiptStore for FileOperationReceiptStore {
    fn claim(
        &self,
        key: OperationKey<'_>,
        request_fingerprint: &str,
        pending_status: Value,
    ) -> Result<Claim, ReceiptError> {
        fs::create_dir_all(self.session_dir(key.session_key))?;
        let path = self.receipt_path(key);
        with_receipt_lock(&self.lock_path(key), || {
            if let Some(existing) = read_optional(&path, key)? {
                validate_fingerprint(&existing, request_fingerprint)?;
                return Ok(Claim::Existing(existing));
            }

            let receipt = OperationReceipt {
                session_key: key.session_key.to_owned(),
                operation_id: key.operation_id.to_owned(),
                request_fingerprint: request_fingerprint.to_owned(),
                revision: 0,
                state: ReceiptState::Pending,
                status: pending_status,
            };
            write_receipt(&path, &receipt)?;
            Ok(Claim::Claimed(receipt))
        })
    }

    fn status(&self, key: OperationKey<'_>) -> Result<Option<OperationReceipt>, ReceiptError> {
        read_optional(&self.receipt_path(key), key)
    }

    fn compare_and_transition(
        &self,
        key: OperationKey<'_>,
        request_fingerprint: &str,
        expected_revision: u64,
        next_state: ReceiptState,
        next_status: Value,
    ) -> Result<OperationReceipt, ReceiptError> {
        fs::create_dir_all(self.session_dir(key.session_key))?;
        let path = self.receipt_path(key);
        with_receipt_lock(&self.lock_path(key), || {
            let current = read_optional(&path, key)?.ok_or_else(|| ReceiptError::NotFound {
                operation_id: key.operation_id.to_owned(),
            })?;
            validate_fingerprint(&current, request_fingerprint)?;
            if current.revision != expected_revision {
                return Err(ReceiptError::RevisionMismatch {
                    expected: expected_revision,
                    actual: current.revision,
                });
            }
            if current.state == ReceiptState::Settled {
                return Err(ReceiptError::AlreadySettled {
                    revision: current.revision,
                });
            }
            let revision = current
                .revision
                .checked_add(1)
                .ok_or(ReceiptError::RevisionExhausted)?;

            let next = OperationReceipt {
                revision,
                state: next_state,
                status: next_status,
                ..current
            };
            write_receipt(&path, &next)?;
            Ok(next)
        })
    }
}

fn validate_fingerprint(
    receipt: &OperationReceipt,
    request_fingerprint: &str,
) -> Result<(), ReceiptError> {
    if receipt.request_fingerprint != request_fingerprint {
        return Err(ReceiptError::FingerprintMismatch);
    }
    Ok(())
}

fn read_optional(
    path: &Path,
    key: OperationKey<'_>,
) -> Result<Option<OperationReceipt>, ReceiptError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let receipt: OperationReceipt = serde_json::from_slice(&bytes)?;
    if receipt.session_key != key.session_key || receipt.operation_id != key.operation_id {
        return Err(ReceiptError::IdentityMismatch);
    }
    Ok(Some(receipt))
}

fn write_receipt(path: &Path, receipt: &OperationReceipt) -> Result<(), ReceiptError> {
    write_atomic(path, &serde_json::to_vec(receipt)?)?;
    Ok(())
}

/// Preserve domain errors through the existing lock's `io::Result` boundary
/// while leaving lock-acquisition and filesystem failures in `ReceiptError::Io`.
fn with_receipt_lock<T>(
    path: &Path,
    operation: impl FnOnce() -> Result<T, ReceiptError>,
) -> Result<T, ReceiptError> {
    with_file_lock(path, |_| match operation() {
        Ok(value) => Ok(Ok(value)),
        Err(ReceiptError::Io(error)) => Err(error),
        Err(error) => Ok(Err(error)),
    })?
}

// Keep the same injective, portable session-directory encoding as the
// Artifact Store. Operation IDs are hashed separately below because they are
// external input and may be arbitrarily long.
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_');
const EMPTY_PATH_SEGMENT: &str = "%empty";

fn encode_path_segment(raw: &str) -> String {
    let encoded = utf8_percent_encode(raw, PATH_SEGMENT_ENCODE_SET).to_string();
    if encoded.is_empty() {
        return EMPTY_PATH_SEGMENT.to_owned();
    }
    #[cfg(windows)]
    if is_windows_reserved_name(&encoded) {
        return format!("%{encoded}");
    }
    encoded
}

fn operation_path_segment(operation_id: &str) -> String {
    hex::encode(Sha256::digest(operation_id.as_bytes()))
}

#[cfg(windows)]
fn is_windows_reserved_name(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name
        .find(['.', ':'])
        .and_then(|index| name.get(..index))
        .unwrap_or(name)
        .trim_end();
    RESERVED
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

#[cfg(test)]
#[path = "receipts/tests.rs"]
mod tests;
