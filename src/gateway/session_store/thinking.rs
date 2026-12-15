//! Versioned session overrides and authenticated account defaults.
use super::{error::SessionStoreError as Error, types::SessionMetadata, SessionKey};
use crate::agents::thinking::{
    stored_level, ThinkLevel, THINK_LEVEL_SESSION_KEY as LEVEL, THINK_LEVEL_VERSION_KEY as FORMAT,
};
use crate::gateway::session_manager::SessionIdentityMeta;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, RwLock},
};
use uuid::Uuid;

pub(crate) const REVISION: &str = "think_level_revision";
const DEFAULTS: &str = ".thinking-defaults.json";
const JOURNAL: &str = ".thinking-undo.json";

#[derive(Clone, Copy, Debug)]
pub enum ThinkingAction {
    SetSession(Option<ThinkLevel>),
    SaveDefault(ThinkLevel),
}

/// Only constructed after the caller, both write grants and the current target
/// have been resolved by Core. Never deserialize a subject from a wire request.
#[derive(Debug)]
pub struct ThinkingChange {
    pub subject: String,
    pub session: SessionKey,
    pub expected_version: String,
    pub model: String,
    pub action: ThinkingAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingSnapshot {
    pub version: String,
    pub default: Option<ThinkLevel>,
    pub session: Option<ThinkLevel>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Preference {
    level: ThinkLevel,
    revision: Uuid,
}
type Defaults = HashMap<String, Preference>;
#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<RwLock<Defaults>>);
impl Cache {
    fn get(&self, subject: &str) -> Option<Preference> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(subject)
            .copied()
    }
    pub(super) fn level(&self, subject: &str) -> Option<ThinkLevel> {
        self.get(subject).map(|p| p.level)
    }
    pub(super) fn snapshot(
        &self,
        meta: &SessionMetadata,
        subject: &str,
        model: &str,
    ) -> ThinkingSnapshot {
        snapshot(meta, subject, model, self.get(subject))
    }
}

pub(crate) fn session_level(meta: &SessionMetadata) -> Option<ThinkLevel> {
    let custom = &meta.identity_meta.as_ref()?.custom;
    let raw = custom.get(LEVEL)?.as_str()?;
    stored_level(
        raw,
        custom
            .get(FORMAT)
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok()),
    )
}

/// A generic patch without an explicit numeric format is always legacy.
pub(crate) fn record_patch(
    identity: &mut SessionIdentityMeta,
    patch: &serde_json::Map<String, Value>,
) {
    if patch.contains_key(LEVEL) {
        if !patch.contains_key(FORMAT) {
            identity.custom.remove(FORMAT);
        }
        identity
            .custom
            .insert(REVISION.into(), json!(Uuid::new_v4()));
    }
}

fn snapshot(
    meta: &SessionMetadata,
    subject: &str,
    model: &str,
    pref: Option<Preference>,
) -> ThinkingSnapshot {
    use crate::providers::session_model_handle::{
        MODEL_PIN_GENERATION_SESSION_KEY, MODEL_PIN_PROVIDER_SESSION_KEY, MODEL_PIN_SESSION_KEY,
    };
    let session = session_level(meta);
    let custom = |key: &str| meta.identity_meta.as_ref().and_then(|i| i.custom.get(key));
    let tag = json!([
        subject,
        meta.key,
        meta.created_at,
        meta.model_provider,
        meta.model,
        model,
        custom(MODEL_PIN_GENERATION_SESSION_KEY),
        custom(MODEL_PIN_PROVIDER_SESSION_KEY),
        custom(MODEL_PIN_SESSION_KEY),
        custom(REVISION),
        session,
        pref
    ]);
    ThinkingSnapshot {
        version: hex::encode(Sha256::digest(tag.to_string())),
        session,
        default: pref.map(|p| p.level),
    }
}

