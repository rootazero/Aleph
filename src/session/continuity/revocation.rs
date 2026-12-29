//! The event transaction owns the visibility change. A durable, independent
//! denial precedes it and stays in force until the generation is rebuilt.
use super::{
    export::{session_page, verify_scope},
    replica::{
        check_private, digest, directory, lock_generation, locked, open_child, storage, sync,
        Generation, Manifest, Protection,
    },
    Position, ScopeKey, Source,
};
use crate::{
    gateway::security::{read_current_token_readonly, store::OWNER_USER_ID},
    secrets::crypto::SecretsCrypto,
    session::SessionError,
    utils::sqlite_open::open_sqlite_readonly,
};
use cap_std::fs::Dir;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const ROOT: &str = "recovery";
const AUTHORITY: &str = "recovery-authority";
const WITNESS: &str = ".visibility";
const MAX_BINDING: u64 = 64 * 1024;
type Result<T> = std::result::Result<T, SessionError>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u8,
    scope: ScopeKey,
    device: Device,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_stamp: Option<i64>,
    position: Position,
    pending: Option<u64>,
    // Keep the exact edit available for cleanup after a crash. Compaction
    // retires events too, but deliberately retains their raw evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_sources: Option<(u64, u64)>,
    // Retain the previous committed edit until a superseding reset commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_sources: Option<(u64, u64)>,
    // Older intents lack proof that both artifact namespaces were absent.
    #[serde(default)]
    store_unused: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    data: (u64, u64),
    primary: (u64, u64),
    security: (u64, u64),
    replica: (u64, u64),
    nonce: [u8; 16],
}

pub(super) struct Local {
    device: Device,
    pub(super) key: SecretsCrypto,
    authority: Dir,
    path: PathBuf,
    data: PathBuf,
}

fn identity(path: &Path, dir: bool) -> Result<(u64, u64)> {
    let meta = path.symlink_metadata().map_err(storage)?;
    // SAFETY: geteuid has no memory preconditions.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o022 != 0
        || (if dir {
            !meta.is_dir()
        } else {
            !meta.is_file() || meta.nlink() != 1
        })
    {
        return Err(locked());
    }
    Ok((meta.dev(), meta.ino()))
}

// The file backend atomically replaces metadata.json on every edit. Its
// containing directory survives updates and moves away on archival. Bind
// the first event to that directory, never to a later file at the same key.
// The live stamp follows the same attribution rules as SQLite. Only the
// local personal owner may register a replica or validate its witness.
fn file_metadata(
    data: &Path,
    session: &crate::session::SessionId,
) -> Option<(
    i64,
    crate::scope::ScopeAttribution,
    crate::gateway::session_store::types::SessionMetadata,
)> {
    use crate::gateway::session_store::{file_backend::session_dir_for, types::SessionMetadata};
    use sha2::{Digest, Sha256};
    let key = session.to_key_string();
    let base = data.join("sessions");
    let path = session_dir_for(&base, &key);
    if path.parent() != Some(base.as_path()) {
        return None;
    }
    let mut dir = directory(data, false).ok()?;
    for name in [OsStr::new("sessions"), path.file_name()?] {
        let child = open_child(&dir, name, libc::O_RDONLY | libc::O_DIRECTORY).ok()?;
        let meta = child.metadata().ok()?;
        // SAFETY: geteuid has no memory preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return None;
        }
        dir = Dir::from_std_file(child);
    }
    let file = open_child(&dir, OsStr::new("metadata.json"), libc::O_RDONLY).ok()?;
    check_private(&file, false).ok()?;
    let saved: SessionMetadata = serde_json::from_reader(file.take(1024 * 1024)).ok()?;
    let attr = super::attribution(saved.owner_user_id.as_deref()?, saved.scope_id.as_deref()?)?;
    if saved.key != key || saved.agent_id != session.agent_id() {
        return None;
    }
    let directory = dir.into_std_file().metadata().ok()?;
    let created = directory
        .created()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let hash = Sha256::new()
        .chain_update(directory.dev().to_le_bytes())
        .chain_update(directory.ino().to_le_bytes())
        .chain_update(created.as_nanos().to_le_bytes())
        .chain_update(saved.created_at.to_le_bytes())
        .finalize();
    // Keep file stamps disjoint from the positive SQLite metadata row ids.
    let stamp = i64::from_le_bytes(hash[..8].try_into().ok()?) | i64::MIN;
    Some((stamp, attr, saved))
}

pub(super) fn file_binding(
    conn: &Connection,
    session: &crate::session::SessionId,
) -> Option<(i64, crate::scope::ScopeAttribution)> {
    file_session(conn, session).map(|(row, attr, _)| (row, attr))
}

