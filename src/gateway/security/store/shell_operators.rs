//! Persistent, revocable bindings for verified local Shell operators.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{current_timestamp_ms, SecurityStore, UserRole, UserStatus};
use aleph_desktop::shell_auth::enrollment::BindingAction;

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS shell_enrollment_epoch (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    nonce BLOB NOT NULL CHECK (length(nonce) = 32)
);
INSERT OR IGNORE INTO shell_enrollment_epoch VALUES(1, randomblob(32));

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

CREATE TRIGGER IF NOT EXISTS shell_operator_on_revoke
AFTER UPDATE OF revoked_at_ms ON shell_operator_bindings
WHEN OLD.revoked_at_ms IS NULL AND NEW.revoked_at_ms IS NOT NULL
BEGIN
    UPDATE shell_enrollment_epoch SET nonce = randomblob(32);
END;

CREATE TRIGGER IF NOT EXISTS shell_operator_revoke_on_user_change
AFTER UPDATE OF status, role ON users
WHEN NEW.status <> OLD.status OR NEW.role <> OLD.role
BEGIN
    UPDATE shell_enrollment_epoch SET nonce = randomblob(32);
    UPDATE shell_operator_bindings
    SET revoked_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE revoked_at_ms IS NULL AND (
        (requester_id = NEW.user_id AND NEW.status <> 'active') OR
        (operator_id = NEW.user_id AND (NEW.status <> 'active' OR NEW.role <> 'admin'))
    );
END;
"#;

// A recycled Core user ID must never inherit either side of an old binding.
pub(super) const USER_RETIREMENT: &str = r#"
CREATE TRIGGER IF NOT EXISTS shell_operator_on_user_delete
AFTER DELETE ON users
BEGIN
    UPDATE shell_enrollment_epoch SET nonce = randomblob(32);
    UPDATE shell_operator_bindings
    SET revoked_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE revoked_at_ms IS NULL AND (requester_id = OLD.user_id OR operator_id = OLD.user_id);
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
    validity: EnrollmentValidity,
    key: BindingKey,
    operator_id: String,
    os_account_incarnation: String,
}

impl VerifiedEnrollment {
    pub(crate) fn from_verified(
        data: crate::gateway::desktop_capability::VerifiedEnrollmentData,
    ) -> Self {
        let (key, operator_id, os_account_incarnation, validity) = data.into_parts();
        Self {
            validity,
            key,
            operator_id,
            os_account_incarnation,
        }
    }
}

#[cfg(test)]
impl VerifiedEnrollment {
    pub(super) fn for_device(mut self, token: &str, device: &str) -> Self {
        self.validity.device = EnrollmentDevice::Paired {
            token: token.into(),
            device: device.into(),
        };
        self
    }