fn apply(
    meta: &mut SessionMetadata,
    change: &ThinkingChange,
    mut pref: Option<Preference>,
) -> Result<(ThinkingSnapshot, Option<Preference>), Error> {
    let subject = &change.subject;
    let current = snapshot(meta, subject, &change.model, pref);
    if subject.trim().is_empty()
        || change.model.trim().is_empty()
        || meta.key != change.session.to_key_string()
        || current.version != change.expected_version
    {
        return Err(Error::ThinkingConflict);
    }
    let revision = Uuid::new_v4();
    let session = match change.action {
        ThinkingAction::SetSession(level) => level,
        ThinkingAction::SaveDefault(level) => {
            pref = Some(Preference { level, revision });
            current.session.map(|_| level)
        }
    };
    let custom = &mut meta
        .identity_meta
        .get_or_insert_with(Default::default)
        .custom;
    custom.insert(REVISION.into(), json!(revision));
    if let Some(level) = session {
        custom.insert(LEVEL.into(), json!(level.id()));
        custom.insert(FORMAT.into(), json!(2));
    } else {
        custom.remove(LEVEL);
        custom.remove(FORMAT);
    }
    Ok((snapshot(meta, subject, &change.model, pref), pref))
}

pub(crate) fn db(e: impl std::fmt::Display) -> Error {
    Error::DatabaseError(e.to_string())
}

pub(crate) fn load_sqlite(conn: &rusqlite::Connection) -> Result<Cache, Error> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS thinking_preferences(subject TEXT PRIMARY KEY, preference TEXT NOT NULL)").map_err(db)?;
    let mut stmt = conn
        .prepare("SELECT subject,preference FROM thinking_preferences")
        .map_err(db)?;
    let mut prefs = Defaults::new();
    let mut rows = stmt.query([]).map_err(db)?;
    while let Some(row) = rows.next().map_err(db)? {
        prefs.insert(
            row.get(0).map_err(db)?,
            serde_json::from_str(&row.get::<_, String>(1).map_err(db)?).map_err(db)?,
        );
    }
    Ok(Cache(Arc::new(RwLock::new(prefs))))
}

pub(super) fn save_sqlite(
    conn: &mut rusqlite::Connection,
    cache: &Cache,
    change: ThinkingChange,
) -> Result<ThinkingSnapshot, Error> {
    use crate::gateway::session_manager::ops::{map_session_metadata, SESSION_COLUMNS};
    use rusqlite::{params, OptionalExtension, TransactionBehavior};
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    let key = change.session.to_key_string();
    let mut meta = tx
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key=?"),
            [&key],
            map_session_metadata,
        )
        .optional()
        .map_err(db)?
        .ok_or_else(|| Error::NotFound(key.clone()))?;
    let raw: Option<String> = tx
        .query_row(
            "SELECT preference FROM thinking_preferences WHERE subject=?",
            [&change.subject],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    let pref = raw
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(db)?;
    let (result, next) = apply(&mut meta, &change, pref)?;
    if let (ThinkingAction::SaveDefault(_), Some(value)) = (change.action, next) {
        tx.execute(
            "INSERT OR REPLACE INTO thinking_preferences(subject,preference) VALUES (?,?)",
            params![change.subject, serde_json::to_string(&value).map_err(db)?],
        )
        .map_err(db)?;
    }
    tx.execute(
        "UPDATE sessions SET metadata=? WHERE key=?",
        params![serde_json::to_string(&meta.identity_meta).map_err(db)?, key],
    )
    .map_err(db)?;
    let mut defaults = cache.0.write().unwrap_or_else(|e| e.into_inner());
    tx.commit().map_err(db)?;
    if let Some(value) = next {
        defaults.insert(change.subject, value);
    }
    Ok(result)
}

/// The session rename is the commit point. Until then, the journal can
/// restore the old preferences without touching unrelated session fields.
#[derive(Serialize, Deserialize)]
struct Undo {
    key: String,
    revision: Uuid,
    before: Defaults,
}