pub(super) fn file_session(
    conn: &Connection,
    session: &crate::session::SessionId,
) -> Option<(
    i64,
    crate::scope::ScopeAttribution,
    crate::gateway::session_store::types::SessionMetadata,
)> {
    let path = Path::new(conn.path()?);
    if path.file_name() != Some(OsStr::new("sessions.db")) {
        return None;
    }
    let mut data = path.parent()?;
    if data.parent().and_then(Path::file_name) == Some(OsStr::new("restored-sessions")) {
        data = data.parent()?.parent()?;
    }
    file_metadata(data, session)
}

fn read(dir: &Dir, name: &str) -> Result<Vec<u8>> {
    let file = open_child(dir, OsStr::new(name), libc::O_RDONLY).map_err(storage)?;
    check_private(&file, false)?;
    let mut bytes = Vec::new();
    file.take(MAX_BINDING + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() as u64 > MAX_BINDING {
        return Err(locked());
    }
    Ok(bytes)
}

fn id(scope: &ScopeKey) -> Result<String> {
    Ok(digest(&serde_json::to_vec(scope)?))
}

impl Local {
    pub(super) fn open(root: &Path, create: bool) -> Result<Self> {
        let data = root.parent().ok_or_else(locked)?;
        if root != data.join(ROOT) {
            return Err(locked());
        }
        // Check ownership of the directory and walk every ancestor without following links.
        directory(data, false)?;
        let security = data.join("security.db");
        let path = match super::restore::selected_primary(root) {
            Ok(path) => path,
            Err(_) if !create && super::catchup::corrupt(&data.join("sessions.db")) => {
                data.join("sessions.db")
            }
            Err(_) => return Err(locked()),
        };
        let security_id = identity(&security, false)?;
        let primary = identity(&path, false)?;
        let mut conn = open_sqlite_readonly(&security).map_err(|_| locked())?;
        let tx = conn.transaction().map_err(|_| locked())?;
        let nonce = tx.query_row("SELECT authority_nonce FROM users WHERE user_id=?1 AND status='active' AND role IN ('admin','member')", [OWNER_USER_ID], |r| r.get(0)).map_err(|_| locked())?;
        let key = SecretsCrypto::new(
            read_current_token_readonly(&tx)
                .map_err(|_| locked())?
                .ok_or_else(locked)?,
        );
        if !key.is_usable() || identity(&security, false)? != security_id {
            return Err(locked());
        }
        directory(root, create)?;
        let authority = directory(&data.join(AUTHORITY), create)?;
        let device = Device {
            data: identity(data, true)?,
            security: security_id,
            primary,
            replica: identity(root, true)?,
            nonce,
        };
        Ok(Self {
            device,
            key,
            authority,
            path,
            data: data.to_owned(),
        })
    }

    // Only a generation absent from all three stores can be skipped by live
    // rescue. A missing witness or a pending invalidation still needs check().
    pub(super) fn unpublished(&self, scope: &ScopeKey) -> Result<bool> {
        let name = id(scope)?;
        let root = directory(&self.data.join(ROOT), false)?;
        for dir in [&root, &self.authority] {
            match dir.symlink_metadata(&name) {
                Ok(_) => return Ok(false),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(storage(e)),
            }
        }
        let conn = open_sqlite_readonly(&self.path).map_err(|_| locked())?;
        conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM session_recovery_bindings WHERE incarnation=?1 OR generation=?2)",
            [scope.incarnation.to_string(), name],
            |row| row.get(0),
        )
        .map_err(|_| locked())
    }

    fn binding(&self, name: &str) -> Result<(Binding, Vec<u8>)> {
        self.read_binding(name, name)
    }

    fn read_binding(&self, name: &str, file: &str) -> Result<(Binding, Vec<u8>)> {
        let bytes = read(&self.authority, file)?;
        let text = Protection::Encrypted(&self.key).decode(name, bytes.clone())?;
        let b: Binding = serde_json::from_str(&text)?;
        if b.version != 1
            || b.device != self.device
            || name != id(&b.scope)?
            || b.scope.owner != OWNER_USER_ID
            || b.scope.workspace != format!("personal:{OWNER_USER_ID}")
            || b.position.source != Source::Session
            || b.position.commit == 0
        {
            return Err(locked());
        }
        Ok((b, bytes))
    }

    fn write_binding(&self, binding: &Binding, file: &str) -> Result<Vec<u8>> {
        let name = id(&binding.scope)?;
        let bytes =
            Protection::Encrypted(&self.key).encode(&name, &serde_json::to_string(binding)?)?;
        if bytes.len() as u64 > MAX_BINDING {
            return Err(locked());
        }
        let authority = Generation::held(
            self.authority.try_clone().map_err(storage)?,
            Protection::Native,
        );
        let tmp = format!(".{name}.tmp");
        remove_if_present(&authority.dir, &tmp)?;
        authority.replace(file, &bytes, &tmp)?;
        Ok(bytes)
    }

    fn promote(&self, name: &str) -> Result<()> {
        self.authority
            .rename(format!(".{name}.initial"), &self.authority, name)
            .map_err(storage)?;
        sync(&self.authority)
    }

    // Only a primary writer may consume the one-shot registration file. A
    // missing established grant has no such file and must stay unavailable.
    fn resume_registration(&self, conn: &Connection, name: &str) -> Result<()> {
        if self.authority.try_exists(name).map_err(storage)? {
            return Ok(());
        }
        let (binding, _) = self.read_binding(name, &format!(".{name}.initial"))?;
        let scope = &binding.scope;
        let (position, closed) = head(conn, scope)?;
        if closed
            || binding.pending.is_some()
            || binding.position.visibility != position.visibility
            || binding.position.commit > position.commit
        {
            return Err(locked());
        }
        conn.query_row("SELECT 1 FROM session_recovery_bindings WHERE incarnation=?1 AND generation=?2 AND session_hash=?3",
            params![scope.incarnation.to_string(),name,digest(&serde_json::to_vec(&scope.session)?)], |_| Ok(())).map_err(|_|locked())?;
        let (_, dir) = lock_generation(&self.data.join(ROOT), scope, true)?;
        if self.authority.try_exists(name).map_err(storage)? {
            return Ok(());
        }
        let generation = Generation::held(dir, Protection::Encrypted(&self.key));
        generation.initialize_policy(&serde_json::to_string(name)?)?;
        self.promote(name)
    }

    fn save(&self, generation: &Generation<'_>, binding: &Binding) -> Result<()> {
        let bytes = self.write_binding(binding, &id(&binding.scope)?)?;
        if binding.pending.is_some() {
            checkpoint("denied");
        }
        remove_if_present(&generation.dir, ".visibility.tmp")?;
        generation.replace(WITNESS, digest(&bytes).as_bytes(), ".visibility.tmp")
    }

    pub(super) fn offline(root: &Path) -> Result<(Self, Vec<(ScopeKey, Position)>)> {
        if aleph_protocol::paths::data_dir()
            .ok_or_else(locked)?
            .join(ROOT)
            != root
        {
            return Err(locked());
        }
        let local = Self::open(root, false)?;
        let mut scopes = Vec::new();
        for entry in local.authority.entries().map_err(storage)? {
            let name = entry.map_err(storage)?.file_name();
            let Some(name) = name
                .to_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            else {
                continue;
            };
            let Ok((b, _)) = local.binding(name) else {
                continue;
            };
            if b.pending.is_none() {
                scopes.push((b.scope, b.position));
            }
        }
        Ok((local, scopes))
    }
}

