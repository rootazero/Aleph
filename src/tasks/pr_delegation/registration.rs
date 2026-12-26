use super::{
    domain::{DelegationError, Result},
    store::Store,
};
use crate::mcp::manager::{McpManagerConfig, McpManagerHandle, McpTransportType};
use rusqlite::{params, Connection};
#[cfg(any(test, all(target_os = "linux", feature = "pr-delegation-qa")))]
use rusqlite::{OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

/// Only the isolated launcher supplies these values. No management request can import a manifest.
#[cfg_attr(
    all(target_os = "linux", feature = "pr-delegation-qa"),
    derive(serde::Deserialize),
    serde(deny_unknown_fields)
)]
#[derive(Clone)]
pub(crate) struct Manifest {
    pub root: PathBuf,
    pub definition: McpManagerConfig,
    pub definition_instance: Uuid,
    pub source_instance: Uuid,
    pub source_version: u64,
    pub provider_revision: String,
    pub account: String,
    pub recipient: String,
    pub receiver: PathBuf,
    pub destination_instance: Uuid,
    pub destination_version: u64,
    pub locations: BTreeSet<String>,
}

pub(super) const TOOL: &str = "pr_checks";

pub(super) fn input_schema() -> serde_json::Value {
    serde_json::json!({"type":"object", "properties":{"repository":{"type":"string"}, "pr":{"type":"integer"}}, "required":["repository","pr"]})
}

fn program(root: &Path, path: &Path) -> Result<Vec<u8>> {
    if !path.starts_with(root)
        || path.canonicalize().ok().as_deref() != Some(path)
        || !path.is_file()
    {
        return Err(DelegationError::InvalidTarget);
    }
    let mut file = std::fs::File::open(path).map_err(|_| DelegationError::InvalidTarget)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = std::io::Read::read(&mut file, &mut buffer)
            .map_err(|_| DelegationError::InvalidTarget)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(digest.finalize().to_vec())
}

impl Manifest {
    fn identities(&self) -> Result<[Identity; 2]> {
        let d = &self.definition;
        if self.root.canonicalize().ok().as_ref() != Some(&self.root)
            || self.root.parent().is_none()
            || self.source_instance.is_nil()
            || self.destination_instance.is_nil()
            || self.definition_instance.is_nil()
            || self.source_instance == self.destination_instance
            || self.source_version == 0
            || self.destination_version == 0
            || self.locations.is_empty()
            || [
                &d.id,
                &self.account,
                &self.provider_revision,
                &self.recipient,
            ]
            .into_iter()
            .chain(&self.locations)
            .any(|value| {
                value.trim().is_empty() || value.trim() != value || value.contains(char::is_control)
            })
            || d.requires_runtime.is_some()
            || d.transport != McpTransportType::Stdio
            || d.url.is_some()
            || !d.headers.is_empty()
            || !d.env.is_empty()
            || d.cwd.as_ref().is_some_and(|dir| {
                !dir.starts_with(&self.root) || dir.canonicalize().ok().as_ref() != Some(dir)
            })
        {
            return Err(DelegationError::InvalidTarget);
        }
        d.validate().map_err(|_| DelegationError::InvalidTarget)?;
        let command = Path::new(d.command.as_deref().ok_or(DelegationError::InvalidTarget)?);
        let source = serde_json::to_vec(&(
            d,
            self.definition_instance,
            self.source_version,
            &self.provider_revision,
            &self.account,
            &self.recipient,
            TOOL,
            input_schema(),
            "read-only-v1",
            program(&self.root, command)?,
        ))?;
        let destination = serde_json::to_vec(&(
            &self.receiver,
            self.destination_version,
            &self.locations,
            &self.recipient,
            program(&self.root, &self.receiver)?,
        ))?;
        Ok([
            Identity {
                role: "source",
                slot: d.id.clone(),
                instance: self.source_instance.to_string(),
                digest: Sha256::digest(source).to_vec(),
            },
            Identity {
                role: "destination",
                slot: self
                    .receiver
                    .to_str()
                    .ok_or(DelegationError::InvalidTarget)?
                    .into(),
                instance: self.destination_instance.to_string(),
                digest: Sha256::digest(destination).to_vec(),
            },
        ])
    }
}

