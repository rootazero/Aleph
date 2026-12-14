//! Conditional sync primitives for loom compatibility.
//!
//! These re-export `std::sync` types at zero cost. The loom concurrency tests
//! (`*/loom_concurrency.rs`, gated behind `cfg(all(test, feature = "loom"))`)
//! import loom's instrumented types directly rather than having them swapped in
//! globally here. A global swap would break the crate's many `static` items and
//! `const fn` constructors that initialise atomics/mutexes, because loom's
//! `new()` is not `const`. The loom tests model self-contained patterns, so they
//! gain nothing from a global swap.
//!
//! Note: `Arc` is always `std::sync::Arc` because `loom::sync::Arc` is not a
//! drop-in replacement when used with external crate APIs (tokio, etc.).
//!
//! ## Lock Hierarchy
//!
//! Acquire locks in this order to prevent deadlock:
//!
//! - Level 0: `StateDatabase` (resilience/database)
//! - Level 1: `MemoryStore` (memory/)
//! - Level 2: `ToolCatalog`, `ChannelRegistry` ((`tool_metadata`/, gateway/))
//! - Level 3 (leaf): UI state, progress monitors, `NodeRegistry` (cluster/)
//!
//! This list is a convention, not an enforced invariant: no `LockLevel` field
//! or debug assertion stands behind it.
//!
//! `NodeRegistry` (`cluster/registry.rs`, one `RwLock<RegistryInner>`, all
//! eight acquisition sites inside that file) is a leaf. Every critical section
//! is a `HashMap` access plus clones, and every caller takes an owned snapshot
//! before doing I/O, so no site holds it while taking a Level 0-2 lock and no
//! site takes another lock under it. `register`/`forget` fire
//! `close_connection()` after dropping the guard for critical-section hygiene,
//! not to break a lock cycle. Its place at the bottom is therefore safe by
//! leafness, not an ordering anyone has observed against Levels 0-2.

// Arc is always std::sync::Arc — loom::sync::Arc is incompatible with
// external crate APIs that expect std::sync::Arc (e.g. tokio::sync).
pub use std::sync::Arc;

/// Async `RwLock` for tokio contexts.
///
/// Daemon and other async modules use this instead of `std::sync::RwLock`
/// to avoid deadlocks when holding a guard across `.await` points.
/// Note: loom does not instrument async `RwLock`; this is acceptable because
/// loom tests target sync concurrency patterns only.
pub use tokio::sync::RwLock as AsyncRwLock;

#[allow(unused_imports)] // AtomicUsize used by test code only
pub use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
pub use std::sync::{
    Barrier, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockWriteGuard, Weak,
};

/// Channel module, re-exported so that modules which observe a producer and
/// a consumer across threads do not reach into `std::sync` directly.
pub use std::sync::mpsc;

/// Per-key Tokio mutexes with no strong reference retained by the table.
#[derive(Debug, Default)]
pub(crate) struct KeyedAsyncLocks<T = ()> {
    slots: Mutex<std::collections::HashMap<String, Weak<tokio::sync::Mutex<T>>>>,
}

impl KeyedAsyncLocks {
    pub(crate) const PRUNE_AT: usize = 128;
}

impl<T: Default> KeyedAsyncLocks<T> {
    pub(crate) fn slot(&self, key: &str) -> Arc<tokio::sync::Mutex<T>> {
        let mut slots = self.slots.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(live) = slots.get(key).and_then(Weak::upgrade) {
            return live;
        }
        if slots.len() >= KeyedAsyncLocks::PRUNE_AT {
            slots.retain(|_, weak| weak.strong_count() > 0);
        }
        let lock = Arc::new(tokio::sync::Mutex::new(T::default()));
        slots.insert(key.into(), Arc::downgrade(&lock));
        lock
    }

    #[cfg(test)]
    pub(crate) fn slot_count(&self) -> usize {
        self.slots
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }
}
