//! Persist only launcher-witnessed agent incarnations. A missing or retired
//! witness gets a process-local stamp, never the stamp saved by an old grant.
use super::*;
use crate::gateway::agent_instance::AgentInstanceConfig;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Seek, Write},
};

fn storage(error: std::io::Error) -> Error {
    Error::Storage(error.to_string())
}

fn retire(conn: &rusqlite::Connection, stamp: Uuid) -> Result<()> {
    let instance = stamp.to_string();
    conn.execute(
        "UPDATE pr_registrations SET retired=1 WHERE role='agent' AND instance=? AND retired=0",
        [&instance],
    )?;
    // A replay after a committed update is harmless, but an ignored update is not.
    if !conn.query_row(
        "SELECT retired=1 FROM pr_registrations WHERE role='agent' AND instance=?",
        [&instance],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::InvalidRow);
    }
    Ok(())
}

impl Exclusive {
    // The lock lives alongside the database. Its only writer is the bound registry,
    // serialized by its stamp write lock. Each record is exactly one binary UUID.
    fn retire_agent(&self, stamp: Uuid) -> Result<()> {
        let record = (&self.file)
            .write_all(stamp.as_bytes())
            .and_then(|()| self.file.sync_all());
        if let Err(error) = record {
            // Even if the journal is unwritable, attempt an independent SQLite retirement.
            let conn = self.store.connect()?;
            retire(&conn, stamp)?;
            return Err(storage(error));
        }
        self.replay_retirements()
    }

    pub(super) fn replay_retirements(&self) -> Result<()> {
        let mut file = &self.file;
        let len = file.metadata().map_err(storage)?.len();
        if len == 0 {
            return Ok(());
        }
        if len % 16 != 0 {
            return Err(Error::InvalidRow);
        }
        file.rewind().map_err(storage)?;
        let mut conn = self.store.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for _ in 0..len / 16 {
            let mut bytes = [0; 16];
            file.read_exact(&mut bytes).map_err(storage)?;
            retire(&tx, Uuid::from_bytes(bytes))?;
        }
        tx.commit()?;
        self.file
            .set_len(0)
            .and_then(|()| self.file.sync_all())
            .map_err(storage)
    }
}

#[derive(Default)]
pub(crate) struct AgentStamps {
    current: HashMap<String, Uuid>,
    // A quarantined registration still needs retirement if its agent is removed.
    registered: HashMap<String, Uuid>,
    // Registrations first seen after startup have no launcher witness.
    unwitnessed: Uuid,
    owner: std::sync::Weak<Exclusive>,
}

impl AgentStamps {
    pub(crate) fn stamp(&self, id: &str) -> Uuid {
        self.current.get(id).copied().unwrap_or(self.unwitnessed)
    }

    pub(crate) fn replace(&mut self, id: &str) {
        self.current.insert(id.into(), Uuid::new_v4());
        if let (Some(stamp), Some(owner)) = (self.registered.remove(id), self.owner.upgrade()) {
            if let Err(error) = owner.retire_agent(stamp) {
                owner.fail(&error);
                tracing::error!(%error, "Agent replaced but delegation retirement failed");
            }
        }
    }

    pub(crate) fn bind<'a>(
        &mut self,
        owner: &Arc<Exclusive>,
        witnesses: Option<&BTreeMap<String, Uuid>>,
        configs: impl Iterator<Item = &'a AgentInstanceConfig>,
    ) -> Result<()> {
        let mut conn = owner.store.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stamps = HashMap::new();
        for config in configs {
            let id = &config.agent_id;
            let local = Uuid::new_v4();
            let Some(stamp) = witnesses.and_then(|agents| agents.get(id)) else {
                stamps.insert(id.clone(), local);
                continue;
            };
            let identity = serde_json::to_value((
                &config.workspace,
                &config.agent_dir,
                &config.allowed_users,
                &config.tool_whitelist,
                &config.tool_blacklist,
                &config.tool_permissions,
            ))?;
            let digest = Sha256::digest(serde_json::to_vec(&identity)?).to_vec();
            let instance = stamp.to_string();
            let existing = tx
                .query_row(
                    "SELECT role='agent' AND slot=?2 AND digest=?3 AND retired=0
                 FROM pr_registrations WHERE instance=?1",
                    params![instance, id, digest],
                    |row| row.get::<_, bool>(0),
                )
                .optional()?;
            let missing = existing.is_none() && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pr_delegations WHERE json_extract(binding,'$.agent_stamp')=?)",
                [&instance],
                |row|row.get::<_,bool>(0),
            )?;
            let replaced = self
                .current
                .get(id)
                .is_some_and(|previous| previous != stamp);
            if existing == Some(false) || missing || replaced {
                tx.execute(
                    "UPDATE pr_registrations SET retired=1 WHERE role='agent' AND instance=?",
                    [&instance],
                )?;
                stamps.insert(id.clone(), local);
                continue;
            }
            if existing.is_none() {
                tx.execute("UPDATE pr_registrations SET retired=1 WHERE role='agent' AND slot=? AND retired=0",[id])?;
                tx.execute(
                    "INSERT INTO pr_registrations(instance,role,slot,digest) VALUES(?,'agent',?,?)",
                    params![instance, id, digest],
                )?;
            }
            stamps.insert(id.clone(), *stamp);
        }
        // Omission must also break continuity if a later launcher replays the old file.
        let mut statement = tx.prepare(
            "SELECT slot,instance FROM pr_registrations WHERE role='agent' AND retired=0",
        )?;
        let active = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let mut registered = HashMap::new();
        for (id, instance) in active {
            if witnesses.is_none()
                || stamps.get(&id).map(Uuid::to_string).as_ref() == Some(&instance)
            {
                registered.insert(
                    id,
                    Uuid::parse_str(&instance).map_err(|_| Error::InvalidRow)?,
                );
            } else {
                tx.execute(
                    "UPDATE pr_registrations SET retired=1 WHERE instance=?",
                    [instance],
                )?;
            }
        }
        tx.commit()?;
        self.owner = Arc::downgrade(owner);
        self.unwitnessed = Uuid::new_v4();
        self.current = stamps;
        self.registered = registered;
        Ok(())
    }
}