fn remove_if_present(dir: &Dir, name: &str) -> Result<()> {
    match dir.remove_file(name) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(storage(e)),
    }
}

// The generation lock is already held. A stale grant, even in the same process,
// cannot authorize a read after a concurrent reset or principal change.
pub(super) fn check(
    root: &Path,
    scope: &ScopeKey,
    dir: &Dir,
    protection: Protection<'_>,
) -> Result<Option<u64>> {
    #[cfg(feature = "test-helpers")]
    if root.file_name() != Some(OsStr::new(ROOT)) {
        return Ok(None);
    }
    let local = Local::open(root, false)?;
    let name = id(scope)?;
    let (binding, bytes) = local.binding(&name)?;
    if binding.file_stamp.is_some_and(|stamp| {
        file_metadata(&local.data, &scope.session).is_none_or(|(row, attr, _)| {
            row != stamp
                || attr.owner_user_id != scope.owner
                || attr.scope.render() != scope.workspace
        })
    }) || binding.pending.is_some()
        || &binding.scope != scope
        || read(dir, WITNESS)? != digest(&bytes).as_bytes()
        || !matches!(protection, Protection::Encrypted(_))
    {
        return Err(locked());
    }
    protection.decode(&name, bytes)?;
    // A corrupt primary can be rescued using the matching independent copies.
    // A readable primary with a different incarnation or version always wins.
    let conn = open_sqlite_readonly(&local.path).map_err(|_| locked())?;
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => {
            let (pos, closed) = head(&conn, scope)?;
            let registered: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_recovery_bindings
                 WHERE incarnation=?1 AND generation=?2 AND session_hash=?3)",
                    [
                        scope.incarnation.to_string(),
                        name,
                        digest(&serde_json::to_vec(&scope.session)?),
                    ],
                    |r| r.get(0),
                )
                .map_err(|_| locked())?;
            if !registered
                || closed
                || pos.visibility != binding.position.visibility
                || pos.commit < binding.position.commit
            {
                return Err(locked());
            }
        }
        Err(e)
            if matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
            ) =>
        {
            ()
        }
        Err(_) => return Err(locked()),
    }
    Ok(Some(binding.position.visibility))
}

