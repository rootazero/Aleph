//! Persistent, revocable bindings for verified local Shell operators.

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::sync::Arc;

use super::{current_timestamp_ms, ActiveUser, SecurityStore, UserRole, UserStatus};
use crate::gateway::desktop_capability::EnrollmentLink;
use crate::gateway::security::DeviceTokenManager;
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
    SshConnect {
        host: String,
        account: String,
    },
    Login {
        host: String,
        account: String,
        scopes: Vec<String>,
    },
}

impl Purpose {
    pub(crate) fn for_target(target: &aleph_desktop::shell_auth::NativeTarget) -> Self {
        use aleph_desktop::shell_auth::NativeRequest;
        match &target.operation {
            NativeRequest::Install(_) => Purpose::Install,
            NativeRequest::SshConnect { host, account } => Purpose::SshConnect {
                host: host.as_str().into(),
                account: account.as_str().into(),
            },
            NativeRequest::Unlock { purpose } => Purpose::Unlock(purpose.as_str().to_owned()),
            NativeRequest::GitHubLogin {
                host,
                account,
                scopes,
                ..
            } => {
                let mut names: Vec<_> = scopes.iter().map(|s| s.as_str().to_owned()).collect();
                names.sort_unstable();
                names.dedup();
                Purpose::Login {
                    host: host.as_str().to_owned(),
                    account: account.as_str().to_ascii_lowercase(),
                    scopes: names,
                }
            }
        }
    }

