// NSH 0.10.0 links the listed crates with their default Cargo features.
// This crate opts the release runner into the native Panel without changing
// the workspace's normal build or the developer shell.
#[nsh_core::prelude::native_module("aleph/packaged-panel")]
fn native(_: &mut nsh_core::prelude::Registry) {}
