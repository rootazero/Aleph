// core/src/gateway/security/mod.rs

//! Gateway authorization, secret vault, and device records.
//!
//! `GatewayAuthorization` connects transport adapters to shared tokens and
//! paired-device credentials. `DeviceTokenManager` and `SecurityStore` persist
//! device identity, credentials and pairing tickets; `SharedTokenManager`
//! coordinates the legacy shared token with the encrypted secret vault.
//! The store also holds Cluster records, channel approvals and security audit
//! data. See `store/mod.rs` for the tables and migration compatibility.
//!
//! Artifact and canvas capabilities authorize their own scoped byte routes.
//! The local admin client reads the shared token through `token_readonly`.

pub mod artifact_caps;
pub mod authorization;
pub mod canvas_caps;
pub mod crypto;
pub mod device_token_manager;
pub mod shared_token;
pub mod store;
pub mod token_readonly;

// Re-export commonly used types
pub use artifact_caps::ArtifactCapabilities;
pub use authorization::GatewayAuthorization;
pub use canvas_caps::CanvasCapabilities;
pub use crypto::{
    generate_keypair, generate_secret, hmac_sign, hmac_verify, sign_message, verify_signature,
    CryptoError, DeviceFingerprint,
};
pub use device_token_manager::{DeviceTokenError, DeviceTokenManager, PANEL_DEVICE_TYPE};
pub use shared_token::{SharedTokenError, SharedTokenManager};
pub use store::{DeviceUpsertData, SecurityStore};
pub use token_readonly::read_current_token_readonly;
