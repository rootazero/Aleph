//! Bounded transport for the private Subagents companion protocol.

mod duplex;
mod framing;
mod pending;

pub use aleph_protocol::subagents_provider as wire;
pub use duplex::{connect_core, connect_provider, Connection, CoreConnection, ProviderConnection};
pub use framing::{read_frame, write_frame, MAX_MESSAGE_BYTES};
pub use pending::PendingCalls;
