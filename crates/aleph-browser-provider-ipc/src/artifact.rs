use std::num::NonZeroU64;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

pub const MAX_CHUNK_BYTES: usize = 32 * 1024;
pub const MAX_TRANSFER_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TransferId(pub NonZeroU64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferManifest {
    pub transfer: TransferId,
    pub len: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferChunk {
    pub transfer: TransferId,
    pub offset: u64,
    #[serde(with = "bytes")]
    pub bytes: Vec<u8>,
}

impl TransferChunk {
    pub fn next_offset(&self, manifest: &TransferManifest, expected_offset: u64) -> Option<u64> {
        if self.transfer != manifest.transfer
            || self.offset != expected_offset
            || self.bytes.is_empty()
            || self.bytes.len() > MAX_CHUNK_BYTES
            || manifest.len > MAX_TRANSFER_BYTES
        {
            return None;
        }
        self.offset
            .checked_add(self.bytes.len() as u64)
            .filter(|end| *end <= manifest.len)
    }
}

pub(crate) mod bytes {
    use super::*;
    use serde::{de::Error, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let input = <&str>::deserialize(deserializer)?;
        STANDARD.decode(input).map_err(D::Error::custom)
    }
}
