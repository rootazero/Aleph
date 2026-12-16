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

#[cfg(test)]
tokio::task_local! {
    pub(crate) static SAVE_BARRIER: Arc<tokio::sync::Barrier>;
}

#[cfg(test)]
pub(super) async fn before_save() {
    if let Ok(barrier) = SAVE_BARRIER.try_with(Arc::clone) {
        barrier.wait().await;
        barrier.wait().await;
    }
}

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
pub struct ThinkingChange {
    pub subject: String,
    pub session: SessionKey,
    pub expected_version: String,
    pub(crate) model: crate::gateway::thinking::ThinkingRoute,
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
#[cfg(test)]
thread_local! {
    static BEFORE_DEFAULT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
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
        #[cfg(test)]
        if let Some(hook) = BEFORE_DEFAULT.take() {
            hook();
        }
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
    model: &str,
    mut pref: Option<Preference>,
) -> Result<(ThinkingSnapshot, Option<Preference>), Error> {
    let subject = &change.subject;
    let current = snapshot(meta, subject, model, pref);
    if subject.trim().is_empty()
        || model.trim().is_empty()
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
    Ok((snapshot(meta, subject, model, pref), pref))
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
    let (mut meta, metadata) = tx
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key=?"),
            [&key],
            |row| Ok((map_session_metadata(row)?, row.get::<_, Option<String>>(8)?)),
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
    let metadata_was_present = metadata.is_some();
    // The identity projection is intentionally lossy. Patch only our three
    // flat keys in the actual row, preserving legacy and unknown fields.
    let mut raw = match metadata {
        Some(raw) => serde_json::from_str::<Value>(&raw).map_err(db)?,
        // A new row has no object to preserve. Keep the modern identity
        // shape required by strict readers such as model-pin updates.
        None => serde_json::to_value(SessionIdentityMeta::default()).map_err(db)?,
    };
    let object = raw
        .as_object_mut()
        .ok_or_else(|| db("expected a session metadata object"))?;
    if meta.identity_meta.is_none()
        && metadata_was_present
        && ["role", "identity_id", "scope", "source_channel"]
            .iter()
            .any(|k| object.contains_key(*k))
    {
        return Err(db("invalid session identity metadata"));
    }
    let route = change.model.lock(&meta)?;
    let (result, next) = apply(&mut meta, &change, &route.key, pref)?;
    let identity = meta
        .identity_meta
        .as_ref()
        .ok_or_else(|| db("missing thinking revision"))?;
    for field in [REVISION, LEVEL, FORMAT] {
        if let Some(value) = identity.custom.get(field) {
            object.insert(field.into(), value.clone());
        } else {
            object.remove(field);
        }
    }
    if let (ThinkingAction::SaveDefault(_), Some(value)) = (change.action, next) {
        tx.execute(
            "INSERT OR REPLACE INTO thinking_preferences(subject,preference) VALUES (?,?)",
            params![change.subject, serde_json::to_string(&value).map_err(db)?],
        )
        .map_err(db)?;
    }
    tx.execute(
        "UPDATE sessions SET metadata=? WHERE key=?",
        params![serde_json::to_string(&object).map_err(db)?, key],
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

fn remove_journal(path: &Path) -> Result<(), Error> {
    #[cfg(test)]
    if super::file_backend::meta::failpoint::take(&path.with_extension("remove")) {
        return Err(db("injected journal cleanup failure"));
    }
    std::fs::remove_file(path)?;
    Ok(())
}

fn recover_file(base: &Path, locked_key: Option<&str>) -> Result<(), Error> {
    let journal = base.join(JOURNAL);
    if let Some(undo) = read::<Undo>(&journal)? {
        if locked_key.is_some_and(|key| key != undo.key) {
            return Ok(());
        }
        let path = super::file_backend::session_dir_for(base, &undo.key).join("metadata.json");
        let meta = read::<SessionMetadata>(&path)?;
        let rev = meta
            .as_ref()
            .and_then(|m| m.identity_meta.as_ref())
            .and_then(|i| i.custom.get(REVISION));
        if rev != Some(&json!(undo.revision)) {
            write(&base.join(DEFAULTS), &undo.before)?;
        }
        remove_journal(&journal)?;
    }
    Ok(())
}

/// Called with the target session reserved, before losing the revision that
/// proves commit. A live store already has the correct published cache in
/// either outcome. The shared lock excludes saves on other sessions.
pub(super) fn before_revision_change(base: &Path, cache: &Cache, key: &str) -> Result<(), Error> {
    let _defaults = cache.0.write().unwrap_or_else(|e| e.into_inner());
    recover_file(base, Some(key))
}

pub(super) fn load_file(base: &Path) -> Result<Cache, Error> {
    recover_file(base, None)?;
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
    let route = change.model.lock(meta)?;
    let (result, next) = apply(
        meta,
        &change,
        &route.key,
        defaults.get(&change.subject).copied(),
    )?;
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
        #[cfg(test)]
        if super::file_backend::meta::failpoint::take(&path.with_extension("rollback")) {
            return Err(db("injected rollback failure"));
        }
        write(&path, &undo.before)?;
        remove_journal(&journal)?;
        return Err(e);
    }
    *defaults = after;
    if let Err(e) = remove_journal(&journal) {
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

    fn change(key: &SessionKey, snap: &ThinkingSnapshot, action: ThinkingAction) -> ThinkingChange {
        ThinkingChange {
            subject: "alice".into(),
            session: key.clone(),
            model: "model".into(),
            expected_version: snap.version.clone(),
            action,
        }
    }

    #[tokio::test]
    async fn thinking_file_cleanup_failure_before_patch_or_delete() {
        use crate::gateway::session_store::file_backend::meta::failpoint;
        for patch in [Some(json!("low")), Some(Value::Null), None] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path();
            let key = SessionKey::main("cleanup");
            let store = open(path, true);
            store.get_or_create(&key).await.unwrap();
            let snap = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            failpoint::fail_next_write(&path.join(JOURNAL).with_extension("remove"));
            store
                .save_thinking(change(&key, &snap, ThinkingAction::SaveDefault(High)))
                .await
                .unwrap();
            assert!(path.join(JOURNAL).exists());
            if let Some(ref level) = patch {
                assert!(store
                    .patch_session(
                        &key,
                        &SessionPatch {
                            metadata: Some(json!({"think_level": level})),
                            ..Default::default()
                        }
                    )
                    .await
                    .unwrap());
            } else {
                assert!(store.delete_session(&key).await.unwrap().deleted);
            }
            drop(store);
            for _ in 0..2 {
                let store = open(path, true);
                assert_eq!(store.thinking_default("alice"), Some(High), "{patch:?}");
                if let Some(ref level) = patch {
                    assert_eq!(
                        store
                            .thinking_snapshot("alice", &key, "model")
                            .await
                            .unwrap()
                            .session,
                        (!level.is_null()).then_some(Low)
                    );
                } else {
                    assert!(store.get_metadata(&key).await.unwrap().is_none());
                }
            }
        }
    }

    #[tokio::test]
    async fn thinking_file_failed_rollback_keeps_journal_until_restart() {
        use crate::gateway::session_store::file_backend::{meta::failpoint, session_dir_for};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let key = SessionKey::main("rollback-failure");
        let store = open(path, true);
        store.get_or_create(&key).await.unwrap();
        let snap = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        failpoint::fail_next_write(
            &session_dir_for(path, &key.to_key_string()).join("metadata.json"),
        );
        failpoint::fail_next_write(&path.join(DEFAULTS).with_extension("rollback"));
        assert!(store
            .save_thinking(change(&key, &snap, ThinkingAction::SaveDefault(High)))
            .await
            .is_err());
        assert!(path.join(JOURNAL).exists());
        assert_eq!(
            read::<Defaults>(&path.join(DEFAULTS)).unwrap().unwrap()["alice"].level,
            High
        );
        assert_eq!(store.thinking_default("alice"), None);
        drop(store);
        for _ in 0..2 {
            assert_eq!(
                open(path, true)
                    .thinking_snapshot("alice", &key, "model")
                    .await
                    .unwrap(),
                snap
            );
        }
    }

    #[tokio::test]
    async fn thinking_file_interrupted_recovery_retries_rollback() {
        use crate::gateway::session_store::file_backend::meta::failpoint;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let journal = path.join(JOURNAL);
        let revision = Uuid::new_v4();
        let old = Preference {
            level: Low,
            revision: Uuid::new_v4(),
        };
        write(
            &journal,
            &Undo {
                key: SessionKey::main("unfinished").to_key_string(),
                revision,
                before: Defaults::from([("alice".into(), old)]),
            },
        )
        .unwrap();
        write(
            &path.join(DEFAULTS),
            &Defaults::from([(
                "alice".into(),
                Preference {
                    level: High,
                    revision,
                },
            )]),
        )
        .unwrap();
        for (failure, expected) in [
            (path.join(DEFAULTS), High),
            (journal.with_extension("remove"), Low),
        ] {
            failpoint::fail_next_write(&failure);
            assert!(FileSessionStore::new(FileSessionStoreConfig {
                base_dir: path.into(),
                ..Default::default()
            })
            .is_err());
            assert!(journal.exists());
            assert_eq!(
                read::<Defaults>(&path.join(DEFAULTS)).unwrap().unwrap()["alice"].level,
                expected
            );
        }
        for _ in 0..2 {
            assert_eq!(open(path, true).thinking_default("alice"), Some(Low));
        }
    }

    #[tokio::test]
    async fn thinking_sqlite_legacy_pin_stays_inert_across_first_save() {
        use crate::gateway::session_snapshot::snapshot_from_metadata;

        let temp = tempfile::tempdir().unwrap();
        let key = SessionKey::main("legacy-pin");
        let store = open(temp.path(), false);
        store.get_or_create(&key).await.unwrap();
        let conn = rusqlite::Connection::open(temp.path().join("sessions.db")).unwrap();
        let replace = |value: &Value| {
            conn.execute(
                "UPDATE sessions SET metadata=? WHERE key=?",
                rusqlite::params![value.to_string(), key.to_key_string()],
            )
            .unwrap();
        };
        let legacy = json!({"topic":"旧标题","model_pin":"m1","model_pin_generation":"7"});
        replace(&legacy);
        let initial = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        assert_eq!(initial.session, None);
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert!(meta.identity_meta.is_none());
        let before = snapshot_from_metadata(&meta);
        assert_eq!(before.model_pin, None);
        let mut previous = initial;
        for level in [Some(High), None] {
            let saved = store
                .save_thinking(change(&key, &previous, ThinkingAction::SetSession(level)))
                .await
                .unwrap();
            let reread = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            let meta = store.get_metadata(&key).await.unwrap().unwrap();
            let after = snapshot_from_metadata(&meta);
            assert_eq!((&saved, &before.model_pin), (&reread, &after.model_pin));
            assert_eq!(after.model_pin_provider, before.model_pin_provider);
            assert_eq!(after.model, before.model);
            assert_eq!(after.model_provider, before.model_provider);
            assert_eq!(after.think_level.as_deref(), level.map(|l| l.id()));
            let raw: String = conn
                .query_row(
                    "SELECT metadata FROM sessions WHERE key=?",
                    [key.to_key_string()],
                    |r| r.get(0),
                )
                .unwrap();
            let identity = SessionIdentityMeta::from_json_str(Some(&raw));
            assert!(!identity.custom.contains_key("model_pin"));
            assert!(!identity.custom.contains_key("model_pin_generation"));
            let mut actual: Value = serde_json::from_str(&raw).unwrap();
            for field in [REVISION, LEVEL, FORMAT] {
                actual.as_object_mut().unwrap().remove(field);
            }
            assert_eq!(actual, legacy);
            previous = saved;
        }

        let mut modern = serde_json::to_value(SessionIdentityMeta::owner("panel")).unwrap();
        replace(&modern);
        let mut previous = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        for (field, value) in [
            ("model_pin", "m1"),
            ("model_pin_generation", "7"),
            ("model_pin_provider", "p1"),
        ] {
            modern[field] = json!(value);
            replace(&modern);
            let current = store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap();
            assert_ne!(previous.version, current.version, "{field}");
            previous = current;
        }
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(
            snapshot_from_metadata(&meta).model_pin.as_deref(),
            Some("m1")
        );
    }

    #[tokio::test]
    async fn thinking_sqlite_legacy_topic_preserves_hidden_fields() {
        use crate::gateway::session_snapshot::snapshot_from_metadata;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sessions.db");
        let key = SessionKey::main("legacy-topic");
        let manager = || {
            SessionManager::new(SessionManagerConfig {
                db_path: path.clone(),
                ..Default::default()
            })
            .unwrap()
        };
        let store = manager();
        store.get_or_create(&key).await.unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let mut raw = json!({"topic":"旧标题","status":"open","think_level":"max",
            "extra":{"untouched":true},"model_pin":"m1","model_pin_provider":"hidden",
            "model_pin_generation":"7","permissions":["admin"],"exec_tier":"full"});
        conn.execute(
            "UPDATE sessions SET metadata=? WHERE key=?",
            rusqlite::params![raw.to_string(), key.to_key_string()],
        )
        .unwrap();
        let read = || {
            let json: String = conn
                .query_row(
                    "SELECT metadata FROM sessions WHERE key=?",
                    [key.to_key_string()],
                    |row| row.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&json).unwrap()
        };
        let before = snapshot_from_metadata(&store.get_metadata(&key).await.unwrap().unwrap());
        store.set_topic(&key, "新标题").await.unwrap();
        raw["topic"] = json!("新标题");
        assert_eq!(read(), raw);
        drop(store);
        let store = manager();
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        let after = snapshot_from_metadata(&meta);
        assert_eq!(after.model, before.model);
        assert_eq!(after.model_provider, before.model_provider);
        assert_eq!(after.model_pin, None);
        assert_eq!(after.model_pin_provider, None);
        assert_eq!(after.think_level.as_deref(), Some("high"));
        let custom = &meta.identity_meta.unwrap().custom;
        assert_eq!(custom["topic"], "新标题");
        assert_eq!(custom.len(), 3);
        assert!(store
            .patch_session(
                &key,
                &SessionPatch {
                    status: Some("updated".into()),
                    ..Default::default()
                }
            )
            .await
            .unwrap());
        raw["status"] = json!("updated");
        assert_eq!(read(), raw);
        store.close_session(&key, None).await.unwrap();
        raw["status"] = json!("closed");
        assert_eq!(read(), raw);

        // A legacy patch must invalidate a previous v2 marker, even on a flat row.
        let snap = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        store
            .save_thinking(change(&key, &snap, ThinkingAction::SetSession(Some(Max))))
            .await
            .unwrap();
        assert!(store
            .patch_session(
                &key,
                &SessionPatch {
                    metadata: Some(json!({"think_level":"max"})),
                    ..Default::default()
                }
            )
            .await
            .unwrap());
        assert!(read().get(FORMAT).is_none());
        let legacy = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        assert_eq!(legacy.session, Some(High));
        let cleared = store
            .save_thinking(change(&key, &legacy, ThinkingAction::SetSession(None)))
            .await
            .unwrap();
        store.set_topic(&key, "已清除").await.unwrap();
        let flat = read();
        assert!(flat.get(LEVEL).is_none());
        assert_eq!(flat["extra"], raw["extra"]);
        assert_eq!(flat["model_pin"], raw["model_pin"]);

        // Recording a real origin requires modern identity fields.
        store
            .set_source_channel(&key, "telegram", Some("chat-42"))
            .await
            .unwrap();
        store.set_topic(&key, "现代标题").await.unwrap();
        drop(store);
        let store = manager();
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(meta.origin_channel().as_deref(), Some("telegram"));
        assert_eq!(meta.origin_conversation().as_deref(), Some("chat-42"));
        let after = snapshot_from_metadata(&meta);
        assert_eq!(after.think_level, None);
        assert_eq!(after.model, before.model);
        assert_eq!(after.model_provider, before.model_provider);
        assert_eq!(after.model_pin, None);
        assert_eq!(after.model_pin_provider, None);
        assert_eq!(
            store
                .thinking_snapshot("alice", &key, "model")
                .await
                .unwrap(),
            cleared
        );
        let modern = read();
        assert_eq!(modern["topic"], "现代标题");
        let custom = &meta.identity_meta.unwrap().custom;
        for field in [
            "extra",
            "model_pin",
            "model_pin_provider",
            "model_pin_generation",
            "permissions",
            "exec_tier",
        ] {
            assert!(!custom.contains_key(field));
            assert_eq!(modern["__aleph_legacy_metadata"][field], raw[field]);
        }
    }

    #[tokio::test]
    async fn thinking_sqlite_archive_depth_and_restart() {
        use crate::gateway::session_snapshot::snapshot_from_metadata;

        for depth in [126, 127] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path();
            let key = SessionKey::main("legacy-depth");
            open(path, false).get_or_create(&key).await.unwrap();
            let conn = rusqlite::Connection::open(path.join("sessions.db")).unwrap();
            let extra = (1..depth).fold(json!(42), |v, _| Value::Array(vec![v]));
            let mut raw = json!({"topic":"旧标题", "think_level":"max", "model_pin":"hidden"});
            raw["extra"] = extra;
            let write = |s: &str| {
                conn.execute(
                    "UPDATE sessions SET metadata=? WHERE key=?",
                    rusqlite::params![s, key.to_key_string()],
                )
                .unwrap()
            };
            let read = || {
                conn.query_row(
                    "SELECT metadata FROM sessions WHERE key=?",
                    [key.to_key_string()],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
            };
            write(&raw.to_string());
            let store = open(path, false);
            let before = read();
            let result = store
                .set_source_channel(&key, "telegram", Some("chat-42"))
                .await;
            if depth == 127 {
                assert!(result.is_err());
                assert_eq!(read(), before);
            } else {
                result.unwrap();
            }
            drop(store);
            let store = open(path, false);
            store.set_topic(&key, "新标题").await.unwrap();
            drop(store);
            let store = open(path, false);
            let meta = store.get_metadata(&key).await.unwrap().unwrap();
            assert_eq!(session_level(&meta), Some(High));
            assert_eq!(snapshot_from_metadata(&meta).model_pin, None);
            let updated: Value = serde_json::from_str(&read()).unwrap();
            assert_eq!(updated["topic"], "新标题");
            let fields = if depth == 126 {
                &updated["__aleph_legacy_metadata"]
            } else {
                &updated
            };
            assert_eq!(fields["extra"], raw["extra"]);
            assert_eq!(fields["model_pin"], "hidden");
            if depth == 126 {
                let before_patch = read();
                assert!(!store
                    .patch_session(
                        &key,
                        &SessionPatch {
                            metadata: Some(json!({"__aleph_legacy_metadata": null})),
                            ..Default::default()
                        }
                    )
                    .await
                    .unwrap());
                assert_eq!(read(), before_patch);
            }
            let unreadable = format!("{{\"extra\":{before}}}");
            if depth == 127 {
                write(&unreadable);
                assert!(store.set_topic(&key, "拒绝覆盖").await.is_err());
                assert_eq!(read(), unreadable);
            }
        }
    }

    #[tokio::test]
    async fn thinking_sqlite_raw_legacy_row_survives_restarts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let key = SessionKey::main("legacy");
        open(path, false).get_or_create(&key).await.unwrap();
        let conn = rusqlite::Connection::open(path.join("sessions.db")).unwrap();
        let legacy = json!({"topic":"旧标题","status":"open","think_level":"max","extra":{"untouched":true}});
        conn.execute(
            "UPDATE sessions SET metadata=? WHERE key=?",
            rusqlite::params![legacy.to_string(), key.to_key_string()],
        )
        .unwrap();
        let store = open(path, false);
        let snap = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        assert_eq!(snap.session, Some(High));
        assert_eq!(
            session_level(&store.get_metadata(&key).await.unwrap().unwrap()),
            Some(High)
        );
        let saved = store
            .save_thinking(change(&key, &snap, ThinkingAction::SaveDefault(Low)))
            .await
            .unwrap();
        assert_eq!(saved.session, Some(Low));
        drop(store);
        for _ in 0..2 {
            let store = open(path, false);
            assert_eq!(
                store
                    .thinking_snapshot("alice", &key, "model")
                    .await
                    .unwrap(),
                saved
            );
            let raw: String = conn
                .query_row(
                    "SELECT metadata FROM sessions WHERE key=?",
                    [key.to_key_string()],
                    |r| r.get(0),
                )
                .unwrap();
            let mut actual: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(actual[LEVEL], "low");
            assert_eq!(actual[FORMAT], 2);
            let mut expected = legacy.clone();
            expected[LEVEL] = json!("low");
            actual.as_object_mut().unwrap().remove(REVISION);
            actual.as_object_mut().unwrap().remove(FORMAT);
            assert_eq!(actual, expected);
        }
        for bad in ["{", "[]", "42"] {
            conn.execute(
                "UPDATE sessions SET metadata=? WHERE key=?",
                [bad, &key.to_key_string()],
            )
            .unwrap();
            let store = open(path, false);
            if let Ok(snap) = store.thinking_snapshot("alice", &key, "model").await {
                assert!(store
                    .save_thinking(change(&key, &snap, ThinkingAction::SaveDefault(High)))
                    .await
                    .is_err());
            }
            assert_eq!(
                conn.query_row(
                    "SELECT metadata FROM sessions WHERE key=?",
                    [key.to_key_string()],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                bad
            );
            assert_eq!(store.thinking_default("alice"), Some(Low));
        }
    }

    #[tokio::test]
    async fn thinking_sqlite_snapshot_serializes_concurrent_save() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main("serialize");
        store.get_or_create(&key).await.unwrap();
        let snap = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        let snap = store
            .save_thinking(change(&key, &snap, ThinkingAction::SaveDefault(Medium)))
            .await
            .unwrap();
        let before = store
            .save_thinking(change(&key, &snap, ThinkingAction::SetSession(Some(Low))))
            .await
            .unwrap();
        let conn = store.conn.clone();
        let cache = store.thinking.clone();
        let encoded: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT metadata FROM sessions WHERE key=?",
                [key.to_key_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(serde_json::from_str::<SessionIdentityMeta>(&encoded).is_ok());
        let concurrent = change(&key, &before, ThinkingAction::SaveDefault(High));
        // Attempt the same writer exactly between the two snapshot reads.
        BEFORE_DEFAULT.set(Some(Box::new(move || {
            if let Ok(mut guard) = conn.try_lock() {
                save_sqlite(&mut guard, &cache, concurrent).unwrap();
            }
        })));
        let observed = store
            .thinking_snapshot("alice", &key, "model")
            .await
            .unwrap();
        assert!(BEFORE_DEFAULT.take().is_none());
        assert_eq!(observed, before);
        let after = store
            .save_thinking(change(&key, &before, ThinkingAction::SaveDefault(High)))
            .await
            .unwrap();
        assert_eq!((after.session, after.default), (Some(High), Some(High)));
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
