//! Private, versioned stdio protocol for the Skills provider.

pub mod domain;

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use domain::{SkillManifest, SkillMetadata, SkillSource};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PROTOCOL_VERSION: u16 = 1;
pub const PROVIDER_ID: &str = "aleph-skills-provider";
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_RESOURCE_BYTES: usize = 1024 * 1024;
pub const MAX_RESOURCE_PATHS: usize = 1024;
pub const MAX_ROOTS: usize = 256;
pub const MAX_MANIFESTS: usize = 4096;

/// Filesystem paths cross stdio between processes on the same host. `OsString`
/// preserves native path bytes or code units, including non-Unicode names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WirePath(OsString);

impl WirePath {
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    pub fn is_relative_file(&self) -> bool {
        let path = self.as_path();
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
    }
}

impl From<PathBuf> for WirePath {
    fn from(path: PathBuf) -> Self {
        Self(path.into_os_string())
    }
}

impl From<WirePath> for PathBuf {
    fn from(path: WirePath) -> Self {
        Self::from(path.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootLayout {
    Directory,
    /// The native directory that declares Markdown CLI tools.
    MarkdownTools,
    Manifest,
}

/// Ordered and authorized by Core. A plugin's registered identity is in `source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootSpec {
    pub id: String,
    pub path: WirePath,
    pub layout: RootLayout,
    pub source: SkillSource,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationKey {
    pub scope: String,
    pub input_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillTicket {
    pub key: ObservationKey,
    pub root_id: String,
    pub relative_manifest_path: WirePath,
    pub digest: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSummary {
    pub metadata: SkillMetadata,
    pub ticket: SkillTicket,
    /// True only when this observation found one physical candidate for the identifier.
    pub unique_source: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogIssue {
    pub root_id: String,
    pub relative_manifest_path: Option<WirePath>,
    pub error: WireError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogObservation {
    pub key: ObservationKey,
    pub complete: bool,
    pub entries: Vec<SkillSummary>,
    pub issues: Vec<CatalogIssue>,
}

impl CatalogObservation {
    /// Validate shape and provenance against the request before publication.
    /// Core separately checks the currently authorized scope and generations.
    pub fn validate(&self, key: &ObservationKey, roots: &[RootSpec]) -> Result<(), WireError> {
        validate_catalog_request(key, roots)?;
        if &self.key != key
            || self.entries.len() > MAX_MANIFESTS
            || self.issues.len() > MAX_MANIFESTS
        {
            return Err(WireError::InvalidObservation);
        }
        let roots: HashMap<_, _> = roots.iter().map(|root| (root.id.as_str(), root)).collect();
        let mut paths = HashSet::with_capacity(self.entries.len());
        for entry in &self.entries {
            let ticket = &entry.ticket;
            let Some(root) = roots.get(ticket.root_id.as_str()) else {
                return Err(WireError::InvalidObservation);
            };
            let path = &ticket.relative_manifest_path;
            let id = entry.metadata.id.as_str();
            if &ticket.key != key
                || entry.metadata.source != root.source
                || id.is_empty()
                || id.chars().any(|c| c.is_control() || c.is_whitespace())
                || !path.is_relative_file()
                || (root.layout == RootLayout::Manifest
                    && root.path.as_path().file_name() != Some(path.as_path().as_os_str()))
                || !paths.insert((ticket.root_id.as_str(), path))
            {
                return Err(WireError::InvalidObservation);
            }
        }
        if self.issues.iter().any(|issue| {
            !roots.contains_key(issue.root_id.as_str())
                || issue
                    .relative_manifest_path
                    .as_ref()
                    .is_some_and(|path| !path.is_relative_file())
        }) {
            return Err(WireError::InvalidObservation);
        }
        Ok(())
    }
}

pub fn validate_catalog_request(key: &ObservationKey, roots: &[RootSpec]) -> Result<(), WireError> {
    if key.scope.is_empty() {
        return Err(WireError::InvalidObservation);
    }
    if roots.len() > MAX_ROOTS {
        return Err(WireError::Capacity);
    }
    let mut ids = HashSet::with_capacity(roots.len());
    if roots.iter().any(|root| {
        root.id.is_empty() || !root.path.as_path().is_absolute() || !ids.insert(root.id.as_str())
    }) {
        return Err(WireError::InvalidObservation);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderRequest {
    Hello {
        protocol_version: u16,
    },
    Catalog {
        key: ObservationKey,
        roots: Vec<RootSpec>,
    },
    Read {
        ticket: SkillTicket,
    },
    ReadResource {
        ticket: SkillTicket,
        relative_path: WirePath,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDocument {
    pub ticket: SkillTicket,
    pub manifest: SkillManifest,
    /// Original Markdown for Core consent and preprocessing.
    pub source_text: String,
    pub resources: Vec<WirePath>,
}

impl SkillDocument {
    /// Confirm the body belongs to the authorized catalog entry. A consumer
    /// still has to check that the entry's scope and generations are current.
    pub fn validate(&self, expected: &SkillSummary) -> Result<(), WireError> {
        let mut resource_paths =
            HashSet::with_capacity(self.resources.len().min(MAX_RESOURCE_PATHS));
        if self.ticket != expected.ticket
            || self.manifest.metadata() != &expected.metadata
            || self.source_text.len() > MAX_MANIFEST_BYTES
            || manifest_digest(self.source_text.as_bytes()) != self.ticket.digest
            || self.resources.len() > MAX_RESOURCE_PATHS
            || self
                .resources
                .iter()
                .any(|path| !path.is_relative_file() || !resource_paths.insert(path))
        {
            return Err(WireError::InvalidObservation);
        }
        Ok(())
    }
}

pub fn manifest_digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderReply {
    Hello {
        protocol_version: u16,
        provider: String,
    },
    Catalog(CatalogObservation),
    Read(Box<SkillDocument>),
    Resource {
        ticket: SkillTicket,
        relative_path: WirePath,
        content: String,
    },
    Shutdown,
    Error(WireError),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WireError {
    #[error("skills protocol version mismatch")]
    ProtocolVersion,
    #[error("skills frame exceeds the byte limit")]
    FrameTooLarge,
    #[error("incomplete or invalid skills frame")]
    InvalidFrame,
    #[error("skills I/O failed: {0}")]
    Io(String),
    #[error("skills catalog capacity exceeded")]
    Capacity,
    #[error("skills catalog observation does not match the request")]
    InvalidObservation,
    #[error("skills root could not be read: {0}")]
    UnreadableRoot(String),
    #[error("invalid skill manifest: {0}")]
    InvalidManifest(String),
    #[error("skill manifest or resource exceeds the byte limit")]
    DocumentTooLarge,
    #[error("the skill changed or its catalog observation expired")]
    StaleTicket,
    #[error("skill path is outside the allowed root")]
    InvalidPath,
    #[error("skill resource not found")]
    NotFound,
}

impl From<io::Error> for WireError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            Self::InvalidFrame
        } else {
            Self::Io(error.to_string())
        }
    }
}

/// Validate the little-endian length prefix before allocating a frame buffer.
pub fn frame_len(prefix: [u8; 4]) -> Result<usize, WireError> {
    let length = u32::from_le_bytes(prefix) as usize;
    match length {
        0 => Err(WireError::InvalidFrame),
        n if n > MAX_FRAME_BYTES => Err(WireError::FrameTooLarge),
        n => Ok(n),
    }
}

struct FrameBuffer(Vec<u8>);

impl Write for FrameBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_BYTES - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Encode a bounded JSON body. Async stdio uses the same framing as `write_frame`.
pub fn encode_frame_body<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
    let mut body = FrameBuffer(Vec::new());
    serde_json::to_writer(&mut body, value).map_err(|error| {
        if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
            WireError::FrameTooLarge
        } else {
            WireError::InvalidFrame
        }
    })?;
    Ok(body.0)
}

pub fn decode_frame_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, WireError> {
    if body.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge);
    }
    serde_json::from_slice(body).map_err(|_| WireError::InvalidFrame)
}

pub fn write_frame<W: Write, T: Serialize>(mut writer: W, value: &T) -> Result<(), WireError> {
    let body = encode_frame_body(value)?;
    writer.write_all(&(body.len() as u32).to_le_bytes())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

/// Only EOF before any header bytes is a clean stream close.
pub fn read_frame<R: Read, T: DeserializeOwned>(mut reader: R) -> Result<Option<T>, WireError> {
    let mut prefix = [0; 4];
    loop {
        match reader.read(&mut prefix[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    reader.read_exact(&mut prefix[1..])?;
    let mut body = vec![0; frame_len(prefix)?];
    reader.read_exact(&mut body)?;
    decode_frame_body(&body).map(Some)
}

#[cfg(test)]
mod tests;