    pub(crate) fn enrollment(self) -> aleph_desktop::shell_auth::enrollment::EnrollmentPurpose {
        use aleph_desktop::shell_auth::enrollment::EnrollmentPurpose;
        match self {
            Self::Install => EnrollmentPurpose::Install,
            Self::SshConnect { host, account } => EnrollmentPurpose::SshConnect { host, account },
            Self::Unlock(purpose) => EnrollmentPurpose::Unlock { purpose },
            Self::Login {
                host,
                account,
                scopes,
            } => EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            },
        }
    }

    // Scopes describe the grant for a login account and do not identify a second target.
    fn scope_columns(&self) -> (&str, &str, &str) {
        match self {
            Self::Install => ("install", "", ""),
            Self::SshConnect { host, account } => ("ssh_connect", host, account),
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
        self.validity.device = EnrollmentDevice::Fixture(Some((token.into(), device.into())));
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
                device: EnrollmentDevice::Fixture(None),
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                link: EnrollmentLink::fixture(),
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

pub(super) fn check_guided_binding(
    conn: &Connection,
    key: &BindingKey,
    generation: u64,
    operator: &str,
    account: &str,
) -> Result<(), BindingError> {
    let active = active_binding(conn, key)?;
    if active.generation != generation
        || active.operator_id != operator
        || active.os_account_incarnation != account
    {
        return Err(BindingError::Stale);
    }
    Ok(())
}

pub(crate) enum EnrollmentDevice {
    Paired(PairedEnrollmentDevice),
    #[cfg(test)]
    Fixture(Option<(String, String)>),
}

pub(crate) struct PairedEnrollmentDevice {
    token: String,
    device: String,
    account: ActiveUser,
    offered_epoch: [u8; 32],
}

impl EnrollmentDevice {
    fn check_offer(&self, conn: &Connection, operator: &str) -> Result<[u8; 32], BindingError> {
        self.require_operator(conn, operator)?;
        let epoch = current_epoch(conn)?;
        if matches!(self, Self::Paired(paired) if paired.offered_epoch != epoch) {
            return Err(BindingError::Stale);
        }
        Ok(epoch)
    }

    fn require_operator(&self, conn: &Connection, operator: &str) -> Result<(), BindingError> {
        let (token, device) = match self {
            Self::Paired(paired) => {
                if paired.account.id != operator || !paired.account.current(conn) {
                    return Err(BindingError::Stale);
                }
                (&paired.token, &paired.device)
            }
            #[cfg(test)]
            Self::Fixture(Some((token, device))) => (token, device),
            #[cfg(test)]
            Self::Fixture(None) => return Ok(()),
        };
        match super::tokens::active_device_principal_on(conn, token, device)? {
            Some((user, UserRole::Admin, _)) if user == operator => Ok(()),
            _ => Err(BindingError::Unauthorized),
        }
    }
}

pub(crate) struct EnrollmentValidity {
    pub(crate) operation: BindingAction,
    pub(crate) device: EnrollmentDevice,
    pub(crate) epoch: [u8; 32],
    pub(crate) deadline: std::time::Instant,
    pub(crate) link: EnrollmentLink,
}

fn current_epoch(conn: &Connection) -> Result<[u8; 32], BindingError> {
    Ok(conn.query_row(
        "SELECT nonce FROM shell_enrollment_epoch WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?)
}

impl SecurityStore {
    pub(crate) fn authenticate_enrollment_device(
        self: &Arc<Self>,
        credential: &str,
    ) -> Result<(EnrollmentDevice, String), BindingError> {
        let offered_epoch = self.enrollment_epoch()?;
        let row = DeviceTokenManager::new(Arc::clone(self))
            .validate_device_token(credential)
            .map_err(|_| BindingError::Unauthorized)?
            .ok_or(BindingError::Unauthorized)?;
        let (operator, _) = self
            .active_device_principal(&row.token_id, &row.device_id)?
            .ok_or(BindingError::Unauthorized)?;
        let account = self
            .capture_active_user(&operator)
            .filter(|account| account.role == UserRole::Admin)
            .ok_or(BindingError::Unauthorized)?;
        let device = EnrollmentDevice::Paired(PairedEnrollmentDevice {
            token: row.token_id,
            device: row.device_id,
            account,
            offered_epoch,
        });
        self.check_enrollment_device(&device, &operator)?;
        Ok((device, operator))
    }

    pub(crate) fn check_shell_binding(&self, original: &Binding) -> Result<(), BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        require_enrollment_users(&conn, &original.operator_id, &original.key.requester)?;
        if active_binding(&conn, &original.key)? != *original {
            return Err(BindingError::Stale);
        }
        Ok(())
    }

    pub(crate) fn check_enrollment_device(
        &self,
        device: &EnrollmentDevice,
        operator: &str,
    ) -> Result<(), BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        device.check_offer(&conn, operator).map(|_| ())
    }

    pub(crate) fn enrollment_epoch(&self) -> Result<[u8; 32], BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        current_epoch(&conn)
    }

    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn has_local_bindings(
        &self,
        os_account: &str,
        operator: Option<&str>,
    ) -> Result<bool, BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM shell_operator_bindings
             WHERE os_account_incarnation = ?1 AND revoked_at_ms IS NULL
               AND (?2 IS NULL OR operator_id = ?2))",
            params![os_account, operator],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn operator_bindings(
        &self,
        installation: [u8; 32],
        actor: &str,
        os_account: &str,
    ) -> Result<Vec<Binding>, BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        require_active_operator(&conn, actor)?;
        let mut query = conn.prepare(
            "SELECT b.requester_id, b.purpose_kind, b.target, b.account, b.scopes,
                    b.created_at_ms, b.generation
             FROM shell_operator_bindings b JOIN users r ON b.requester_id = r.user_id
             WHERE b.installation = ?1 AND b.operator_id = ?2 AND b.os_account_incarnation = ?3
               AND b.revoked_at_ms IS NULL AND r.status = ?4 ORDER BY b.generation LIMIT ?5",
        )?;
        let mut rows = query.query(params![
            installation.as_slice(),
            actor,
            os_account,
            UserStatus::Active.as_str(),
            aleph_desktop::shell_auth::enrollment::MAX_ENROLLMENT_CHOICES / 2
        ])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let purpose = match row.get::<_, String>(1)?.as_str() {
                "install" => Purpose::Install,
                "ssh_connect" => Purpose::SshConnect {
                    host: row.get(2)?,
                    account: row.get(3)?,
                },
                "unlock" => Purpose::Unlock(row.get(2)?),
                "login" => Purpose::Login {
                    host: row.get(2)?,
                    account: row.get(3)?,
                    scopes: serde_json::from_str(&row.get::<_, String>(4)?)
                        .map_err(|_| BindingError::Stale)?,
                },
                _ => return Err(BindingError::Stale),
            };
            result.push(Binding {
                key: BindingKey {
                    installation,
                    requester: row.get(0)?,
                    purpose,
                },
                operator_id: actor.into(),
                os_account_incarnation: os_account.into(),
                created_at_ms: row.get(5)?,
                generation: row.get(6)?,
            });
        }
        Ok(result)
    }

    pub(crate) fn can_enroll(&self, key: &BindingKey, actor: &str) -> Result<bool, BindingError> {
        let conn = self.conn.lock().map_err(|_| BindingError::Stale)?;
        require_enrollment_users(&conn, actor, &key.requester)?;
        Ok(!occupied(&conn, key)?)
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
        let epoch = device.check_offer(&tx, actor)?;
        require_enrollment_users(&tx, actor, &key.requester)?;
        if operation != BindingAction::Enroll {
            matching_binding(&tx, key, actor, os_account, operation)?;
            return Ok(epoch);
        }
        if occupied(&tx, key)? {
            return Err(BindingError::Occupied);
        }
        Ok(epoch)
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
        validity.check(&tx, &operator_id)?;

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
        validity.commit(tx, &operator_id)?;
        crate::gateway::execution_engine::shell_native::guided_changed();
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
        validity.check(&tx, &operator_id)?;
        let binding = matching_binding(
            &tx,
            &key,
            &operator_id,
            &os_account_incarnation,
            validity.operation,
        )?;
        if matches!(validity.operation, BindingAction::Revoke { .. }) {
            retire_binding(&tx, binding.generation)?;
        }
        validity.commit(tx, &operator_id)?;
        crate::gateway::execution_engine::shell_native::guided_changed();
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
            || self.link.is_retired()
            || std::time::Instant::now() >= self.deadline
        {
            return Err(BindingError::Stale);
        }
        Ok(())
    }

    fn commit(&self, tx: Transaction<'_>, actor: &str) -> Result<(), BindingError> {
        let mut tx = Some(tx);
        let mut result = Err(BindingError::Stale);
        self.link.try_with_current(&mut || {
            let Some(tx) = tx.take() else {
                return false;
            };
            result = self.link.commit(|| {
                // Recheck the credential after the final live peer observation.
                // The writer transaction keeps user and device changes out through commit.
                self.device.require_operator(&tx, actor)?;
                if self.link.is_retired() || std::time::Instant::now() >= self.deadline {
                    return Err(BindingError::Stale);
                }
                tx.commit()?;
                Ok(())
            });
            result.is_ok()
        });
        result
    }
}