    pub(crate) fn new_for_test(
        epoch: [u8; 32],
        key: BindingKey,
        operator_id: String,
        os_account_incarnation: String,
    ) -> Self {
        Self {
            validity: EnrollmentValidity {
                epoch,
                operation: BindingAction::Enroll,
                device: EnrollmentDevice::Fixture,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                retired: tokio_util::sync::CancellationToken::new(),
            },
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

pub(super) fn active_binding(conn: &Connection, key: &BindingKey) -> Result<Binding, BindingError> {
    let (kind, target, account) = key.purpose.scope_columns();
    let scopes = match &key.purpose {
        Purpose::Login { scopes, .. } => {
            serde_json::to_string(scopes).map_err(|_| BindingError::Unauthorized)?
        }
        _ => "[]".into(),
    };
    conn.query_row(
        "SELECT b.generation, b.operator_id, b.os_account_incarnation, b.created_at_ms
         FROM shell_operator_bindings b JOIN users o ON b.operator_id = o.user_id
         WHERE b.installation = ?1 AND b.requester_id = ?2 AND b.purpose_kind = ?3
               AND b.target = ?4 AND b.account = ?5 AND b.scopes = ?6 AND b.revoked_at_ms IS NULL
               AND o.status = ?7 AND o.role = ?8",
        params![
            key.installation.as_slice(),
            key.requester,
            kind,
            target,
            account,
            scopes,
            UserStatus::Active.as_str(),
            UserRole::Admin.as_str()
        ],
        |row| {
            Ok(Binding {
                key: key.clone(),
                generation: row.get(0)?,
                operator_id: row.get(1)?,
                os_account_incarnation: row.get(2)?,
                created_at_ms: row.get(3)?,
            })
        },
    )
    .optional()?
    .ok_or(BindingError::Stale)
}

pub(crate) enum EnrollmentDevice {
    Paired {
        token: String,
        device: String,
    },
    #[cfg(test)]
    Fixture,
}

impl EnrollmentDevice {
    fn require_operator(&self, conn: &Connection, operator: &str) -> Result<(), BindingError> {
        match self {
            Self::Paired { token, device } => {
                match super::tokens::active_device_principal_on(conn, token, device)? {
                    Some((user, UserRole::Admin, _)) if user == operator => Ok(()),
                    _ => Err(BindingError::Unauthorized),
                }
            }
            #[cfg(test)]
            Self::Fixture => Ok(()),
        }
    }
}

pub(crate) struct EnrollmentValidity {
    pub(crate) operation: BindingAction,
    pub(crate) device: EnrollmentDevice,
    pub(crate) epoch: [u8; 32],
    pub(crate) deadline: std::time::Instant,
    pub(crate) retired: tokio_util::sync::CancellationToken,
}

fn current_epoch(conn: &Connection) -> Result<[u8; 32], BindingError> {
    Ok(conn.query_row(
        "SELECT nonce FROM shell_enrollment_epoch WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?)
}

impl SecurityStore {
    #[cfg(test)]
    pub(crate) fn enrollment_epoch(&self) -> Result<[u8; 32], BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        current_epoch(&conn)
    }

    pub(crate) fn begin_enrollment(
        &self,
        key: &BindingKey,
        actor: &str,
        device: &EnrollmentDevice,
        operation: BindingAction,
        os_account: &str,
    ) -> Result<[u8; 32], BindingError> {
        let mut conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        device.require_operator(&tx, actor)?;
        require_enrollment_users(&tx, actor, &key.requester)?;
        if operation != BindingAction::Enroll {
            matching_binding(&tx, key, actor, os_account, operation)?;
            return current_epoch(&tx);
        }
        let (kind, target, account) = key.purpose.scope_columns();
        let occupied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM shell_operator_bindings WHERE installation = ?1
             AND requester_id = ?2 AND purpose_kind = ?3 AND target = ?4 AND account = ?5
             AND revoked_at_ms IS NULL)",
            params![
                key.installation.as_slice(),
                key.requester,
                kind,
                target,
                account
            ],
            |row| row.get(0),
        )?;
        if occupied {
            return Err(BindingError::Occupied);
        }
        current_epoch(&tx)
    }

    pub fn enroll_operator(&self, proof: VerifiedEnrollment) -> Result<Binding, BindingError> {
        let VerifiedEnrollment {
            validity,
            mut key,
            operator_id,
            os_account_incarnation,
        } = proof;
        if validity.operation != BindingAction::Enroll {
            return Err(BindingError::Unauthorized);
        }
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
        require_enrollment_users(&tx, &operator_id, &key.requester)?;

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
        validity.check(&tx, &operator_id)?;
        tx.commit()?;
        Ok(Binding {
            key,
            operator_id,
            os_account_incarnation,
            created_at_ms,
            generation,
        })
    }

    pub(crate) fn manage_operator(
        &self,
        proof: VerifiedEnrollment,
    ) -> Result<Binding, BindingError> {
        let VerifiedEnrollment {
            validity,
            key,
            operator_id,
            os_account_incarnation,
        } = proof;
        if validity.operation == BindingAction::Enroll {
            return Err(BindingError::Unauthorized);
        }
        let mut conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_enrollment_users(&tx, &operator_id, &key.requester)?;
        let binding = matching_binding(
            &tx,
            &key,
            &operator_id,
            &os_account_incarnation,
            validity.operation,
        )?;
        validity.check(&tx, &operator_id)?;
        if matches!(validity.operation, BindingAction::Revoke { .. }) {
            retire_binding(&tx, binding.generation)?;
        }
        tx.commit()?;
        Ok(binding)
    }

    #[cfg(test)]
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
        retire_binding(&tx, generation)?;
        tx.commit()?;
        Ok(())
    }
}

impl EnrollmentValidity {
    fn check(&self, conn: &Connection, actor: &str) -> Result<(), BindingError> {
        self.device.require_operator(conn, actor)?;
        if current_epoch(conn)? != self.epoch
            || self.retired.is_cancelled()
            || std::time::Instant::now() >= self.deadline
        {
            return Err(BindingError::Stale);
        }
        Ok(())
    }
}

fn matching_binding(
    conn: &Connection,
    key: &BindingKey,
    actor: &str,
    account: &str,
    operation: BindingAction,
) -> Result<Binding, BindingError> {
    let binding = active_binding(conn, key)?;
    if binding.operator_id != actor || binding.os_account_incarnation != account {
        return Err(BindingError::Unauthorized);
    }
    if let BindingAction::Revoke { binding_generation } = operation {
        if binding.generation != binding_generation.get() {
            return Err(BindingError::Stale);
        }
    }
    Ok(binding)
}

fn retire_binding(conn: &Connection, generation: u64) -> Result<(), BindingError> {
    let changed = conn.execute(
        "UPDATE shell_operator_bindings SET revoked_at_ms = ?2 WHERE generation = ?1 AND revoked_at_ms IS NULL",
        params![generation, current_timestamp_ms()],
    )?;
    (changed == 1).then_some(()).ok_or(BindingError::Stale)
}

fn require_enrollment_users(
    conn: &Connection,
    actor: &str,
    requester: &str,
) -> Result<(), BindingError> {
    require_active_operator(conn, actor)?;
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE user_id = ?1 AND status = ?2)",
        params![requester, UserStatus::Active.as_str()],
        |row| row.get(0),
    )?;
    active.then_some(()).ok_or(BindingError::Unauthorized)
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
