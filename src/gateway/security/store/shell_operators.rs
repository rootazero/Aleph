//! Persistent, revocable bindings for verified local Shell operators.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{current_timestamp_ms, SecurityStore, UserRole, UserStatus};

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS shell_operator_bindings (
    generation             INTEGER PRIMARY KEY AUTOINCREMENT,
    installation           BLOB NOT NULL CHECK (length(installation) = 32),
    requester_id           TEXT NOT NULL,
    purpose_kind           TEXT NOT NULL,
    target                 TEXT NOT NULL,
    account                TEXT NOT NULL,
    scopes                 TEXT NOT NULL,
    operator_id            TEXT NOT NULL,
    os_account_incarnation TEXT NOT NULL,
    created_at_ms          INTEGER NOT NULL,
    revoked_at_ms          INTEGER
);

CREATE UNIQUE INDEX IF NOT EXISTS shell_operator_active_scope
    ON shell_operator_bindings (installation, requester_id, purpose_kind, target, account)
    WHERE revoked_at_ms IS NULL;

CREATE TRIGGER IF NOT EXISTS shell_operator_revoke_on_user_change
AFTER UPDATE OF status, role ON users
WHEN NEW.status <> OLD.status OR NEW.role <> OLD.role
BEGIN
    UPDATE shell_operator_bindings
    SET revoked_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE revoked_at_ms IS NULL AND (
        (requester_id = NEW.user_id AND NEW.status <> 'active') OR
        (operator_id = NEW.user_id AND (NEW.status <> 'active' OR NEW.role <> 'admin'))
    );
END;
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingKey {
    pub installation: [u8; 32],
    pub requester: String,
    pub purpose: Purpose,
}

/// The verifier supplies canonical catalog identifiers and the trusted login scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    Install,
    Unlock(String),
    Login {
        host: String,
        account: String,
        scopes: Vec<String>,
    },
}

impl Purpose {
    // Scopes describe the grant for a login account and do not identify a second target.
    fn scope_columns(&self) -> (&str, &str, &str) {
        match self {
            Self::Install => ("install", "", ""),
            Self::Unlock(target) => ("unlock", target, ""),
            Self::Login { host, account, .. } => ("login", host, account),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub key: BindingKey,
    pub operator_id: String,
    pub os_account_incarnation: String,
    pub created_at_ms: i64,
    pub generation: u64,
}

/// Admission proof produced by the trusted local enrollment verifier.
pub struct VerifiedEnrollment {
    key: BindingKey,
    operator_id: String,
    os_account_incarnation: String,
}

impl VerifiedEnrollment {
    pub(crate) fn from_verified(
        data: crate::gateway::desktop_capability::VerifiedEnrollmentData,
    ) -> Self {
        let (key, operator_id, os_account_incarnation) = data.into_parts();
        Self {
            key,
            operator_id,
            os_account_incarnation,
        }
    }
}

#[cfg(test)]
impl VerifiedEnrollment {
    pub(crate) fn new_for_test(
        key: BindingKey,
        operator_id: String,
        os_account_incarnation: String,
    ) -> Self {
        Self {
            key,
            operator_id,
            os_account_incarnation,
        }
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum BindingError {
    #[error("an active local Shell operator binding already exists for this scope")]
    Occupied,
    #[error("the Core principals do not authorize this local Shell operator binding")]
    Unauthorized,
    #[error("the local Shell operator binding generation is no longer active")]
    Stale,
    #[error("local Shell operator binding storage failed")]
    Storage(#[from] rusqlite::Error),
}

impl SecurityStore {
    pub fn enroll_operator(&self, proof: VerifiedEnrollment) -> Result<Binding, BindingError> {
        let VerifiedEnrollment {
            mut key,
            operator_id,
            os_account_incarnation,
        } = proof;
        let scopes = match &mut key.purpose {
            Purpose::Login { scopes, .. } => {
                scopes.sort_unstable();
                scopes.dedup();
                serde_json::to_string(scopes)
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?
            }
            _ => "[]".to_owned(),
        };
        let (kind, target, account) = key.purpose.scope_columns();

        let mut conn = self.conn.lock().unwrap_or_else(|err| err.into_inner());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_active_operator(&tx, &operator_id)?;
        let requester_active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE user_id = ?1 AND status = ?2)",
            params![key.requester, UserStatus::Active.as_str()],
            |row| row.get(0),
        )?;
        if !requester_active {
            return Err(BindingError::Unauthorized);
        }

        let created_at_ms = current_timestamp_ms();
        let generation = tx
            .query_row(
                "INSERT INTO shell_operator_bindings (
                     installation, requester_id, purpose_kind, target, account, scopes,
                     operator_id, os_account_incarnation, created_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (installation, requester_id, purpose_kind, target, account)
                 WHERE revoked_at_ms IS NULL DO NOTHING
                 RETURNING generation",
                params![
                    key.installation.as_slice(),
                    key.requester,
                    kind,
                    target,
                    account,
                    scopes,
                    operator_id,
                    os_account_incarnation,
                    created_at_ms,
                ],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(BindingError::Occupied)?;
        tx.commit()?;
        Ok(Binding {
            key,
            operator_id,
            os_account_incarnation,
            created_at_ms,
            generation,
        })
    }

    pub fn revoke_operator(
        &self,
        key: &BindingKey,
        generation: u64,
        actor: &str,
    ) -> Result<(), BindingError> {
        let (kind, target, account) = key.purpose.scope_columns();
        let mut conn = self.conn.lock().unwrap_or_else(|err| err.into_inner());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_active_operator(&tx, actor)?;
        let owner: String = tx
            .query_row(
                "SELECT operator_id FROM shell_operator_bindings
                 WHERE generation = ?1 AND revoked_at_ms IS NULL AND installation = ?2
                       AND requester_id = ?3 AND purpose_kind = ?4 AND target = ?5 AND account = ?6",
                params![generation, key.installation.as_slice(), key.requester, kind, target, account],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(BindingError::Stale)?;
        if owner != actor {
            return Err(BindingError::Unauthorized);
        }
        tx.execute(
            "UPDATE shell_operator_bindings SET revoked_at_ms = ?2 WHERE generation = ?1",
            params![generation, current_timestamp_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn require_active_operator(conn: &Connection, actor: &str) -> Result<(), BindingError> {
    let authorized: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE user_id = ?1 AND role = ?2 AND status = ?3)",
        params![actor, UserRole::Admin.as_str(), UserStatus::Active.as_str()],
        |row| row.get(0),
    )?;
    if !authorized {
        return Err(BindingError::Unauthorized);
    }
    Ok(())
}
