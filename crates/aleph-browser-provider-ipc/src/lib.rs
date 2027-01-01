//! Typed messages for the private Browser provider connection.

mod application;
mod artifact;
pub mod config;
mod framing;
mod network_config;
mod request;
mod viewer;

pub use application::*;
pub use artifact::*;
pub use framing::*;
pub use request::*;
pub use viewer::*;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_IN_FLIGHT: usize = 32;
