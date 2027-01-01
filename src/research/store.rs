//! Transaction boundary for study revisions. No tool or network I/O under a transaction.
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

type Result<T> = std::result::Result<T, String>;
pub(super) struct Store(Connection);
pub(super) struct Command<'a> {
    pub actor: &'a str,
    pub id: &'a str,
    pub revision: &'a str,
    pub payload: &'a str,
}
pub(super) struct Commit<T> {
    pub value: T,
    pub changed: bool,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn read<T: DeserializeOwned>(s: String) -> Result<T> {
    serde_json::from_str(&s).map_err(err)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = crate::utils::sqlite_open::open_sqlite_safe(path).map_err(err)?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS research_studies(
 session TEXT NOT NULL, id TEXT NOT NULL, origin TEXT NOT NULL, body TEXT NOT NULL,
 PRIMARY KEY(session,id),UNIQUE(session,origin));
 CREATE UNIQUE INDEX IF NOT EXISTS dispatching_study ON research_studies(session)
 WHERE json_extract(body,'$.state') IN ('preparing','running','pausing');
 CREATE TABLE IF NOT EXISTS research_commands(session TEXT NOT NULL, study TEXT NOT NULL,
 command TEXT NOT NULL, fingerprint BLOB NOT NULL, result TEXT NOT NULL,
 PRIMARY KEY(session,study,command), FOREIGN KEY(session,study) REFERENCES research_studies(session,id) ON DELETE CASCADE);").map_err(err)?;
        Ok(Self(conn))
    }
    pub(super) fn with_public_session<T>(
        path: &Path,
        session: &str,
        read: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let db = Self(crate::utils::sqlite_open::open_sqlite_readonly(path).map_err(err)?);
        // Keep the session privacy decision and all requested studies at one SQLite snapshot.
        let snapshot = db.0.unchecked_transaction().map_err(err)?;
        if db.private(session)? {
            return Err("study unavailable".into());
        }
        let result = read(&db)?;
        snapshot.commit().map_err(err)?;
        Ok(result)
    }
    pub(super) fn get_with_privacy<T: DeserializeOwned>(
        &self,
        session: &str,
        id: &str,
    ) -> Result<(T, bool)> {
        let snapshot = self.0.unchecked_transaction().map_err(err)?;
        let study = self.get(session, id)?;
        // An unreadable sibling disables selection but must not hide the study.
        let private = self.private(session).unwrap_or(true);
        snapshot.commit().map_err(err)?;
        Ok((study, private))
    }
    pub fn get<T: DeserializeOwned>(&self, session: &str, id: &str) -> Result<T> {
        read(
            self.0
                .query_row(
                    "SELECT body FROM research_studies WHERE session=? AND id=?",
                    [session, id],
                    |r| r.get(0),
                )
                .map_err(|_| "study unavailable")?,
        )
    }
    pub fn list<T: DeserializeOwned>(&self, session: &str) -> Result<Vec<T>> {
        let mut stmt = self
            .0
            .prepare("SELECT body FROM research_studies WHERE session=? ORDER BY rowid DESC")
            .map_err(err)?;
        let rows = stmt.query_map([session], |r| r.get(0)).map_err(err)?;
        rows.map(|r| read(r.map_err(err)?)).collect()
    }
    pub fn create<T: Serialize + DeserializeOwned>(
        &self,
        session: &str,
        run: &str,
        id: &str,
        initial: &T,
    ) -> Result<Commit<T>> {
        let body = serde_json::to_string(initial).map_err(err)?;
        let changed=self.0.execute("INSERT INTO research_studies(session,id,origin,body) VALUES(?,?,?,?) ON CONFLICT(session,origin) DO NOTHING",[session,id,run,&body]).map_err(|_|"study already running or unavailable")?==1;
        let body = self
            .0
            .query_row(
                "SELECT body FROM research_studies WHERE session=? AND origin=?",
                [session, run],
                |r| r.get(0),
            )
            .map_err(err)?;
        Ok(Commit {
            value: read(body)?,
            changed,
        })
    }
    pub fn change<T: Serialize + DeserializeOwned>(
        &mut self,
        session: &str,
        id: &str,
        cmd: Option<Command<'_>>,
        apply: impl FnOnce(&mut T) -> Result<()>,
    ) -> Result<Commit<T>> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let raw: String = tx
            .query_row(
                "SELECT body FROM research_studies WHERE session=? AND id=?",
                [session, id],
                |r| r.get(0),
            )
            .map_err(|_| "study unavailable")?;
        let mut doc: serde_json::Value = read(raw)?;
        let rev = doc["revision"].as_str().ok_or("missing study revision")?;
        let mut receipt = None;
        if let Some(cmd) = cmd {
            if cmd.id.is_empty() || cmd.id.len() > 128 || cmd.actor.is_empty() {
                return Err("invalid command identity".into());
            }
            let signature = Sha256::digest(
                serde_json::to_vec(&(cmd.actor, cmd.revision, cmd.payload)).map_err(err)?,
            )
            .to_vec();
            let prior:Option<(Vec<u8>,String)>=tx.query_row("SELECT fingerprint,result FROM research_commands WHERE session=? AND study=? AND command=?",[session,id,cmd.id],|r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(err)?;
            if let Some((sig, body)) = prior {
                if sig != signature {
                    return Err("command conflict".into());
                }
                return Ok(Commit {
                    value: read(body)?,
                    changed: false,
                });
            }
            if cmd.revision != rev {
                return Err(format!("revision conflict: {rev}"));
            }
            receipt = Some((cmd.id, signature));
        }
        let next = rev
            .parse::<u64>()
            .map_err(err)?
            .checked_add(1)
            .ok_or("revision exhausted")?;
        doc["revision"] = next.to_string().into();
        let mut value = serde_json::from_value(doc).map_err(err)?;
        apply(&mut value)?;
        let body = serde_json::to_string(&value).map_err(err)?;
        tx.execute(
            "UPDATE research_studies SET body=? WHERE session=? AND id=?",
            [&body, session, id],
        )
        .map_err(err)?;
        if let Some((command, signature)) = receipt {
            tx.execute(
                "INSERT INTO research_commands VALUES(?,?,?,?,?)",
                params![session, id, command, signature, body],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(Commit {
            value,
            changed: true,
        })
    }
    pub fn private(&self, session: &str) -> Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM research_studies WHERE session=? AND json_extract(body,'$.private') IS NOT 0)", [session], |row| row.get(0)).map_err(err)
    }
    pub fn purge(&self, session: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM research_studies WHERE session=?", [session])
            .map_err(err)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
