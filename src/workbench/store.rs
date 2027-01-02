pub(crate) mod answer;
pub(crate) mod application;
mod design_review;
pub(crate) mod evidence;
mod selection;
use super::{
    office, playback::TradeRequest, Access, Action, CatalogAccess, Commit, WorkbenchError,
};
use crate::utils::sqlite_open::open_sqlite_safe;
use aleph_protocol::workbench::{
    catalog::{Reference, SourceKind, Surface},
    Body, Document, Edit, ExportReceipt, Receipt, ResourceKey, ResourceKind, Revision,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

type Result<T> = std::result::Result<T, WorkbenchError>;
const MAX_BYTES: usize = 8 * 1024 * 1024;

impl CatalogAccess {
    fn check(self, document: &Document) -> Result<()> {
        match &document.body {
            Body::Surface(surface) if self.allows(surface.catalog_version) => Ok(()),
            _ => Err(WorkbenchError::Denied),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SourceAccess {
    pub sheets: bool,
    pub documents: bool,
    pub trade: bool,
}

impl SourceAccess {
    fn key(self, reference: &Reference) -> Result<ResourceKey> {
        let key = reference.key.resource().ok_or(WorkbenchError::Denied)?;
        let allowed = match key.kind {
            ResourceKind::Sheet => self.sheets,
            ResourceKind::Document => self.documents,
            ResourceKind::Simulation => self.trade,
            _ => false,
        };
        allowed.then_some(key).ok_or(WorkbenchError::Denied)
    }

    fn catalog_sources(
        self,
        db: &Connection,
        surface: &mut Surface,
        access: &Access,
        proof: Option<&evidence::Snapshot>,
        mut visit: impl FnMut(&Reference, &Document) -> Result<()>,
    ) -> Result<Vec<Value>> {
        let mut sources = Vec::new();
        for reference in &mut surface.references {
            if reference.key.kind == SourceKind::Evidence {
                let proof = proof.ok_or(WorkbenchError::Denied)?;
                reference.available = Some(proof.available(reference));
                sources.push(proof.view(reference)?);
                continue;
            }
            // Reads retain the availability decision from get. Write candidates have no flags.
            if !reference.available.unwrap_or(proof.is_some()) {
                continue;
            }
            let key = self.key(reference)?;
            let mut source = match load_reference(db, access, key, reference.revision) {
                Ok(doc) => doc,
                Err(WorkbenchError::NotFound | WorkbenchError::Invalid) => {
                    reference.available = Some(false);
                    continue;
                }
                Err(error) => return Err(error),
            };
            reference.available = Some(true);
            apply_market_visibility(&mut source);
            visit(reference, &source)?;
            sources.push(super::composition::source_preview(reference, source)?);
        }
        Ok(sources)
    }
}

pub struct Store {
    pub(super) db: Connection,
    // Only internal recovery may return the raw bytes of an unsupported surface.
    catalog: Option<CatalogAccess>,
    evidence: Option<evidence::Snapshot>,
    source_access: SourceAccess,
}

#[derive(serde::Serialize)]
enum Mutation {
    Create(Document),
    Import(Document, String),
    AnswerSheet(Document, answer::AnswerOrigin),
    Edit(Edit),
    Trade(TradeRequest),
}

impl Access {
    fn scope(&self, action: Action) -> Result<String> {
        if !self.actions.contains(&action)
            || self.subject.trim().is_empty()
            || self.session.trim().is_empty()
            || self.project.as_ref().is_some_and(|p| p.trim().is_empty())
        {
            return Err(WorkbenchError::Denied);
        }
        // Preserve the distinction between no project and every named project.
        Ok(serde_json::to_string(&(&self.subject, &self.project))?)
    }

    pub(super) fn authorize(&self, action: Action, key: &ResourceKey) -> Result<String> {
        let scope = self.scope(action)?;
        if self.session != key.session {
            return Err(WorkbenchError::Denied);
        }
        if !matches!(
            key.kind,
            ResourceKind::Sheet
                | ResourceKind::Document
                | ResourceKind::Simulation
                | ResourceKind::Surface
        ) || key.id.trim().is_empty()
        {
            return Err(WorkbenchError::Invalid);
        }
        Ok(scope)
    }
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = open_sqlite_safe(path.as_ref())?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS pending_deletions(
            session TEXT PRIMARY KEY, deleted INTEGER NOT NULL, instance TEXT);
            CREATE TABLE IF NOT EXISTS design_drafts(
            session TEXT NOT NULL, scope TEXT NOT NULL, instance TEXT NOT NULL, canvas TEXT NOT NULL,
            PRIMARY KEY(session,scope,instance,canvas));
            CREATE TABLE IF NOT EXISTS design_reviews(
            session TEXT NOT NULL, scope TEXT NOT NULL, instance TEXT NOT NULL,
            review_id TEXT NOT NULL, revision INTEGER NOT NULL, snapshot TEXT NOT NULL,
            request TEXT NOT NULL, fingerprint BLOB NOT NULL,
            PRIMARY KEY(session,scope,instance,review_id,revision),
            UNIQUE(session,scope,instance,request));
            CREATE TABLE IF NOT EXISTS application_versions(
            session TEXT NOT NULL, scope TEXT NOT NULL, instance TEXT NOT NULL,
            app_id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision > 0),
            version TEXT NOT NULL, request TEXT NOT NULL, fingerprint BLOB NOT NULL,
            PRIMARY KEY(session,scope,instance,app_id,revision),
            UNIQUE(session,scope,instance,request));
            CREATE TABLE IF NOT EXISTS documents(
            session TEXT NOT NULL, scope TEXT NOT NULL, resource TEXT NOT NULL,
            document TEXT NOT NULL, PRIMARY KEY(session,scope,resource));
            CREATE TABLE IF NOT EXISTS evidence_origins(
                session TEXT NOT NULL, scope TEXT NOT NULL, resource TEXT NOT NULL, binding TEXT NOT NULL,
                PRIMARY KEY(session,scope,resource),
                FOREIGN KEY(session,scope,resource) REFERENCES documents(session,scope,resource) ON DELETE CASCADE);
            CREATE TABLE IF NOT EXISTS answer_sheet_origins(
                session TEXT NOT NULL, scope TEXT NOT NULL, resource TEXT NOT NULL,
                instance TEXT NOT NULL, assistant_seq TEXT NOT NULL, run_id TEXT NOT NULL,
                block_id TEXT NOT NULL, revision INTEGER NOT NULL, series TEXT NOT NULL,
                input_id TEXT, multiplier INTEGER, CHECK((input_id IS NULL) = (multiplier IS NULL)),
                PRIMARY KEY(session,scope,resource),
                FOREIGN KEY(session,scope,resource) REFERENCES documents(session,scope,resource) ON DELETE CASCADE);
            CREATE INDEX IF NOT EXISTS answer_sheet_message ON answer_sheet_origins(
                session,scope,instance,assistant_seq);
            CREATE TABLE IF NOT EXISTS office_exports(
            session TEXT NOT NULL, scope TEXT NOT NULL, request TEXT NOT NULL,
            receipt TEXT NOT NULL, pending BLOB, digest BLOB NOT NULL,
            PRIMARY KEY(session,scope,request));
            CREATE INDEX IF NOT EXISTS office_export_artifacts ON office_exports(
                session,scope,json_extract(receipt,'$.artifact_id')) WHERE pending IS NULL;
            CREATE TABLE IF NOT EXISTS office_source_instances(
                session TEXT NOT NULL, artifact TEXT NOT NULL, instance TEXT NOT NULL,
                PRIMARY KEY(session,artifact));
            CREATE TABLE IF NOT EXISTS receipts(
            session TEXT NOT NULL, scope TEXT NOT NULL, resource TEXT NOT NULL,
            request TEXT NOT NULL, created INTEGER NOT NULL, fingerprint BLOB NOT NULL, receipt TEXT NOT NULL,
            PRIMARY KEY(session,scope,resource,request),
            FOREIGN KEY(session,scope,resource) REFERENCES documents(session,scope,resource) ON DELETE CASCADE);")?;
        // Avoid a write lock on ordinary opens. A concurrent opener may finish the
        // upgrade while we wait for IMMEDIATE, so inspect the schema again inside.
        let hints_ready = |db: &Connection| -> rusqlite::Result<bool> {
            db.query_row(
                "SELECT count(*)=2 FROM sqlite_schema WHERE type='trigger'
                 AND tbl_name='application_versions' AND name IN
                 ('clear_inserted_application_hint','invalidate_application_source_hint_v1')",
                [],
                |row| row.get(0),
            )
        };
        if !hints_ready(&db)? {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !hints_ready(&tx)? {
                if !tx.column_exists(None, "application_versions", "source_hint_v1")? {
                    tx.execute(
                        "ALTER TABLE application_versions ADD COLUMN source_hint_v1 BLOB",
                        [],
                    )?;
                }
                // Replace the original catch-all UPDATE trigger. Only a separate hint-only
                // update may attach a hint after a validated insert in the same transaction.
                tx.execute_batch(
                    "DROP TRIGGER IF EXISTS invalidate_application_source_hint_v1;
                     CREATE TRIGGER invalidate_application_source_hint_v1
                     AFTER UPDATE OF session,scope,instance,app_id,revision,version ON application_versions
                     WHEN NEW.source_hint_v1 IS NOT NULL BEGIN
                       UPDATE application_versions SET source_hint_v1=NULL WHERE rowid=NEW.rowid;
                     END;
                     CREATE TRIGGER IF NOT EXISTS clear_inserted_application_hint
                     AFTER INSERT ON application_versions WHEN NEW.source_hint_v1 IS NOT NULL BEGIN
                       UPDATE application_versions SET source_hint_v1=NULL WHERE rowid=NEW.rowid;
                     END;",
                )?;
            }
            tx.commit()?;
        }
        // Pre-instance intents cannot be attributed to a live session safely.
        if !db.column_exists(None, "pending_deletions", "instance")? {
            db.execute("ALTER TABLE pending_deletions ADD COLUMN instance TEXT", [])?;
        }
        Ok(Self {
            db,
            catalog: None,
            evidence: None,
            source_access: SourceAccess {
                sheets: true,
                documents: true,
                trade: true,
            },
        })
    }

    pub(crate) fn with_catalog_access(mut self, catalog: CatalogAccess) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub(crate) fn with_source_access(mut self, access: SourceAccess) -> Self {
        self.source_access = access;
        self
    }

    pub(crate) fn source_key(&self, reference: &Reference) -> Result<ResourceKey> {
        self.source_access.key(reference)
    }

    pub(crate) fn catalog_sources(
        &self,
        surface: &mut Surface,
        access: &Access,
        visit: impl FnMut(&Reference, &Document) -> Result<()>,
    ) -> Result<Vec<Value>> {
        self.source_access
            .catalog_sources(&self.db, surface, access, self.evidence.as_ref(), visit)
    }

    pub fn create(
        &mut self,
        access: &Access,
        document: Document,
        request_id: &str,
    ) -> Result<Receipt> {
        self.create_commit(access, document, request_id)
            .map(Commit::receipt)
    }

    pub fn create_commit(
        &mut self,
        access: &Access,
        document: Document,
        request_id: &str,
    ) -> Result<Commit> {
        self.create_commit_checked(access, document, request_id, || Ok(()))
    }

    pub(super) fn create_commit_checked<G>(
        &mut self,
        access: &Access,
        document: Document,
        request_id: &str,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Commit> {
        self.commit(access, request_id, Mutation::Create(document), current)
    }

    pub(super) fn import<G>(
        &mut self,
        access: &Access,
        document: Document,
        request: &str,
        source: String,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Commit> {
        self.commit(access, request, Mutation::Import(document, source), current)
    }

    // A session key can be reused after deletion. Record the incarnation of
    // existing files before metadata disappears, even for sessions without drafts.
    pub(crate) fn bind_sources(
        &mut self,
        session: &str,
        instance: &str,
        ids: &[String],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in ids {
            tx.execute("INSERT OR IGNORE INTO office_source_instances(session,artifact,instance) VALUES(?,?,?)",params![session,id,instance])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn check_source(&self, session: &str, instance: &str, id: &str) -> Result<()> {
        let stale:bool=self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM office_source_instances WHERE session=? AND artifact=? AND instance<>?)",
            params![session,id,instance],|r|r.get(0))?;
        if stale {
            return Err(WorkbenchError::Denied);
        }
        Ok(())
    }

    pub(crate) fn exports(&self, access: &Access, live: &[String]) -> Result<Vec<ExportReceipt>> {
        let scope = access.scope(Action::Read)?;
        let mut stmt = self.db.prepare(
            "SELECT receipt FROM office_exports WHERE session=? AND scope=?
             AND pending IS NULL AND json_extract(receipt,'$.artifact_id') IN
                 (SELECT value FROM json_each(?)) ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map(
            params![access.session, scope, serde_json::to_string(live)?],
            |row| row.get::<_, String>(0),
        )?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub(super) fn export<G>(
        &mut self,
        access: &Access,
        mut receipt: ExportReceipt,
        current: impl Fn() -> Result<G>,
        publish: impl FnOnce(&ExportReceipt, Option<&[u8]>, &[u8]) -> Result<()>,
    ) -> Result<ExportReceipt> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _authority = current()?;
        let scope = access.authorize(Action::Copy, &receipt.key)?;
        access.authorize(Action::Read, &receipt.key)?;
        if receipt.request_id.trim().is_empty() || receipt.request_id.len() > MAX_BYTES {
            return Err(WorkbenchError::Invalid);
        }
        let resource = serde_json::to_string(&receipt.key)?;
        let doc = load(&tx, &scope, &receipt.key, &resource)?.ok_or(WorkbenchError::NotFound)?;
        let prior = tx
            .query_row(
                "SELECT receipt,pending,digest FROM office_exports
             WHERE session=? AND scope=? AND request=?",
                params![access.session, scope, receipt.request_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .optional()?;
        let (bytes, digest) = if let Some((encoded, bytes, digest)) = prior {
            let prior: ExportReceipt = serde_json::from_str(&encoded)?;
            receipt.artifact_id = prior.artifact_id.clone();
            if prior != receipt {
                return Err(WorkbenchError::RequestMismatch);
            }
            (bytes, digest)
        } else {
            let (_, bytes) = super::formats::snapshot(&doc, receipt.revision, receipt.format)?;
            let digest = Sha256::digest(&bytes).to_vec();
            receipt.artifact_id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO office_exports(session,scope,request,receipt,pending,digest)
                 VALUES(?,?,?,?,?,?)",
                params![
                    access.session,
                    scope,
                    receipt.request_id,
                    serde_json::to_string(&receipt)?,
                    bytes,
                    digest
                ],
            )?;
            (Some(bytes), digest)
        };
        // Persist the ID and immutable bytes before the separate artifact store can commit.
        tx.commit()?;
        drop(_authority);
        publish(&receipt, bytes.as_deref(), &digest)?;
        let _authority = current()?;
        if bytes.is_some() {
            self.db.execute(
                "UPDATE office_exports SET pending=NULL WHERE session=? AND scope=? AND request=?",
                params![access.session, scope, receipt.request_id],
            )?;
        }
        Ok(receipt)
    }

    pub fn apply(&mut self, access: &Access, edit: Edit) -> Result<Receipt> {
        self.apply_commit(access, edit).map(Commit::receipt)
    }

    pub fn apply_commit(&mut self, access: &Access, edit: Edit) -> Result<Commit> {
        self.apply_commit_checked(access, edit, || Ok(()))
    }

    pub(super) fn apply_commit_checked<G>(
        &mut self,
        access: &Access,
        edit: Edit,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Commit> {
        self.commit(
            access,
            &edit.request_id.clone(),
            Mutation::Edit(edit),
            current,
        )
    }

    pub(crate) fn trade<G>(
        &mut self,
        access: &Access,
        request: TradeRequest,
        has_viewer: impl FnOnce() -> bool,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<(Commit, Option<u64>)> {
        let id = request.request_id.clone();
        self.commit_checked(access, &id, Mutation::Trade(request), has_viewer, current)
    }

    fn commit<G>(
        &mut self,
        access: &Access,
        request: &str,
        mutation: Mutation,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Commit> {
        self.commit_checked(access, request, mutation, || false, current)
            .map(|(commit, _)| commit)
    }

    fn commit_checked<G>(
        &mut self,
        access: &Access,
        request: &str,
        mutation: Mutation,
        has_viewer: impl FnOnce() -> bool,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<(Commit, Option<u64>)> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // SQLite can wait for another writer. Acquire live authority only after that wait,
        // and retain it through both receipt lookup and commit.
        let _authority = current()?;
        let (key, action) = match &mutation {
            Mutation::Create(doc) | Mutation::Import(doc, _) => (&doc.key, Action::Create),
            Mutation::AnswerSheet(doc, _) => {
                access.authorize(Action::Read, &doc.key)?;
                access.authorize(Action::Copy, &doc.key)?;
                if tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pending_deletions WHERE session=?)",
                    [&access.session],
                    |row| row.get::<_, bool>(0),
                )? {
                    return Err(WorkbenchError::Denied);
                }
                (&doc.key, Action::Create)
            }
            Mutation::Edit(edit) => (&edit.key, Action::Edit),
            Mutation::Trade(req) => (&req.key, req.action()),
        };
        let scope = access.authorize(action, key)?;
        let trade = matches!(&mutation, Mutation::Trade(_));
        if trade != (key.kind == ResourceKind::Simulation) {
            return Err(WorkbenchError::Invalid);
        }

        if request.trim().is_empty() {
            return Err(WorkbenchError::Invalid);
        }
        let resource = serde_json::to_string(key)?;
        let catalog = self.catalog.filter(|_| key.kind == ResourceKind::Surface);
        // Check the persisted version before replay, conflict details or source resolution.
        let surface = if key.kind == ResourceKind::Surface {
            if let (Some(versions), Mutation::Create(doc)) = (catalog, &mutation) {
                versions.check(doc)?;
            }
            let stored = load(&tx, &scope, key, &resource)?;
            if let (Some(versions), Some(doc)) = (catalog, &stored) {
                versions.check(doc)?;
            }
            stored
        } else {
            None
        };
        if let Some(Document {
            body: Body::Surface(surface),
            ..
        }) = &surface
        {
            evidence::check(
                self.evidence.as_ref(),
                surface,
                Some(&tx),
                &scope,
                key,
                true,
            )?;
        }
        let payload = serde_json::to_vec(&mutation)?;
        let fingerprint = Sha256::digest(&payload);
        if let Some((prior, receipt)) = lookup(&tx, &scope, key, &resource, request)? {
            if catalog.is_some() && surface.is_none() {
                return Err(WorkbenchError::Denied);
            }
            if prior != fingerprint.as_slice() {
                return Err(WorkbenchError::RequestMismatch);
            }
            return Ok((Commit::Replay(receipt), None));
        }
        if payload.len() > MAX_BYTES || request.len() > MAX_BYTES {
            return Err(WorkbenchError::TooLarge);
        }
        let current = if key.kind == ResourceKind::Surface {
            surface
        } else {
            load(&tx, &scope, key, &resource)?
        };
        let origin = match &mutation {
            Mutation::AnswerSheet(_, source) => Some(source.clone()),
            _ => None,
        };
        let (mut doc, ops) = match mutation {
            Mutation::Trade(req) => (req.apply(current, has_viewer)?, Vec::new()),
            Mutation::Create(doc) | Mutation::Import(doc, _) | Mutation::AnswerSheet(doc, _) => {
                if doc.revision != Revision(0) {
                    return Err(WorkbenchError::Invalid);
                }
                if let Some(old) = current {
                    return Err(WorkbenchError::Conflict {
                        current: old.revision,
                    });
                }
                (doc, Vec::new())
            }
            Mutation::Edit(edit) => {
                let doc = current.ok_or(WorkbenchError::NotFound)?;
                if doc.revision != edit.base_revision {
                    return Err(WorkbenchError::Conflict {
                        current: doc.revision,
                    });
                }
                if edit.ops.is_empty() {
                    return Err(WorkbenchError::Invalid);
                }
                (doc, edit.ops)
            }
        };
        match (&doc.key.kind, &mut doc.body) {
            (ResourceKind::Surface, Body::Surface(surface)) => {
                super::catalog::apply(surface, ops, |reference| {
                    if reference.key.kind
                        == aleph_protocol::workbench::catalog::SourceKind::Evidence
                    {
                        return self
                            .evidence
                            .as_ref()
                            .filter(|proof| proof.available(reference))
                            .map(|_| ())
                            .ok_or(WorkbenchError::Denied);
                    }
                    load_reference(
                        &tx,
                        access,
                        self.source_access.key(reference)?,
                        reference.revision,
                    )
                    .map(|_| ())
                })?;
                evidence::check(
                    self.evidence.as_ref(),
                    surface,
                    None,
                    &scope,
                    &doc.key,
                    true,
                )?;
            }
            (ResourceKind::Simulation, Body::Simulation(_)) if trade => {}
            (ResourceKind::Sheet, Body::Sheet(grid)) => office::apply(grid, ops)?,
            (ResourceKind::Document, Body::Document(blocks)) => {
                office::apply_blocks(blocks, ops, |source, revision| {
                    if source.kind != ResourceKind::Sheet {
                        return Err(WorkbenchError::Invalid);
                    }
                    access.authorize(Action::Read, source)?;
                    let source_scope = access.authorize(Action::Copy, source)?;
                    let doc = load(&tx, &source_scope, source, &serde_json::to_string(source)?)?
                        .ok_or(WorkbenchError::NotFound)?;
                    if doc.revision != revision {
                        return Err(WorkbenchError::Invalid);
                    }
                    let Body::Sheet(grid) = doc.body else {
                        return Err(WorkbenchError::Invalid);
                    };
                    office::copy_grid(&grid)
                })?;
            }
            _ => return Err(WorkbenchError::Invalid),
        }
        doc.revision = Revision(
            doc.revision
                .0
                .checked_add(1)
                .ok_or(WorkbenchError::Overflow)?,
        );
        let next = match &doc.body {
            Body::Simulation(sim) if sim.cursor < sim.bars.len() as u64 => Some(sim.cursor),
            _ => None,
        };
        let encoded = serde_json::to_string(&doc)?;
        if encoded.len() > MAX_BYTES {
            return Err(WorkbenchError::TooLarge);
        }
        if matches!(doc.body, Body::Sheet(_) | Body::Document(_)) {
            // Reserve space for the RPC envelope, Panel request UUID and session UUID.
            // office::apply permits excess rows only on pre-existing literal sheets.
            let grouped;
            let wire = if matches!(&doc.body, Body::Sheet(grid) if grid.rows.len() > aleph_client::local_ipc::MAX_JSON_CONTAINER_ITEMS)
            {
                let mut value = serde_json::to_value(&doc)?;
                super::group_legacy_rows(&mut value);
                grouped = serde_json::to_string(&value)?;
                &grouped
            } else {
                &encoded
            };
            if wire.len() + 256 > aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
                || aleph_client::local_ipc::parse_payload(wire).is_err()
            {
                return Err(WorkbenchError::TooLarge);
            }
        }
        // The persisted bytes above must never contain the projected availability flags.
        if let (Some(proof), Body::Surface(surface)) = (&self.evidence, &mut doc.body) {
            let sources =
                self.source_access
                    .catalog_sources(&tx, surface, access, Some(proof), |_, _| Ok(()))?;
            let editor =
                super::composition::surface_editor(&doc, proof.instance(), access, sources);
            // Reserve a normal Panel UUID. The handler checks the actual read ID separately.
            let mut response =
                serde_json::json!({"jsonrpc":"2.0","id":uuid::Uuid::nil().to_string()});
            response["result"] = editor;
            super::composition::check_wire_budget(&response)?;
        }
        let receipt = Receipt {
            key: doc.key,
            request_id: request.into(),
            revision: doc.revision,
        };
        tx.execute(
            "INSERT INTO documents(session,scope,resource,document) VALUES (?,?,?,?)
                    ON CONFLICT(session,scope,resource) DO UPDATE SET document=excluded.document",
            params![access.session, scope, resource, encoded],
        )?;
        tx.execute(
            "INSERT INTO receipts(session,scope,resource,request,created,fingerprint,receipt)
             VALUES (?,?,?,?,?,?,?)",
            params![
                access.session,
                scope,
                resource,
                request,
                action == Action::Create,
                fingerprint.as_slice(),
                serde_json::to_string(&receipt)?
            ],
        )?;
        if let Some(proof) = &self.evidence {
            if action == Action::Create {
                proof.insert(&tx, &access.session, &scope, &resource)?;
            }
        }
        if let Some(origin) = origin {
            origin.insert(&tx, &access.session, &scope, &resource)?;
        }
        tx.commit()?;
        let catalog_version = match doc.body {
            Body::Surface(surface) => Some(surface.catalog_version),
            _ => None,
        };
        Ok((
            Commit::Written(super::Written {
                receipt,
                catalog_version,
            }),
            next,
        ))
    }

    pub fn get(&self, access: &Access, key: &ResourceKey) -> Result<Document> {
        Ok(self.get_with_market_status(access, key)?.0)
    }

    pub(crate) fn get_with_market_status(
        &self,
        access: &Access,
        key: &ResourceKey,
    ) -> Result<(Document, bool)> {
        let scope = access.authorize(Action::Read, key)?;
        let snapshot = self.db.unchecked_transaction()?;
        let mut doc = load(&snapshot, &scope, key, &serde_json::to_string(key)?)?
            .ok_or(WorkbenchError::NotFound)?;
        if let Some(versions) = self.catalog.filter(|_| key.kind == ResourceKind::Surface) {
            versions.check(&doc)?;
        }
        if let Body::Surface(surface) = &mut doc.body {
            evidence::check(
                self.evidence.as_ref(),
                surface,
                Some(&snapshot),
                &scope,
                key,
                false,
            )?;
            if self.evidence.is_none() {
                super::catalog::validate_surface(surface, access)?;
            } else {
                super::composition::validate_composition(surface)?;
            }
            for reference in &mut surface.references {
                if reference.key.kind == aleph_protocol::workbench::catalog::SourceKind::Evidence {
                    reference.available = Some(
                        self.evidence
                            .as_ref()
                            .is_some_and(|proof| proof.available(reference)),
                    );
                    continue;
                }
                let key = self.source_key(reference)?;
                if self.evidence.is_some() {
                    access.authorize(Action::Read, &key)?;
                }
                reference.available = Some(
                    match load_reference(&snapshot, access, key, reference.revision) {
                        Ok(_) => true,
                        Err(
                            WorkbenchError::Denied
                            | WorkbenchError::NotFound
                            | WorkbenchError::Invalid,
                        ) => false,
                        Err(error) => return Err(error),
                    },
                );
            }
        }
        let waiting = apply_market_visibility(&mut doc);
        Ok((doc, waiting))
    }

    pub fn list(&self, access: &Access) -> Result<Vec<ResourceKey>> {
        let scope = access.scope(Action::Read)?;
        let mut stmt = self.db.prepare(
            "SELECT resource, CASE WHEN json_extract(resource, '$.kind')='surface'
                AND json_type(document, '$.body.catalog_version')='integer'
                AND json_extract(document, '$.body.kind')='surface'
                THEN json_extract(document, '$.body.catalog_version') END
             FROM documents WHERE session=? AND scope=?
                AND json_extract(resource, '$.kind') IS NOT 'application' ORDER BY resource",
        )?;
        let mut rows = stmt.query(params![access.session, scope])?;
        let mut keys = Vec::new();
        while let Some(row) = rows.next()? {
            let key: ResourceKey = serde_json::from_str(&row.get::<_, String>(0)?)?;
            if let Some(versions) = self.catalog.filter(|_| key.kind == ResourceKind::Surface) {
                if !row.get::<_, u32>(1).is_ok_and(|v| versions.allows(v)) {
                    continue;
                }
            }
            keys.push(key);
        }
        Ok(keys)
    }

    pub(crate) fn design_drafts<G>(
        &mut self,
        access: &Access,
        instance: &str,
        link: Option<&str>,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Vec<ResourceKey>> {
        let scope = access.scope(Action::Read)?;
        if let Some(id) = link {
            access.scope(Action::Create)?;
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let _authority = current()?;
            tx.execute(
                "INSERT OR IGNORE INTO design_drafts VALUES(?,?,?,?)",
                params![access.session, scope, instance, id],
            )?;
            tx.commit()?;
            return Ok(Vec::new());
        }
        let _authority = current()?;
        let mut stmt = self.db.prepare("SELECT canvas FROM design_drafts WHERE session=? AND scope=? AND instance=? ORDER BY canvas")?;
        let rows = stmt.query_map(params![access.session, scope, instance], |row| {
            Ok(ResourceKey {
                session: access.session.clone(),
                kind: ResourceKind::DesignDraft,
                id: row.get(0)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    pub fn receipt(
        &self,
        access: &Access,
        key: &ResourceKey,
        request_id: &str,
    ) -> Result<Option<Receipt>> {
        let scope = access.authorize(Action::Read, key)?;
        let create = access.actions.contains(&Action::Create);
        let edit = access.actions.contains(&Action::Edit);
        if !create && !edit {
            return Err(WorkbenchError::Denied);
        }
        let snapshot = self.db.unchecked_transaction()?;
        if let Some(versions) = self.catalog.filter(|_| key.kind == ResourceKind::Surface) {
            if let Some(doc) = load(&snapshot, &scope, key, &serde_json::to_string(key)?)? {
                versions.check(&doc)?;
            } else {
                return Ok(None);
            }
        }
        let raw: Option<String> = snapshot.query_row(
            "SELECT receipt FROM receipts WHERE session=? AND scope=? AND resource=? AND request=?
             AND ((created=1 AND ?) OR (created=0 AND ?))",
            params![key.session, scope, serde_json::to_string(key)?, request_id, create, edit],
            |row| row.get(0),
        ).optional()?;
        raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    pub(crate) fn needs_instance(&self, session: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_deletions WHERE session=? AND deleted=0)",
            [session],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn has_documents(&self, session: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM documents WHERE session=?1 UNION ALL SELECT 1 FROM design_drafts WHERE session=?1
             UNION ALL SELECT 1 FROM application_versions WHERE session=?1)",
            [session],
            |row| row.get(0),
        )?)
    }

    // Session metadata and documents live in different stores. Persist the intent
    // before removing metadata so a crash cannot attach old rows to a new session.
    pub(crate) fn prepare_deletion(&self, session: &str, instance: &str) -> Result<bool> {
        let inserted = self.db.execute(
            "INSERT OR IGNORE INTO pending_deletions(session,deleted,instance)
             SELECT ?1,0,?2 WHERE EXISTS(SELECT 1 FROM documents WHERE session=?1 UNION ALL SELECT 1 FROM design_drafts WHERE session=?1
             UNION ALL SELECT 1 FROM application_versions WHERE session=?1)",
            [session, instance],
        )?;
        Ok(inserted == 1)
    }

    pub(crate) fn cancel_deletion(&self, session: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM pending_deletions WHERE session=? AND deleted=0",
            [session],
        )?;
        Ok(())
    }

    pub(crate) fn finish_deletion(&mut self, session: &str) -> Result<()> {
        // Commit confirmation independently. A failed purge is safe to retry on reopen.
        self.db.execute(
            "UPDATE pending_deletions SET deleted=1 WHERE session=?",
            [session],
        )?;
        self.retry_deletion(session, None)
    }

    pub(crate) fn retry_deletion(&mut self, session: &str, current: Option<&str>) -> Result<()> {
        let pending: Option<(bool, Option<String>)> = self
            .db
            .query_row(
                "SELECT deleted, instance FROM pending_deletions WHERE session=?",
                [session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((deleted, original)) = pending else {
            return Ok(());
        };
        if !deleted {
            // Only the original live session may retain its draft after an interrupted delete.
            let (Some(original), Some(current)) = (original.as_deref(), current) else {
                return Err(WorkbenchError::Unavailable(
                    "session deletion pending".into(),
                ));
            };
            if original == current {
                return self.cancel_deletion(session);
            }
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "DELETE FROM pending_deletions WHERE session=? AND deleted=? AND instance IS ?",
            params![session, deleted, original],
        )? != 1
        {
            return Err(WorkbenchError::Unavailable(
                "session deletion changed".into(),
            ));
        }
        tx.execute("DELETE FROM office_exports WHERE session=?", [session])?;
        tx.execute(
            "DELETE FROM application_versions WHERE session=?",
            [session],
        )?;
        tx.execute("DELETE FROM design_reviews WHERE session=?", [session])?;
        tx.execute("DELETE FROM design_drafts WHERE session=?", [session])?;
        tx.execute("DELETE FROM documents WHERE session=?", [session])?;
        tx.commit()?;
        Ok(())
    }

    pub fn purge(&mut self, session: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM office_exports WHERE session=?", [session])?;
        tx.execute(
            "DELETE FROM application_versions WHERE session=?",
            [session],
        )?;
        tx.execute("DELETE FROM design_reviews WHERE session=?", [session])?;
        tx.execute("DELETE FROM design_drafts WHERE session=?", [session])?;
        tx.execute("DELETE FROM documents WHERE session=?", [session])?;
        tx.commit()?;
        Ok(())
    }
}

fn apply_market_visibility(doc: &mut Document) -> bool {
    let mut waiting = false;
    if let Body::Simulation(sim) = &mut doc.body {
        waiting = super::trade::waiting_for_data(sim);
        sim.bars.truncate(sim.cursor as usize);
        let visible: std::collections::HashSet<_> =
            sim.bars.iter().map(|bar| &bar.symbol).collect();
        sim.positions.retain(|symbol, _| visible.contains(symbol));
    }
    waiting
}

fn load_reference(
    db: &Connection,
    access: &Access,
    key: ResourceKey,
    revision: Revision,
) -> Result<Document> {
    let scope = access.authorize(Action::Read, &key)?;
    let doc =
        load(db, &scope, &key, &serde_json::to_string(&key)?)?.ok_or(WorkbenchError::NotFound)?;
    if doc.key != key
        || doc.revision != revision
        || !matches!(
            (key.kind, &doc.body),
            (ResourceKind::Sheet, Body::Sheet(_))
                | (ResourceKind::Simulation, Body::Simulation(_))
                | (ResourceKind::Document, Body::Document(_))
        )
    {
        return Err(WorkbenchError::Invalid);
    }
    Ok(doc)
}

fn load(
    db: &Connection,
    scope: &str,
    key: &ResourceKey,
    resource: &str,
) -> Result<Option<Document>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT document FROM documents WHERE session=? AND scope=? AND resource=?",
            params![key.session, scope, resource],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(None) };
    if key.kind == ResourceKind::Surface {
        // Decode only the envelope before interpreting a potentially newer catalog.
        #[derive(serde::Deserialize)]
        struct Envelope {
            key: ResourceKey,
            revision: Revision,
            body: Header,
        }
        #[derive(serde::Deserialize)]
        struct Header {
            kind: String,
            catalog_version: u32,
        }
        let header: Envelope = serde_json::from_str(&raw)?;
        if header.key != *key || header.body.kind != "surface" {
            return Err(WorkbenchError::Invalid);
        }
        if !super::composition::supports_catalog(header.body.catalog_version) {
            return Ok(Some(Document {
                key: header.key,
                revision: header.revision,
                body: Body::UnsupportedSurface {
                    catalog_version: header.body.catalog_version,
                    original_document: raw,
                },
            }));
        }
    }
    Ok(Some(serde_json::from_str(&raw)?))
}

fn lookup(
    db: &Connection,
    scope: &str,
    key: &ResourceKey,
    resource: &str,
    request: &str,
) -> Result<Option<(Vec<u8>, Receipt)>> {
    let raw: Option<(Vec<u8>, String)> = db
        .query_row(
            "SELECT fingerprint,receipt FROM receipts
         WHERE session=? AND scope=? AND resource=? AND request=?",
            params![key.session, scope, resource, request],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    raw.map(|(fingerprint, s)| Ok((fingerprint, serde_json::from_str(&s)?)))
        .transpose()
}

#[cfg(test)]
mod application_tests;
#[cfg(test)]
mod design_review_tests;
#[cfg(test)]
mod evidence_tests;
