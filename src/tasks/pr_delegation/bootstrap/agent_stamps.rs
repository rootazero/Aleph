//! Persist only launcher-witnessed agent incarnations. A missing or retired
//! witness gets a process-local stamp, never the stamp saved by an old grant.
use super::*;
use crate::gateway::agent_instance::AgentInstanceConfig;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct AgentStamps {
    current: HashMap<String, Uuid>,
    // Registrations first seen after startup have no launcher witness.
    unwitnessed: Uuid,
    store: std::sync::Weak<Store>,
}

impl AgentStamps {
    pub(crate) fn stamp(&self, id: &str) -> Uuid {
        self.current.get(id).copied().unwrap_or(self.unwitnessed)
    }

    pub(crate) fn replace(&mut self, id: &str) -> Result<()> {
        if let Some(store) = self.store.upgrade() {
            store.connect()?.execute(
                "UPDATE pr_registrations SET retired=1 WHERE role='agent' AND slot=? AND retired=0",
                [id],
            )?;
        }
        self.current.insert(id.into(), Uuid::new_v4());
        Ok(())
    }

    pub(crate) fn bind<'a>(
        &mut self,
        store: &Arc<Store>,
        witnesses: &BTreeMap<String, Uuid>,
        configs: impl Iterator<Item = &'a AgentInstanceConfig>,
    ) -> Result<()> {
        let mut conn = store.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stamps = HashMap::new();
        for config in configs {
            let id = &config.agent_id;
            let local = Uuid::new_v4();
            let Some(stamp) = witnesses.get(id) else {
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
        for (id, instance) in active {
            if stamps.get(&id).map(Uuid::to_string).as_ref() != Some(&instance) {
                tx.execute(
                    "UPDATE pr_registrations SET retired=1 WHERE instance=?",
                    [instance],
                )?;
            }
        }
        tx.commit()?;
        self.store = Arc::downgrade(store);
        self.unwitnessed = Uuid::new_v4();
        self.current = stamps;
        Ok(())
    }
}