#[derive(PartialEq, Eq)]
struct Identity {
    role: &'static str,
    slot: String,
    instance: String,
    digest: Vec<u8>,
}

pub(crate) struct Registration {
    pub(super) store: Store,
    pub(super) manifest: Manifest,
    identities: [Identity; 2],
}

impl Registration {
    #[cfg(any(test, all(target_os = "linux", feature = "pr-delegation-qa")))]
    pub(crate) fn install(store: &Store, manifest: &Manifest) -> Result<Self> {
        let identities = manifest.identities()?;
        let mut connection = store.connect()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS pr_registrations (
                instance TEXT PRIMARY KEY NOT NULL, role TEXT NOT NULL, slot TEXT NOT NULL,
                digest BLOB NOT NULL, retired INTEGER NOT NULL DEFAULT 0
            ); CREATE UNIQUE INDEX IF NOT EXISTS pr_active_registration
                ON pr_registrations(role,slot) WHERE retired=0;",
        )?;
        // Validate both halves before issuing either. A conflicting instance is never reused.
        for identity in &identities {
            let existing = tx
                .query_row(
                    "SELECT role=?2 AND slot=?3 AND digest=?4 AND retired=0
                 FROM pr_registrations WHERE instance=?1",
                    params![
                        identity.instance,
                        identity.role,
                        identity.slot,
                        identity.digest
                    ],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?;
            if existing == Some(false) {
                tx.execute(
                    "UPDATE pr_registrations SET retired=1 WHERE instance=?1",
                    [&identity.instance],
                )?;
                tx.commit()?;
                return Err(DelegationError::Conflict);
            }
            if existing.is_none() && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pr_delegations WHERE json_extract(binding, '$.source_instance')=?1
                 OR json_extract(binding, '$.destination_instance')=?1)",
                [&identity.instance], |r| r.get::<_,bool>(0),
            )? {
                return Err(DelegationError::Conflict);
            }
        }
        for identity in &identities {
            tx.execute(
                "UPDATE pr_registrations SET retired=1 WHERE role=?1 AND slot=?2 AND instance<>?3 AND retired=0",
                params![identity.role,identity.slot,identity.instance],
            )?;
            tx.execute(
                "INSERT INTO pr_registrations(instance,role,slot,digest) VALUES(?1,?2,?3,?4)
                    ON CONFLICT(instance) DO NOTHING",
                params![
                    identity.instance,
                    identity.role,
                    identity.slot,
                    identity.digest
                ],
            )?;
        }
        tx.commit()?;
        Ok(Self {
            store: store.clone(),
            manifest: manifest.clone(),
            identities,
        })
    }

    pub(super) async fn attach(&self, manager: &McpManagerHandle) -> Result<()> {
        let store = self.store.clone();
        let id = self.manifest.definition.id.clone();
        let retire = move || -> Result<()> {
            store.connect()?.execute(
                "UPDATE pr_registrations SET retired=1 WHERE role='source' AND slot=?1 AND retired=0",
                [&id],
            )?;
            Ok(())
        };
        let m = &self.manifest;
        if !manager
            .guard_definition(
                &m.definition,
                m.definition_instance,
                Arc::new(move || retire().map_err(|e| e.to_string())),
            )
            .await
        {
            self.store.connect()?.execute(
                "UPDATE pr_registrations SET retired=1 WHERE instance=?1",
                [m.source_instance.to_string()],
            )?;
            return Err(DelegationError::ScopeMismatch);
        }
        self.check_files()?;
        let conn = self.store.connect()?;
        self.check(&conn)
    }

    pub(super) fn check_files(&self) -> Result<()> {
        if self.manifest.identities().ok().as_ref() != Some(&self.identities) {
            return Err(DelegationError::ScopeMismatch);
        }
        Ok(())
    }

    pub(super) fn check(&self, conn: &Connection) -> Result<()> {
        for identity in &self.identities {
            let current: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM pr_registrations
                 WHERE instance=?1 AND role=?2 AND slot=?3 AND digest=?4 AND retired=0)",
                params![
                    identity.instance,
                    identity.role,
                    identity.slot,
                    identity.digest
                ],
                |r| r.get(0),
            )?;
            if !current {
                return Err(DelegationError::ScopeMismatch);
            }
        }
        Ok(())
    }
}