fn write(path: &Path, data: &impl Serialize) -> Result<(), Error> {
    #[cfg(test)]
    if super::file_backend::meta::failpoint::take(path) {
        return Err(db("injected thinking write failure"));
    }
    crate::utils::atomic_io::write_atomic(path, &serde_json::to_vec(data).map_err(db)?)?;
    Ok(())
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, Error> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map(Some).map_err(db),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn load_file(base: &Path) -> Result<Cache, Error> {
    let journal = base.join(JOURNAL);
    if let Some(undo) = read::<Undo>(&journal)? {
        let path = super::file_backend::session_dir_for(base, &undo.key).join("metadata.json");
        let meta = read::<SessionMetadata>(&path)?;
        let rev = meta
            .as_ref()
            .and_then(|m| m.identity_meta.as_ref())
            .and_then(|i| i.custom.get(REVISION));
        if rev != Some(&json!(undo.revision)) {
            write(&base.join(DEFAULTS), &undo.before)?;
        }
        std::fs::remove_file(journal)?;
    }
    Ok(Cache(Arc::new(RwLock::new(
        read(&base.join(DEFAULTS))?.unwrap_or_default(),
    ))))
}

pub(super) fn save_file(
    base: &Path,
    cache: &Cache,
    mut guard: super::file_backend::meta::MetaGuard,
    change: ThinkingChange,
) -> Result<ThinkingSnapshot, Error> {
    let meta = guard
        .existing_mut()
        .ok_or_else(|| Error::NotFound(change.session.to_key_string()))?;
    // The shared write lock serializes account changes across session locks.
    let mut defaults = cache.0.write().unwrap_or_else(|e| e.into_inner());
    let (result, next) = apply(meta, &change, defaults.get(&change.subject).copied())?;
    let journal = base.join(JOURNAL);
    if journal.try_exists()? {
        return Err(db("thinking recovery pending"));
    }
    let (ThinkingAction::SaveDefault(_), Some(pref)) = (change.action, next) else {
        guard.commit_thinking()?;
        return Ok(result);
    };
    let undo = Undo {
        key: meta.key.clone(),
        revision: pref.revision,
        before: defaults.clone(),
    };
    let mut after = defaults.clone();
    after.insert(change.subject, pref);
    write(&journal, &undo)?;
    let path = base.join(DEFAULTS);
    if let Err(e) = write(&path, &after).and_then(|()| guard.commit_thinking()) {
        write(&path, &undo.before)?;
        std::fs::remove_file(journal)?;
        return Err(e);
    }
    *defaults = after;
    if let Err(e) = std::fs::remove_file(journal) {
        tracing::warn!(error=%e,"Thinking journal cleanup deferred to restart");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
    use crate::gateway::session_store::{
        file_backend::{FileSessionStore, FileSessionStoreConfig},
        types::SessionPatch,
        SessionStore,
    };
    use std::path::Path;
    use ThinkLevel::*;

    fn open(path: &Path, file: bool) -> Box<dyn SessionStore> {
        if file {
            Box::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: path.into(),
                    ..Default::default()
                })
                .unwrap(),
            )
        } else {
            Box::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: path.join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
            )
        }
    }

    #[tokio::test]
    async fn thinking_preference_contract_rolls_back_every_write() {
        for stage in [
            JOURNAL,
            DEFAULTS,
            "metadata.json",
            "sql-pref",
            "sql-session",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path();
            let file = !stage.starts_with("sql-");
            let store = open(path, file);
            let key = SessionKey::main("rollback");
            store.get_or_create(&key).await.unwrap();
            let before = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            if file {
                use crate::gateway::session_store::file_backend::{
                    meta::failpoint, session_dir_for,
                };
                let dir = if stage == "metadata.json" {
                    session_dir_for(path, &key.to_key_string())
                } else {
                    path.to_owned()
                };
                failpoint::fail_next_write(&dir.join(stage));
            } else {
                let target = if stage == "sql-pref" {
                    "INSERT ON thinking_preferences"
                } else {
                    "UPDATE ON sessions"
                };
                rusqlite::Connection::open(path.join("sessions.db")).unwrap().execute_batch(&format!("CREATE TRIGGER reject BEFORE {target} BEGIN SELECT RAISE(ABORT,'injected'); END;")).unwrap();
            }
            let change = ThinkingChange {
                subject: "alice".into(),
                session: key.clone(),
                model: "model".into(),
                expected_version: before.version.clone(),
                action: ThinkingAction::SaveDefault(High),
            };
            assert!(store.save_thinking(change).await.is_err(), "{stage}");
            assert_eq!(store.thinking_default("alice"), None);
            drop(store);
            let restored = open(path, file);
            assert_eq!(
                restored
                    .thinking_snapshot("alice", &key, "model")
                    .await
                    .unwrap(),
                before,
                "{stage}"
            );
        }
    }

    #[tokio::test]
    async fn thinking_preference_contract_recovers_interrupted_commit() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let key = SessionKey::main("recover");
        let store = open(path, true);
        store.get_or_create(&key).await.unwrap();
        let before = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        let change = ThinkingChange {
            subject: "alice".into(),
            session: key.clone(),
            model: "model".into(),
            expected_version: before.version,
            action: ThinkingAction::SaveDefault(High),
        };
        store.save_thinking(change).await.unwrap();
        drop(store);
        let prefs = read::<Defaults>(&path.join(DEFAULTS)).unwrap().unwrap();
        for (revision, expected) in [
            (prefs["alice"].revision, Some(High)),
            (Uuid::new_v4(), None),
        ] {
            write(
                &path.join(JOURNAL),
                &Undo {
                    key: key.to_key_string(),
                    revision,
                    before: Defaults::new(),
                },
            )
            .unwrap();
            for _ in 0..2 {
                assert_eq!(open(path, true).thinking_default("alice"), expected);
            }
        }
    }

    #[tokio::test]
    async fn thinking_preference_contract() {
        for file in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let key = SessionKey::main("thinking");
            let store = open(temp.path(), file);
            store.get_or_create(&key).await.unwrap();
            let snapshot = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            assert_eq!(snapshot.default.unwrap_or(Medium), Medium);
            let change = |snap: &ThinkingSnapshot, action| ThinkingChange {
                subject: "alice".into(),
                session: key.clone(),
                expected_version: snap.version.clone(),
                model: "model".into(),
                action,
            };
            let other = SessionKey::main("other");
            store.get_or_create(&other).await.unwrap();
            let other_before = store
                .thinking_snapshot("alice", &other, "model")
                .await
                .unwrap();
            let mut stale_model = change(&snapshot, ThinkingAction::SaveDefault(Off));
            stale_model.model = "another endpoint".into();
            assert!(matches!(
                store.save_thinking(stale_model).await,
                Err(Error::ThinkingConflict)
            ));
            let saved = store
                .save_thinking(change(&snapshot, ThinkingAction::SaveDefault(High)))
                .await
                .unwrap();
            assert_eq!(saved.session, None);
            let mut stale_default = change(&other_before, ThinkingAction::SetSession(Some(Off)));
            stale_default.session = other.clone();
            assert!(matches!(
                store.save_thinking(stale_default).await,
                Err(Error::ThinkingConflict)
            ));
            let other_after = store
                .thinking_snapshot("alice", &other, "model")
                .await
                .unwrap();
            assert_eq!(
                (other_after.default, other_after.session),
                (Some(High), None)
            );
            drop(store);
            let store = open(temp.path(), file);
            assert_eq!(store.thinking_default("alice"), Some(High));
            assert_eq!(store.thinking_default("bob"), None);
            let old = SessionPatch {
                metadata: Some(serde_json::json!({"think_level":"max"})),
                ..Default::default()
            };
            store.patch_session(&key, &old).await.unwrap();
            for _ in 0..2 {
                assert_eq!(
                    store
                        .thinking_snapshot("alice", &key, "model")
                        .await
                        .unwrap()
                        .session,
                    Some(High)
                );
            }
            assert!(store
                .save_thinking(change(&saved, ThinkingAction::SetSession(None)))
                .await
                .is_err());
            let snap = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            let max = store
                .save_thinking(change(&snap, ThinkingAction::SetSession(Some(Max))))
                .await
                .unwrap();
            assert_eq!(max.session, Some(Max));
            let applied = store
                .save_thinking(change(&max, ThinkingAction::SaveDefault(Low)))
                .await
                .unwrap();
            assert_eq!((applied.default, applied.session), (Some(Low), Some(Low)));
            let (save, clear) = tokio::join!(
                store.save_thinking(change(&applied, ThinkingAction::SaveDefault(Off))),
                store.save_thinking(change(&applied, ThinkingAction::SetSession(None)))
            );
            assert_ne!(save.is_ok(), clear.is_ok());
            let winner = save.or(clear).unwrap();
            drop(store);
            assert_eq!(
                open(temp.path(), file)
                    .thinking_snapshot("alice", &key, "model")
                    .await
                    .unwrap(),
                winner
            );
        }
    }
}