pub(super) fn head(conn: &Connection, scope: &ScopeKey) -> Result<(Position, bool)> {
    let (commit, visibility, closed) = conn
        .query_row(
            "SELECT b.commit_id,b.visibility,c.session_id IS NULL FROM session_continuity_scopes c
         JOIN session_continuity_batches b ON b.scope_cursor=c.cursor
         JOIN session_continuity_instance i ON i.singleton=1
         WHERE c.incarnation=?1 AND i.instance=?2 ORDER BY b.commit_id DESC LIMIT 1",
            [scope.incarnation.to_string(), scope.instance.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, bool>(2)?)),
        )
        .map_err(|_| locked())?;
    if !closed {
        verify_scope(conn, scope)?;
        let raw = serde_json::to_string(&scope.session)?;
        let current:u64 = conn.query_row(
            "SELECT COALESCE((SELECT generation FROM session_retire_generations WHERE session_id=?1),0)",
            [raw], |r|r.get(0),
        ).map_err(|_|locked())?;
        if current != visibility {
            return Err(locked());
        }
    }
    Ok((
        Position {
            source: Source::Session,
            commit,
            visibility,
        },
        closed,
    ))
}

// Metadata APIs can still see the old schema after another connection
// registers the first replica. Read the schema visible to this transaction.
fn has_recovery_bindings(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT MAX(type = 'table') FROM main.sqlite_schema
         WHERE name = 'session_recovery_bindings' COLLATE NOCASE",
        [],
        |row| match row.get::<_, Option<bool>>(0)? {
            None => Ok(false),
            Some(true) => Ok(true),
            Some(false) => Err(rusqlite::Error::InvalidQuery),
        },
    )
}

pub fn register_local(conn: &mut Connection, scope: &ScopeKey) -> Result<()> {
    let root = root_for(conn)?;
    // The retirement path treats a missing registration schema alongside
    // an authority directory as damage. Persist the schema before mkdir.
    if !has_recovery_bindings(conn).map_err(|_| locked())? {
        if root
            .with_file_name(AUTHORITY)
            .try_exists()
            .map_err(storage)?
        {
            return Err(locked());
        }
        conn.execute_batch("CREATE TABLE IF NOT EXISTS session_recovery_bindings(incarnation TEXT PRIMARY KEY, generation TEXT NOT NULL UNIQUE, session_hash TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS recovery_by_session ON session_recovery_bindings(session_hash)").map_err(|_|locked())?;
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| locked())?;
    let (position, closed) = head(&tx, scope)?;
    if closed
        || scope.owner != OWNER_USER_ID
        || scope.workspace != format!("personal:{OWNER_USER_ID}")
    {
        return Err(locked());
    }
    let local = Local::open(&root, true)?;
    let (name, dir) = lock_generation(&root, scope, true)?;
    if local.authority.try_exists(&name).map_err(storage)? {
        return Err(locked());
    }
    let generation = Generation::held(dir, Protection::Encrypted(&local.key));
    generation.initialize_policy(&serde_json::to_string(&name)?)?;
    let binding = Binding {
        version: 1,
        scope: scope.clone(),
        device: local.device.clone(),
        file_stamp: if !tx
            .table_exists(None, "sessions")
            .map_err(super::export::storage)?
        {
            Some(file_binding(&tx, &scope.session).ok_or_else(locked)?.0)
        } else {
            None
        },
        position,
        pending: None,
        pending_sources: None,
        rollback_sources: None,
        store_unused: false,
    };
    tx.execute(
        "INSERT INTO session_recovery_bindings VALUES (?1,?2,?3)",
        [
            scope.incarnation.to_string(),
            name.clone(),
            digest(&serde_json::to_vec(&scope.session)?),
        ],
    )
    .map_err(|_| locked())?;
    let bytes = local.write_binding(&binding, &format!(".{name}.initial"))?;
    checkpoint("register-before-commit");
    tx.commit().map_err(|_| locked())?;
    checkpoint("register-after-commit");
    local.promote(&name)?;
    generation.replace(WITNESS, digest(&bytes).as_bytes(), ".visibility.tmp")
}

pub(super) fn root_for(conn: &Connection) -> Result<PathBuf> {
    let path = Path::new(conn.path().ok_or_else(locked)?);
    if path.file_name() != Some(OsStr::new("sessions.db")) {
        return Err(locked());
    }
    let root = if let Some(parent) = path
        .parent()
        .and_then(Path::parent)
        .filter(|p| p.file_name() == Some(OsStr::new("restored-sessions")))
    {
        parent.with_file_name(ROOT)
    } else {
        path.with_file_name(ROOT)
    };
    if super::restore::selected_primary(&root)? != path {
        return Err(locked());
    }
    Ok(root)
}

pub struct Invalidation {
    local: Local,
    binding: Binding,
    dir: Dir,
}

