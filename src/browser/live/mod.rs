//! The single live owner of one browser profile.
//!
//! One profile has ONE CDP connection (the `EngineHandle`'s), and this owner
//! is the only thing that subscribes to that connection's screencast and
//! `Fetch.requestPaused` events on behalf of live consumers:
//!
//! * a viewer (`attach_target` / `subscribe_latest`) reads the newest frame of
//!   a per-target stream through a capacity-1 hub and can never slow the engine;
//! * a recording (`observe_recording`) rides the SAME engine screencast through
//!   a bounded tap and acks after its own write;
//! * the Fetch worker (`register_fetch`) receives its target's
//!   `Fetch.requestPaused` events from the owner's single dispatcher.
//!
//! Every frame is acknowledged to the engine exactly once: by the recorder
//! (after write) when its tap accepted the frame, otherwise by the owner.

#[cfg(test)]
pub(crate) mod control;
pub(crate) mod grant;
pub(crate) mod issuer;
pub(crate) mod lifecycle;
pub(crate) mod navigation_gate;
#[cfg(test)]
pub(crate) mod owner_registry;
pub(crate) mod provider_previews;
pub(crate) mod resource;
#[cfg(test)]
#[path = "../../../crates/aleph-browser-provider/src/browser/live/session.rs"]
pub(crate) mod session;
#[cfg(test)]
#[path = "../../../crates/aleph-browser-provider/src/browser/live/stream_hub.rs"]
pub mod stream_hub;
#[cfg(test)]
pub(crate) mod viewer_backend;

#[cfg(test)]
mod native;

#[cfg(test)]
pub(crate) use native::*;

#[cfg(test)]
mod attachment_tests;
#[cfg(test)]
mod navigation_gate_tests;
#[cfg(test)]
#[path = "../../../crates/aleph-browser-provider/src/browser/live/tests.rs"]
pub(crate) mod tests;
