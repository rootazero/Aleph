//! Credentialed connection to the existing Remote Gateway endpoint.

use std::sync::Arc;
use std::time::Duration;

use aleph_client::{AlephClient, CliConfig, DeviceCredential, DeviceCredentialStore};
use aleph_protocol::StreamEvent;
use serde::Deserialize;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pairing {
    bootstrap_ticket: Option<String>,
    device_token: Option<String>,
    device_id: Option<String>,
}

impl Pairing {
    pub(super) fn credential(self) -> Result<DeviceCredential, &'static str> {
        match (self.bootstrap_ticket, self.device_token, self.device_id) {
            (Some(ticket), None, None) => {
                DeviceCredential::bootstrap_ticket(Uuid::new_v4().to_string(), ticket)
                    .map_err(|_| "Enter a pairing ticket")
            }
            (None, Some(token), Some(device_id)) => {
                DeviceCredential::device_token(device_id, token)
                    .map_err(|_| "Enter the device ID and device token")
            }
            _ => Err("Enter one pairing ticket or a device ID and token"),
        }
    }
}

pub(super) async fn connect(
    gateway: &str,
    pairing: Option<DeviceCredential>,
) -> Result<(AlephClient, mpsc::Receiver<StreamEvent>, String), &'static str> {
    let store = Arc::new(
        DeviceCredentialStore::for_gateway(gateway)
            .map_err(|_| "Remote credentials require HTTPS or loopback HTTP")?,
    );
    let persist = pairing.is_some();
    let credential = match pairing {
        Some(credential) => credential,
        None => {
            let store = store.clone();
            tokio::task::spawn_blocking(move || store.load())
                .await
                .map_err(|_| "Could not read the system credential store")?
                .map_err(|_| "Could not read the system credential store")?
                .ok_or("Pair this desktop with the Gateway")?
        }
    };
    let config = CliConfig {
        device_name: "Aleph Desktop".into(),
        ..CliConfig::default()
    };
    let (client, events) = tokio::time::timeout(
        Duration::from_secs(35),
        AlephClient::connect_with_credential(gateway, &config, credential),
    )
    .await
    .map_err(|_| "Connection to the Remote Gateway timed out")?
    .map_err(|_| "Could not authenticate with the Remote Gateway")?;
    let subject = client
        .verified_identity()
        .and_then(|identity| identity.user_id)
        .filter(|user_id| !user_id.trim().is_empty())
        .ok_or("The Remote Gateway did not confirm a paired user")?;
    if persist {
        let credential = client
            .credential_for_persistence()
            .ok_or("The Remote Gateway did not provide a device credential")?;
        tokio::task::spawn_blocking(move || store.save(&credential))
            .await
            .map_err(|_| "Could not save the paired device in the system credential store")?
            .map_err(|_| "Could not save the paired device in the system credential store")?;
    }
    Ok((client, events, subject))
}