impl Invalidation {
    fn acquire(root: &Path, scope: &ScopeKey) -> Result<Self> {
        let local = Local::open(root, false)?;
        let (name, dir) = lock_generation(root, scope, true)?;
        let (binding, _) = local.binding(&name)?;
        if &binding.scope != scope {
            return Err(locked());
        }
        Ok(Self {
            local,
            binding,
            dir,
        })
    }

    fn store_unused(&self) -> bool {
        // Check the authorized device's data directory before the edit and
        // again on recovery. A declined store or an I/O error proves nothing.
        crate::tools::result_store::global_tool_result_store_slot()
            .outcome()
            .is_none()
            && ["tool_sources", "tool_results"].iter().all(|name| {
                matches!(std::fs::symlink_metadata(self.local.data.join(name)),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound)
            })
    }

    fn clean_sources(&mut self, conn: &Connection) -> Result<()> {
        if let Some((from, to)) = self.binding.pending_sources.take() {
            let id = &self.binding.scope.session;
            // A reset detaches the display key. Its old journal still owns a
            // fixed prefix even when later incarnations have reused that key.
            let closed_through = conn
                .query_row(
                    "SELECT MAX(b.last_seq) FROM session_continuity_scopes c
                 JOIN session_continuity_batches b ON b.scope_cursor=c.cursor
                 WHERE c.incarnation=?1 AND c.session_id IS NULL GROUP BY c.cursor",
                    [self.binding.scope.incarnation.to_string()],
                    |row| row.get::<_, u64>(0),
                )
                .optional()
                .map_err(|_| locked())?;
            super::super::store::clean_retired_sources(
                conn,
                id,
                &serde_json::to_string(id)?,
                from,
                to,
                closed_through,
                self.binding.store_unused && self.store_unused(),
            )?;
        }
        Ok(())
    }

    fn generation(&self) -> Result<Generation<'_>> {
        Ok(Generation::held(
            self.dir.try_clone().map_err(storage)?,
            Protection::Encrypted(&self.local.key),
        ))
    }

    pub fn finish(self, committed: Position) -> Result<()> {
        let mut conn = open_sqlite_readonly(&self.local.path).map_err(|_| locked())?;
        let tx = conn.transaction().map_err(|_| locked())?;
        let (actual, closed) = head(&tx, &self.binding.scope)?;
        if committed != actual {
            return Err(locked());
        }
        self.complete(&tx, actual, closed)
    }

    fn check_pending(&self, actual: Position) -> Result<()> {
        let previous = self.binding.position;
        let next = self.binding.pending.ok_or_else(locked)?;
        if actual.commit < previous.commit
            || (actual.visibility != previous.visibility && actual.visibility != next)
        {
            return Err(locked());
        }
        Ok(())
    }

    fn complete(mut self, conn: &Connection, actual: Position, closed: bool) -> Result<()> {
        self.check_pending(actual)?;
        if closed || actual.visibility != self.binding.position.visibility {
            self.clean_sources(conn)?;
        } else if self.binding.rollback_sources.is_some() {
            self.binding.pending_sources = self.binding.rollback_sources;
            self.clean_sources(conn)?;
        }
        self.binding.pending_sources = None;
        self.binding.rollback_sources = None;
        self.binding.store_unused = false;
        let scope = &self.binding.scope;
        let name = id(scope)?;
        // Only this generation's derived files are owned here. A reference to a
        // shared artifact never conveys ownership of its underlying bytes.
        for entry in self.dir.entries().map_err(storage)? {
            let entry = entry.map_err(storage)?;
            if entry.file_name() != "protection.json" && entry.file_name() != WITNESS {
                self.dir.remove_file(entry.file_name()).map_err(storage)?;
            }
        }
        sync(&self.dir)?;
        checkpoint("clean");
        if closed {
            remove_if_present(&self.dir, WITNESS)?;
            remove_if_present(&self.dir, "protection.json")?;
            sync(&self.dir)?;
            remove_if_present(&self.local.authority, &name)?;
            sync(&self.local.authority)?;
            return Ok(());
        }
        // Reproject the surviving primary prefix. Each original commit remains
        // identifiable, but its contents are now proven at the new visibility.
        let mut cursor = Position {
            source: Source::Session,
            commit: 0,
            visibility: 0,
        };
        let mut manifest = Manifest::empty(scope);
        let generation = self.generation()?;
        while cursor.commit < actual.commit {
            let mut records = session_page(conn, scope, cursor, 128)?;
            cursor = records.last().ok_or_else(locked)?.at;
            for record in &mut records {
                record.at.visibility = actual.visibility;
            }
            manifest = generation.commit(manifest, &records, false)?;
        }
        if cursor != actual {
            return Err(locked());
        }
        checkpoint("rebuilt");
        self.binding.position = actual;
        self.binding.pending = None;
        self.local.save(&self.generation()?, &self.binding)?;
        checkpoint("released");
        Ok(())
    }
}

