//! Token authorization for the existing Remote Gateway endpoint.
//!
//! This mirrors the original Tauri Panel: pairing tickets and device tokens
//! use their prefixed protocol fields; every other secret is the legacy shared
//! Gateway token. The Panel owns persistence in NSH Storage, not the OS
//! keychain, so the same flow works on every desktop platform.

use std::time::Duration;

use aleph_client::{AlephClient, CliConfig, CliError, DeviceCredential};
use aleph_protocol::{jsonrpc::AUTH_REQUIRED, StreamEvent};
use serde::Deserialize;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pairing {
    bootstrap_ticket: Option<String>,
    device_token: Option<String>,
    device_id: Option<String>,
    token: Option<String>,
}

pub(super) enum Credential {
    Device(DeviceCredential),
    OriginalDeviceToken(String),
    SharedToken(String),
}

pub(super) struct IssuedDevice {
    pub(super) device_id: String,
    pub(super) device_token: String,
}

pub(super) struct Connection {
    pub(super) client: AlephClient,
    pub(super) events: mpsc::Receiver<StreamEvent>,
    pub(super) subject: Option<String>,
    pub(super) issued_device: Option<IssuedDevice>,
}

pub(super) struct ConnectError {
    pub(super) code: i32,
    pub(super) message: &'static str,
}

impl Pairing {
    pub(super) fn credential(self) -> Result<Credential, &'static str> {
        match (
            self.bootstrap_ticket,
            self.device_token,
            self.device_id,
            self.token,
        ) {
            (Some(ticket), None, None, None) => {
                DeviceCredential::bootstrap_ticket(Uuid::new_v4().to_string(), ticket)
                    .map(Credential::Device)
                    .map_err(|_| "Enter a pairing ticket")
            }
            (None, Some(token), device_id, None) if !token.trim().is_empty() => match device_id {
                Some(device_id) => DeviceCredential::device_token(device_id, token)
                    .map(Credential::Device)
                    .map_err(|_| "Enter a device token"),
                None => Ok(Credential::OriginalDeviceToken(token)),
            },
            (None, None, None, Some(token)) if !token.trim().is_empty() => {
                Ok(Credential::SharedToken(token))
            }
            _ => Err("Enter one pairing ticket, device token, or Gateway token"),
        }
    }
}

fn map_error(error: CliError) -> ConnectError {
    let rejected = matches!(
        error,
        CliError::Rpc {
            code: AUTH_REQUIRED,
            ..
        }
    );
    ConnectError {
        code: if rejected {
            AUTH_REQUIRED
        } else {
            super::PANEL_HOST_UNAVAILABLE
        },
        message: if rejected {
            "The Gateway rejected this token"
        } else {
            "Could not connect to the Remote Gateway"
        },
    }
}

pub(super) fn is_loopback(gateway: &str) -> bool {
    url::Url::parse(gateway)
        .ok()
        .is_some_and(|url| match url.host() {
            Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        })
}

pub(super) async fn connect(
    gateway: &str,
    pairing: Option<Credential>,
) -> Result<Connection, ConnectError> {
    let credential = match pairing {
        Some(credential) => Some(credential),
        None if is_loopback(gateway) => None,
        None => {
            return Err(ConnectError {
                code: super::PANEL_HOST_UNAVAILABLE,
                message: "Enter a Gateway token to connect",
            });
        }
    };
    let config = CliConfig {
        device_name: "Aleph Desktop".into(),
        ..CliConfig::default()
    };
    let attempt = async {
        match credential {
            None => AlephClient::connect(gateway, &config).await,
            Some(Credential::Device(credential)) => {
                AlephClient::connect_with_credential(gateway, &config, credential).await
            }
            Some(Credential::OriginalDeviceToken(token)) => {
                AlephClient::connect_with_device_token(gateway, &config, token).await
            }
            Some(Credential::SharedToken(token)) => {
                AlephClient::connect_with_shared_token(gateway, &config, token).await
            }
        }
    };
    let (client, events) = tokio::time::timeout(Duration::from_secs(35), attempt)
        .await
        .map_err(|_| ConnectError {
            code: super::PANEL_HOST_UNAVAILABLE,
            message: "Connection to the Remote Gateway timed out",
        })?
        .map_err(map_error)?;
    let subject = client
        .verified_identity()
        .and_then(|identity| identity.user_id)
        .filter(|user_id| !user_id.trim().is_empty());
    let issued_device = client
        .credential_for_persistence()
        .map(|credential| {
            let device_token = credential
                .persistable_parts()
                .map(|(_, token)| token.to_owned())
                .ok_or_else(|| ConnectError {
                    code: AUTH_REQUIRED,
                    message: "Gateway did not issue a persistable device token".into(),
                })?;
            Ok(IssuedDevice {
                device_id: credential.device_id().to_owned(),
                device_token,
            })
        })
        .transpose()?;
    Ok(Connection {
        client,
        events,
        subject,
        issued_device,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_literal_loopback_targets_skip_the_token_wall() {
        for gateway in [
            "ws://127.0.0.1:18790/ws",
            "wss://[::1]:18790/ws",
            "ws://localhost:18790/ws",
        ] {
            assert!(is_loopback(gateway), "{gateway}");
        }
        for gateway in [
            "wss://aleph.example.com/ws",
            "ws://127.0.0.1.evil.example:18790/ws",
            "not a URL",
        ] {
            assert!(!is_loopback(gateway), "{gateway}");
        }
    }

    #[test]
    fn remote_pairing_accepts_bootstrap_device_and_shared_credentials() {
        let ticket = Pairing {
            bootstrap_ticket: Some("aleph-bt-ticket".into()),
            device_token: None,
            device_id: None,
            token: None,
        }
        .credential()
        .unwrap();
        assert!(matches!(ticket, Credential::Device(_)));

        let device = Pairing {
            bootstrap_ticket: None,
            device_token: Some("aleph-dt-token".into()),
            device_id: None,
            token: None,
        }
        .credential()
        .unwrap();
        assert!(matches!(device, Credential::OriginalDeviceToken(_)));

        let shared = Pairing {
            bootstrap_ticket: None,
            device_token: None,
            device_id: None,
            token: Some("shared-gateway-token".into()),
        }
        .credential()
        .unwrap();
        assert!(
            matches!(shared, Credential::SharedToken(token) if token == "shared-gateway-token")
        );
    }
}
