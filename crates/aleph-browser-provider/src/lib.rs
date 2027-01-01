#![allow(dead_code)] // The extracted engines retain their independent fixtures and diagnostics.

pub mod application;
mod artifacts;
mod browser;
mod dispatch;
mod mcp;
mod render;
mod runtime;
mod transport;
mod viewers;
mod workspace;

pub use transport::serve;

mod sync_primitives {
    pub use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    pub use std::sync::{Arc, Mutex, MutexGuard, RwLock};
}

mod utils {
    #[cfg(test)]
    pub use crate::runtime::source_scan;
    pub use crate::runtime::{no_window, paths, process_alive};
}

mod discovery {
    pub use crate::runtime::paths::get_config_dir as aleph_home_dir;
}

mod error {
    #[derive(Debug, thiserror::Error)]
    pub enum AlephError {
        #[error("{0}")]
        IoError(String),
        #[error("MCP command timed out")]
        McpTimeout,
    }

    pub type Result<T> = std::result::Result<T, AlephError>;
}

use runtime::{config, pii, runtimes, security};
