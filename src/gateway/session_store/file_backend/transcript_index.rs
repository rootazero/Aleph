use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::gateway::session_store::types::MessageRecord;
use crate::session::projection::parse_source_seq;

const MAX_CACHED_TRANSCRIPTS: usize = 128;

#[derive(Debug)]
pub(super) struct TranscriptIndex {
    source_seqs: HashSet<u64>,
    message_count: i64,
}

impl TranscriptIndex {
    pub(super) fn from_rows(key: &str, rows: &[MessageRecord]) -> Self {
        Self {
            source_seqs: rows
                .iter()
                .filter_map(|row| parse_source_seq(&row.id, key))
                .collect(),
            message_count: rows.len() as i64,
        }
    }

    pub(super) fn contains(&self, seq: u64) -> bool {
        self.source_seqs.contains(&seq)
    }

    pub(super) fn append(&mut self, seq: u64) {
        self.source_seqs.insert(seq);
        self.message_count += 1;
    }

    pub(super) fn message_count(&self) -> i64 {
        self.message_count
    }
}

/// Derived from transcript rows, accessed under the session's metadata lock.
/// Eviction only costs a rebuild; the transcript remains the source of truth.
#[derive(Debug, Default)]
pub(super) struct TranscriptIndexes {
    entries: Mutex<HashMap<String, TranscriptIndex>>,
}

impl TranscriptIndexes {
    pub(super) fn take(&self, key: &str) -> Option<TranscriptIndex> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
    }

    pub(super) fn invalidate(&self, key: &str) {
        self.take(key);
    }

    pub(super) fn insert(&self, key: &str, index: TranscriptIndex) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= MAX_CACHED_TRANSCRIPTS && !entries.contains_key(key) {
            if let Some(evict) = entries.keys().next().cloned() {
                entries.remove(&evict);
            }
        }
        entries.insert(key.to_owned(), index);
    }
}
