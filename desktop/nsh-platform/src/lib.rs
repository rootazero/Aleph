//! NSH 0.12 checks direct app dependencies for a single upstream checkout.
//! Keep the patched desktop platforms transitive for both app runners.

#[cfg(target_os = "linux")]
pub use nsh_platform_linux::*;
#[cfg(target_os = "windows")]
pub use nsh_platform_windows::*;
