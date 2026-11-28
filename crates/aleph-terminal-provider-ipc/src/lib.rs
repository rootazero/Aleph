//! Bounded private transport for the Aleph terminal provider.

mod framing;
mod output;
mod request;

pub use framing::{read_frame, write_frame, MAX_MESSAGE_BYTES};
pub use output::{
    provider_connection, ProviderOutputReceiver, ProviderOutputSender, ResponseReservation,
    SessionOutput, RELIABLE_CAPACITY,
};
pub use request::{
    request_channel, AdmittedRequest, RequestAdmission, RequestPermit, RequestReceiver,
    RequestReservation, RequestSender, MAX_IN_FLIGHT,
};