pub fn begin_invalidation(
    root: &Path,
    scope: &ScopeKey,
    next_visibility: u64,
) -> Result<Invalidation> {
    begin_edit(root, scope, next_visibility, None)
}

fn begin_edit(
    root: &Path,
    scope: &ScopeKey,
    next_visibility: u64,
    sources: Option<(u64, u64)>,
) -> Result<Invalidation> {
    let mut guard = Invalidation::acquire(root, scope)?;
    if guard.binding.position.visibility.checked_add(1) != Some(next_visibility)
        || guard.binding.pending.is_some()
    {
        return Err(locked());
    }
    guard.binding.pending = Some(next_visibility);
    guard.binding.pending_sources = sources;
    guard.binding.store_unused = guard.store_unused();
    guard.local.save(&guard.generation()?, &guard.binding)?;
    checkpoint("intent");
    Ok(guard)
}

/// Recover interrupted cleanup under a primary writer transaction. The old
/// version is allowed again only if the primary still proves that exact cut.
pub fn reconcile(conn: &mut Connection, scope: &ScopeKey) -> Result<()> {
    let root = root_for(conn)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| locked())?;
    let (actual, closed) = head(&tx, scope)?;
    let local = Local::open(&root, false)?;
    let name = id(scope)?;
    if closed
        && matches!(open_child(&local.authority,OsStr::new(&name),libc::O_RDONLY), Err(ref e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        return sync(&local.authority);
    }
    local.resume_registration(&tx, &name)?;
    let guard = Invalidation::acquire(&root, scope)?;
    if guard.binding.pending.is_some() {
        guard.complete(&tx, actual, closed)?;
    } else if closed
        || guard.binding.position.visibility != actual.visibility
        || guard.binding.position.commit > actual.commit
    {
        return Err(locked());
    } else {
        // A crash after publishing authorization but before the second stamp
        // must leave a repairable denial, never an implicit grant.
        let (_, bytes) = guard.local.binding(&name)?;
        if read(&guard.dir, WITNESS).ok().as_deref() != Some(digest(&bytes).as_bytes()) {
            guard.local.save(&guard.generation()?, &guard.binding)?;
        }
    }
    Ok(())
}

