//! Standalone terminal execution over private typed pipes.

pub mod process;
mod runtime;
pub mod screen;
pub mod session;

pub use runtime::{run, RunError};

#[cfg(unix)]
pub use runtime::run_stdio;
