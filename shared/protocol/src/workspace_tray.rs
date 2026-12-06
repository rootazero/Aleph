//! Private workspace tray over an authenticated Gateway connection.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const METHOD: &str = "artifacts.tray";
/// Each base64 fragment fits the ordinary v1 JSON string limit.
pub const BASE64_FRAGMENT_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize, Serialize)]
pub struct TrayChunk {
    pub filename: String,
    pub size: u64,
    pub offset: u64,
    pub data: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TrayRequest {
    List,
    PinArtifact {
        session_key: String,
        id: String,
    },
    Upload {
        id: Uuid,
        filename: String,
        mime_type: String,
        size: u64,
        offset: u64,
        data: Vec<String>,
    },
    Read {
        id: Uuid,
        offset: u64,
    },
    Remove {
        id: Uuid,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraySource {
    File,
    Artifact { session_key: String, id: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TrayItem {
    pub id: Uuid,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub pinned_at: i64,
    pub source: TraySource,
}
