//! Typed translations compiled from the shared catalog.
//!
//! ```compile_fail,E0308
//! use aleph_i18n::{chat, Locale};
//! chat::message_count(Locale::resolve("en"), "1");
//! ```

#[rustfmt::skip]
mod generated;
pub use generated::*;

/// Validate external counts before passing them to a translation.
pub fn checked_count(value: u64) -> Option<u64> {
    (value <= 9_007_199_254_740_991).then_some(value)
}