pub(crate) fn before(
    conn: &Connection,
    raw: &str,
    full_reset: bool,
    sources: Option<(u64, u64)>,
) -> Result<Vec<Invalidation>> {
    let mut guards = Vec::new();
    if !has_recovery_bindings(conn).map_err(|_| locked())? {
        // An existing authority directory with no registration schema is a
        // damaged installation. Never acknowledge a deletion through that gap.
        if let Ok(root) = root_for(conn) {
            if root
                .with_file_name(AUTHORITY)
                .try_exists()
                .map_err(storage)?
            {
                return Err(locked());
            }
        }
        return Ok(guards);
    }
    // A full reset detaches the original session_id. Retry unfinished cleanup
    // by its original generation even if that display key is already in use.
    let mut stmt = conn
        .prepare(
            "SELECT r.generation, c.cursor IS NULL OR c.session_id IS NOT NULL
             FROM session_recovery_bindings r
             LEFT JOIN session_continuity_scopes c USING(incarnation)
             WHERE r.session_hash=?1 AND (c.session_id IS NULL OR c.session_id<>?2)",
        )
        .map_err(|_| locked())?;
    let prior = stmt
        .query_map([digest(raw.as_bytes()).as_str(), raw], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })
        .map_err(|_| locked())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| locked())?;
    for (name, unlinked) in prior {
        let root = root_for(conn)?;
        let local = Local::open(&root, false)?;
        if unlinked {
            // Deny rescue even if the primary later becomes unreadable. An
            // orphaned registration cannot prove a deletion or be discarded.
            let (binding, _) = local.binding(&name)?;
            if serde_json::to_string(&binding.scope.session)? == raw && binding.pending.is_none() {
                begin_invalidation(
                    &root,
                    &binding.scope,
                    binding
                        .position
                        .visibility
                        .checked_add(1)
                        .ok_or_else(locked)?,
                )?;
            }
            return Err(locked());
        }
        match open_child(&local.authority, OsStr::new(&name), libc::O_RDONLY) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => sync(&local.authority)?,
            Err(e) => return Err(storage(e)),
            Ok(_) => {
                let (binding, _) = local.binding(&name)?;
                let (at, closed) = head(conn, &binding.scope)?;
                if !closed || serde_json::to_string(&binding.scope.session)? != raw {
                    return Err(locked());
                }
                let guard = Invalidation::acquire(&root, &binding.scope)?;
                if full_reset {
                    // The current generation may have crashed mid-call. Keep
                    // the older intent and registration intact through commit
                    // so a rollback or crash still denies access to its data.
                    guard.check_pending(at)?;
                    guards.push(guard);
                    continue;
                }
                guard.complete(conn, at, true)?;
            }
        }
        conn.execute(
            "DELETE FROM session_recovery_bindings WHERE generation=?1",
            [&name],
        )
        .map_err(|_| locked())?;
    }
    let Some(name) = conn
        .query_row(
            "SELECT r.generation FROM session_recovery_bindings r
         JOIN session_continuity_scopes c USING(incarnation) WHERE c.session_id=?1",
            [raw],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| locked())?
    else {
        // Check the independent entry by the exact T03 identity, never by
        // scanning or guessing from a replica supplied by the caller.
        let cursor = conn
            .query_row(
                "SELECT cursor FROM session_continuity_scopes WHERE session_id=?1",
                [raw],
                |r| r.get::<_, u64>(0),
            )
            .optional()
            .map_err(|_| locked())?;
        if let Some(cursor) = cursor {
            let page = super::page(conn, cursor.checked_sub(1), 1).map_err(|_| locked())?;
            if let Some((current, scope, _)) = page.first() {
                if *current == cursor {
                    let path = root_for(conn)?.with_file_name(AUTHORITY);
                    let name = id(scope)?;
                    if path.join(&name).try_exists().map_err(storage)? {
                        return Err(locked());
                    }
                    // The writer transaction excludes concurrent registration.
                    // A rolled-back first registration has no published grant.
                    if path.try_exists().map_err(storage)? {
                        let authority = directory(&path, false)?;
                        for file in [format!(".{name}.initial"), format!(".{name}.tmp")] {
                            if authority.try_exists(&file).map_err(storage)? {
                                authority.remove_file(file).map_err(storage)?;
                                sync(&authority)?;
                            }
                        }
                    }
                }
            }
        }
        return Ok(guards);
    };
    let root = root_for(conn)?;
    let local = Local::open(&root, false)?;
    local.resume_registration(conn, &name)?;
    let (binding, _) = local.binding(&name)?;
    let scope = &binding.scope;
    let (at, closed) = head(conn, scope)?;
    if closed || serde_json::to_string(&scope.session)? != raw {
        return Err(locked());
    }
    if binding.pending.is_some() {
        let mut guard = Invalidation::acquire(&root, scope)?;
        if full_reset {
            // Keep the generation denied under the same lock. An oversized
            // partial rebuild must not block removal of the entire generation.
            guard.check_pending(at)?;
            if at.visibility != guard.binding.position.visibility {
                guard.binding.rollback_sources = guard.binding.pending_sources;
            }
            guard.binding.store_unused &= guard.store_unused();
            guard.binding.position = at;
            guard.binding.pending_sources = sources;
            guard.binding.pending = Some(at.visibility.checked_add(1).ok_or_else(locked)?);
            guard.local.save(&guard.generation()?, &guard.binding)?;
            checkpoint("intent");
            guards.push(guard);
            return Ok(guards);
        }
        guard.complete(conn, at, false)?;
    }
    guards.push(begin_edit(
        &root,
        scope,
        at.visibility.checked_add(1).ok_or_else(locked)?,
        sources,
    )?);
    Ok(guards)
}

pub(crate) fn after(conn: &Connection, guards: Vec<Invalidation>) -> Result<()> {
    if !guards.is_empty() {
        checkpoint("commit");
    }
    for mut guard in guards {
        guard
            .clean_sources(conn)
            .and_then(|()| head(conn, &guard.binding.scope))
            .and_then(|(committed, _)| guard.finish(committed))
            .map_err(|err| SessionError::RetirementCommitted(err.to_string()))?;
    }
    Ok(())
}

fn checkpoint(_stage: &str) {
    #[cfg(feature = "test-helpers")]
    if std::env::var("ALEPH_TEST_INVALIDATION_CUT").as_deref() == Ok(_stage) {
        println!("INVALIDATION {}", _stage);
        loop {
            std::thread::park();
        }
    }
}

// Registration is a primary transaction. Never replace a missing grant using
// just a display key, or carry one across a device/principal change.
pub(super) fn prepare(conn: &mut Connection, root: &Path, scope: &ScopeKey) -> Result<()> {
    if root_for(conn)? != root {
        return Err(locked());
    }
    let registered = has_recovery_bindings(conn).map_err(super::export::storage)? &&
        conn.query_row("SELECT EXISTS(SELECT 1 FROM session_recovery_bindings WHERE incarnation=?1 AND generation=?2 AND session_hash=?3)",
            [scope.incarnation.to_string(), id(scope)?, digest(&serde_json::to_vec(&scope.session)?)], |r| r.get::<_,bool>(0)).map_err(super::export::storage)?;
    if !registered {
        if root
            .with_file_name(AUTHORITY)
            .join(id(scope)?)
            .try_exists()
            .map_err(super::export::storage)?
        {
            return Err(locked());
        }
        return register_local(conn, scope);
    }
    reconcile(conn, scope)
}

