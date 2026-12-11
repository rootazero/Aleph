//! Chain Context — tracks subagent call chain nesting.
//!
//! `ChainContext` is an immutable struct that identifies an `AgentLoop`'s
//! position in a call chain. It prevents infinite recursion by enforcing
//! a maximum depth limit.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn generate_chain_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("ch-{ts:x}-{seq:x}")
}

const DEFAULT_MAX_DEPTH: u32 = 5;

/// Tracks an `AgentLoop`'s position in a subagent call chain.
///
/// Each top-level request gets a unique `chain_id`. Subagent calls
/// increment `depth`. When `depth >= max_depth`, `child()` returns
/// `None` to prevent infinite recursion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainContext {
    /// Unique identifier for this call chain (shared across all depths).
    pub chain_id: String,
    /// Current nesting depth. 0 = root agent.
    pub depth: u32,
    /// Maximum allowed depth before refusing to spawn children.
    pub max_depth: u32,
}

impl ChainContext {
    /// Create a root context with a generated `chain_id`, depth=0, `max_depth=5`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            chain_id: generate_chain_id(),
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }

    /// Create a child context with depth+1 and the same `chain_id`.
    ///
    /// Returns `None` if the current depth has reached `max_depth`,
    /// preventing infinite recursion.
    #[must_use]
    pub fn child(&self) -> Option<Self> {
        if self.depth >= self.max_depth {
            return None;
        }
        Some(Self {
            chain_id: self.chain_id.clone(),
            depth: self.depth + 1,
            max_depth: self.max_depth,
        })
    }

    /// Returns true if this is a root-level context (depth == 0).
    #[must_use]
    pub const fn is_root(&self) -> bool {
        self.depth == 0
    }
}

impl Default for ChainContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "tests/chain_context.rs"]
mod tests;