fn occupied(conn: &Connection, key: &BindingKey) -> Result<bool, BindingError> {
    let (kind, target, account) = key.purpose.scope_columns();
    let occupied: bool = conn.query_row(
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
    Ok(occupied)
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

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;
    use std::sync::Arc;

    fn paired_store(role: UserRole) -> Arc<SecurityStore> {
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        store.create_user("operator", "Operator", role).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("INSERT INTO devices (device_id, device_name, device_type, public_key, fingerprint, created_at, approved_at, user_id) VALUES ('d','local','panel',x'00','f',0,0,'operator')", []).unwrap();
        }
        store
            .issue_device_token(
                "t",
                "d",
                &hex::encode(sha2::Sha256::digest(b"local-device-secret")),
                "operator",
                &[],
                current_timestamp_ms() + 60_000,
            )
            .unwrap();
        store
    }

    #[test]
    fn local_enrollment_admits_only_an_actual_active_admin_credential() {
        let store = paired_store(UserRole::Admin);
        assert!(matches!(
            store.authenticate_enrollment_device("t"),
            Err(BindingError::Unauthorized)
        ));
        assert!(matches!(
            paired_store(UserRole::Member).authenticate_enrollment_device("local-device-secret"),
            Err(BindingError::Unauthorized)
        ));
        assert!(store
            .authenticate_enrollment_device("local-device-secret")
            .is_ok());
        assert!(store.revoke_device_token("t").unwrap());
        assert!(matches!(
            store.authenticate_enrollment_device("local-device-secret"),
            Err(BindingError::Unauthorized)
        ));
    }

    #[test]
    fn local_enrollment_rejects_a_recreated_requester_before_key_access() {
        let store = paired_store(UserRole::Admin);
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let (device, operator) = store
            .authenticate_enrollment_device("local-device-secret")
            .unwrap();
        let offered = store.enrollment_epoch().unwrap();
        let key = BindingKey {
            requester: "bob".into(),
            installation: [1; 32],
            purpose: Purpose::Install,
        };
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM users WHERE user_id='bob'", [])
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        assert_ne!(offered, store.enrollment_epoch().unwrap());
        assert!(matches!(
            store.check_enrollment_device(&device, &operator),
            Err(BindingError::Stale)
        ));
        assert!(matches!(
            store.begin_enrollment(&key, &operator, &device, BindingAction::Enroll, "os"),
            Err(BindingError::Stale)
        ));
    }

    #[test]
    fn local_enrollment_device_is_fenced_by_the_captured_account_revision() {
        let store = paired_store(UserRole::Admin);
        let (device, operator) = store
            .authenticate_enrollment_device("local-device-secret")
            .unwrap();
        assert_eq!(operator, "operator");
        store
            .update_user("operator", Some("Renamed"), None, None)
            .unwrap();
        assert!(device
            .require_operator(&store.conn.lock().unwrap(), "operator")
            .is_ok());
        store
            .update_user("operator", None, Some(UserRole::Member), None)
            .unwrap();
        store
            .update_user("operator", None, Some(UserRole::Admin), None)
            .unwrap();
        assert!(device
            .require_operator(&store.conn.lock().unwrap(), "operator")
            .is_err());
        let (refreshed, _) = store
            .authenticate_enrollment_device("local-device-secret")
            .unwrap();
        assert!(refreshed
            .require_operator(&store.conn.lock().unwrap(), "operator")
            .is_ok());
    }
}