pub(super) fn pending(root: &Path) -> Result<Vec<ScopeKey>> {
    if !root
        .with_file_name(AUTHORITY)
        .try_exists()
        .map_err(super::export::storage)?
    {
        return Ok(Vec::new());
    }
    let local = Local::open(root, false)?;
    let mut scopes = Vec::new();
    for entry in local.authority.entries().map_err(super::export::storage)? {
        let name = entry.map_err(super::export::storage)?.file_name();
        let Some(name) = name
            .to_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        if let Ok((binding, _)) = local.binding(name) {
            if binding.pending.is_some() {
                scopes.push(binding.scope);
            }
        }
    }
    Ok(scopes)
}

// Only T09's durable pointer, the fenced source, and matching registrations
// in both files may authorize moving the primary inode in the local witness.
pub(super) fn rebind_selected(root: &Path) -> Result<()> {
    let original = root.with_file_name("sessions.db");
    let selected = super::restore::selected_primary(root)?;
    if selected == original {
        return Ok(());
    }
    let local = Local::open(root, false)?;
    let old = open_sqlite_readonly(&original).map_err(super::export::storage)?;
    let mut current =
        crate::utils::sqlite_open::open_sqlite_safe(&selected).map_err(super::export::storage)?;
    let tx = current
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(super::export::storage)?;
    let mut prior = Local::open(root, false)?;
    prior.device.primary = identity(&original, false)?;
    let mut stmt = tx
        .prepare(
            "SELECT r.generation FROM session_recovery_bindings r
            JOIN session_continuity_scopes c USING(incarnation) WHERE c.session_id IS NOT NULL",
        )
        .map_err(super::export::storage)?;
    for name in stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(super::export::storage)?
    {
        let name = name.map_err(super::export::storage)?;
        // A first registration on the selected primary can be interrupted
        // before its grant is published. Only the current device can resume it.
        local.resume_registration(&tx, &name)?;
        // A previously rebound generation may have an outstanding retirement.
        // Its pending intent must reach normal reconciliation on this boot.
        if let Ok((binding, _)) = local.binding(&name) {
            let (actual, closed) = head(&tx, &binding.scope)?;
            if closed
                || actual.commit < binding.position.commit
                || (binding.pending.is_none() && actual.visibility != binding.position.visibility)
            {
                return Err(locked());
            }
            continue;
        }
        let (binding, bytes) = prior.binding(&name)?;
        let scope = &binding.scope;
        let (_, dir) = lock_generation(root, scope, true)?;
        if read(&dir, WITNESS)? != digest(&bytes).as_bytes() {
            return Err(locked());
        }
        let (actual, closed) = head(&tx, scope)?;
        if closed
            || binding.position.visibility != actual.visibility
            || binding.position.commit > actual.commit
        {
            return Err(locked());
        }
        if binding.pending.is_some() || head(&old, scope)? != (actual, false) {
            return Err(locked());
        }
        for db in [&old, &*tx] {
            db.query_row("SELECT 1 FROM session_recovery_bindings WHERE incarnation=?1 AND generation=?2 AND session_hash=?3",[scope.incarnation.to_string(),name.clone(),digest(&serde_json::to_vec(&scope.session)?)],|_|Ok(())).map_err(super::export::storage)?;
        }
        let generation = Generation::held(dir, Protection::Encrypted(&local.key));
        local.save(
            &generation,
            &Binding {
                device: local.device.clone(),
                ..binding
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::has_recovery_bindings;
    use rusqlite::Connection;

    #[test]
    fn recovery_bindings_use_only_main_schema() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(!has_recovery_bindings(&conn).unwrap());
        conn.execute_batch(
            "ATTACH ':memory:' AS extra;
             CREATE TABLE extra.session_recovery_bindings(id);",
        )
        .unwrap();
        assert!(!has_recovery_bindings(&conn).unwrap());
        conn.execute_batch("CREATE TEMP TABLE session_recovery_bindings(id);")
            .unwrap();
        assert!(!has_recovery_bindings(&conn).unwrap());
        conn.execute_batch("CREATE TABLE main.Session_Recovery_Bindings(id);")
            .unwrap();
        assert!(has_recovery_bindings(&conn).unwrap());
    }

    #[test]
    fn recovery_bindings_reject_other_object_types() {
        for ddl in [
            "CREATE VIEW session_recovery_bindings AS SELECT 1",
            "CREATE INDEX session_recovery_bindings ON events(id)",
            "CREATE TRIGGER session_recovery_bindings AFTER INSERT ON events BEGIN SELECT 1; END",
        ] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch("CREATE TABLE events(id)").unwrap();
            conn.execute_batch(ddl).unwrap();
            assert!(has_recovery_bindings(&conn).is_err(), "{ddl}");
        }
    }
}
