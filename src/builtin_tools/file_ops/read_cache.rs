//! Cross-turn "unchanged re-read" detection for `file_read`.
//!
//! A model that re-issues the *same* `file_read` (identical path / offset /
//! limit) across turns re-pays the full token cost every time, and tight read
//! loops (read → think → read the same thing again) can stall a run. `file_read`
//! results are deliberately never persisted to the result store — see the §3.2
//! invariant "no read-file-marker loop" (`tools::result_processing`) — so the
//! per-turn spill path offers no protection on this code path specifically.
//!
//! Only callers with a known session may reuse a prior read. For the same
//! (session, canonical path, offset, limit), compare the modification time
//! and a digest of the bytes actually read. Metadata alone can describe a
//! later write or miss a same-size rewrite within one timestamp tick.
//! A missing timestamp invalidates the entry and returns full content.

use std::collections::{HashMap, VecDeque};
use std::time::SystemTime;

use crate::sync_primitives::{Arc, Mutex};

/// A shared registry can serve independent conversations.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ReadKey {
    session: String,
    path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

/// What we remember about the last time this exact window was read.
#[derive(Clone, Copy)]
struct ReadFingerprint {
    mtime: SystemTime,
    digest: [u8; 32],
    /// Count of *consecutive* unchanged re-reads already served as a stub
    /// (0 means the last observation rendered full content).
    repeats: u32,
}

/// Outcome of observing a read against the cache.
pub(super) enum ReadCacheDecision {
    /// File is new, changed, or unverifiable: execute and render in full.
    Fresh,
    /// Identical re-read of an unchanged file: the caller may serve a stub.
    /// `repeats` is 1 for the first stub and escalates on each further repeat.
    Unchanged { repeats: u32 },
}

/// Per-instance fingerprint store, shared across `Clone`s of one `FileReadTool`
/// across sessions. Hashing and filesystem access occur outside the lock.
#[derive(Clone, Default)]
pub(super) struct ReadCache {
    // Pair the map with an `insertion_order` VecDeque so the cap
    // eviction policy is FIFO (the oldest-inserted key is dropped
    // when the cap is exceeded) rather than SipHash-permutation-
    // dependent. The deque is kept in sync on every insert / remove
    // so the cap test is deterministic across runs.
    inner: Arc<Mutex<ReadCacheInner>>,
}

#[derive(Default)]
struct ReadCacheInner {
    map: HashMap<ReadKey, ReadFingerprint>,
    insertion_order: VecDeque<ReadKey>,
}

/// Bound the number of windows across all sessions. Evicted windows render
/// in full the next time they are read.
const MAX_READ_CACHE_ENTRIES: usize = 10_000;

