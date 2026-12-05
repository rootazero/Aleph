//! Compile only the real receipt component and its production atomic I/O helper.

#[path = "../../../../utils/atomic_io.rs"]
pub mod atomic_io;

pub mod utils {
    pub use crate::atomic_io;
}

#[cfg(test)]
pub mod sync_primitives {
    pub use std::sync::Mutex;
}

#[path = "../../receipts.rs"]
pub mod receipts;