impl ReadCache {
    /// Record this read and decide whether the caller may skip full rendering.
    ///
    /// Unknown callers never share a cache entry. An unverifiable read
    /// invalidates both the cached window and its FIFO position.
    pub(super) fn observe(
        &self,
        session: Option<String>,
        path: &str,
        offset: Option<u64>,
        limit: Option<u64>,
        fingerprint: Option<(SystemTime, [u8; 32])>,
    ) -> ReadCacheDecision {
        let Some(session) = session else {
            return ReadCacheDecision::Fresh;
        };
        let key = ReadKey {
            session,
            path: path.to_string(),
            offset,
            limit,
        };

        // Poison-safe per P7: recover the guard rather than panicking.
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        let Some((mtime, digest)) = fingerprint else {
            if inner.map.remove(&key).is_some() {
                inner.insertion_order.retain(|k| k != &key);
            }
            return ReadCacheDecision::Fresh;
        };

        if let Some(fp) = inner.map.get_mut(&key) {
            if fp.mtime == mtime && fp.digest == digest {
                fp.repeats = fp.repeats.saturating_add(1);
                return ReadCacheDecision::Unchanged {
                    repeats: fp.repeats,
                };
            }
            inner.insertion_order.retain(|k| k != &key);
        }
        inner.insertion_order.push_back(key.clone());
        inner.map.insert(
            key,
            ReadFingerprint {
                mtime,
                digest,
                repeats: 0,
            },
        );
        if inner.map.len() > MAX_READ_CACHE_ENTRIES {
            if let Some(evicted) = inner.insertion_order.pop_front() {
                inner.map.remove(&evicted);
            }
        }
        ReadCacheDecision::Fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use sha2::{Digest, Sha256};

    const CONTENT: [u8; 32] = [1; 32];

    fn t0() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000)
    }

    #[test]
    fn cloned_tool_keeps_sessions_independent() {
        let cache = ReadCache::default();
        let sibling = cache.clone();
        let fp = Some((t0(), CONTENT));
        let read = |cache: &ReadCache, session: &str| {
            cache.observe(Some(session.to_owned()), "/a.txt", None, None, fp)
        };
        assert!(matches!(read(&cache, "a"), ReadCacheDecision::Fresh));
        assert!(matches!(read(&sibling, "b"), ReadCacheDecision::Fresh));
        assert!(matches!(
            read(&sibling, "a"),
            ReadCacheDecision::Unchanged { repeats: 1 }
        ));
    }

    #[test]
    fn unscoped_reads_never_share_or_populate_the_cache() {
        let cache = ReadCache::default();
        for _ in 0..2 {
            assert!(matches!(
                cache.observe(None, "/a.txt", None, None, Some((t0(), CONTENT))),
                ReadCacheDecision::Fresh
            ));
        }
        let inner = cache.inner.lock().unwrap();
        assert!(inner.map.is_empty());
        assert!(inner.insertion_order.is_empty());
    }

    #[test]
    fn invalidated_window_cannot_consume_a_fifo_eviction() {
        let cache = ReadCache::default();
        let read = |offset, fp| cache.observe(Some("s".into()), "/a.txt", Some(offset), None, fp);
        let fp = Some((t0(), CONTENT));
        read(0, fp);
        read(0, None);
        for offset in 1..=MAX_READ_CACHE_ENTRIES as u64 + 1 {
            read(offset, fp);
        }
        let inner = cache.inner.lock().unwrap();
        assert_eq!(inner.map.len(), MAX_READ_CACHE_ENTRIES);
        assert_eq!(inner.insertion_order.len(), MAX_READ_CACHE_ENTRIES);
        assert_eq!(inner.insertion_order.front().unwrap().offset, Some(2));
    }

    #[test]
    fn equal_metadata_cannot_mask_different_bytes() {
        let cache = ReadCache::default();
        let read = |bytes: &[u8]| {
            cache.observe(
                Some("s".into()),
                "/a.txt",
                None,
                None,
                Some((t0(), Sha256::digest(bytes).into())),
            )
        };
        assert!(matches!(read(b"one"), ReadCacheDecision::Fresh));
        assert!(matches!(read(b"two"), ReadCacheDecision::Fresh));
        assert!(matches!(
            read(b"two"),
            ReadCacheDecision::Unchanged { repeats: 1 }
        ));
    }

    #[test]
    fn first_read_is_fresh() {
        let cache = ReadCache::default();
        let d = cache.observe(
            Some("s".into()),
            "/a.txt",
            None,
            None,
            Some((t0(), CONTENT)),
        );
        assert!(matches!(d, ReadCacheDecision::Fresh));
    }

    #[test]
    fn unchanged_repeat_escalates() {
        let cache = ReadCache::default();
        let fp = Some((t0(), CONTENT));
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", None, None, fp),
            ReadCacheDecision::Fresh
        ));
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", None, None, fp),
            ReadCacheDecision::Unchanged { repeats: 1 }
        ));
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", None, None, fp),
            ReadCacheDecision::Unchanged { repeats: 2 }
        ));
    }

    #[test]
    fn changed_mtime_resets_to_fresh() {
        let cache = ReadCache::default();
        let read = |mtime| {
            cache.observe(
                Some("s".into()),
                "/a.txt",
                None,
                None,
                Some((mtime, CONTENT)),
            )
        };
        read(t0());
        let newer = t0() + Duration::from_secs(5);
        assert!(matches!(read(newer), ReadCacheDecision::Fresh));
        assert!(matches!(
            read(newer),
            ReadCacheDecision::Unchanged { repeats: 1 }
        ));
    }

    #[test]
    fn changed_size_resets_to_fresh() {
        let cache = ReadCache::default();
        let read = |bytes: &[u8]| {
            cache.observe(
                Some("s".into()),
                "/a.txt",
                None,
                None,
                Some((t0(), Sha256::digest(bytes).into())),
            )
        };
        read(b"one");
        assert!(matches!(read(b"longer"), ReadCacheDecision::Fresh));
    }

    #[test]
    fn different_window_is_independent() {
        let cache = ReadCache::default();
        let fp = Some((t0(), CONTENT));
        cache.observe(Some("s".into()), "/a.txt", None, None, fp);
        // Same file, different offset ⇒ a different window, tracked separately.
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", Some(100), None, fp),
            ReadCacheDecision::Fresh
        ));
    }

    #[test]
    fn missing_fingerprint_fails_open_and_forgets() {
        let cache = ReadCache::default();
        let fp = Some((t0(), CONTENT));
        cache.observe(Some("s".into()), "/a.txt", None, None, fp);
        // An unverifiable stat fails open and clears the prior entry...
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", None, None, None),
            ReadCacheDecision::Fresh
        ));
        // ...so the next verifiable read is treated as a fresh baseline.
        assert!(matches!(
            cache.observe(Some("s".into()), "/a.txt", None, None, fp),
            ReadCacheDecision::Fresh
        ));
    }
}
