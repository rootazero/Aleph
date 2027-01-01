use super::*;
use crate::workbench::application::{app_summary, snapshot_for};
use aleph_browser_provider_ipc::RuntimeSupport;
use aleph_protocol::workbench::{
    application::{validate_version, AppBundle, AppSummary, AppVersion, OutputKind, Snapshot},
    catalog::valid_id,
};
use std::collections::BTreeMap;

#[derive(serde::Serialize)]
pub(crate) enum ApplicationChange {
    Publish(AppBundle),
    SaveConfig {
        parent: Revision,
        config: BTreeMap<String, String>,
    },
}

pub(crate) struct ApplicationCommit {
    pub(crate) receipt: Receipt,
    pub(crate) written: bool,
}

fn check_id(id: &str) -> Result<()> {
    if id.len() > 64 || !valid_id(id) {
        return Err(WorkbenchError::Invalid);
    }
    Ok(())
}

fn number(revision: Revision) -> Result<i64> {
    i64::try_from(revision.0).map_err(|_| WorkbenchError::Overflow)
}

// Supplied by Core from the negotiated connection and host, never deserialized.
#[derive(Clone, Copy)]
pub(crate) struct ApplicationView {
    pub(crate) negotiated: bool,
    pub(crate) local: bool,
    pub(crate) support: RuntimeSupport,
}

pub(crate) enum SummaryQuery<'a> {
    Exact(&'a ResourceKey, Revision),
    Heads(Option<&'a str>),
    Versions(&'a ResourceKey, Option<Revision>),
}

fn read_scope(
    db: &Connection,
    access: &Access,
    instance: &str,
    key: Option<&ResourceKey>,
) -> Result<String> {
    let scope = access.scope(Action::Read)?;
    if key.is_some_and(|k| k.session != access.session) {
        return Err(WorkbenchError::Denied);
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pending_deletions WHERE session=?)",
        [&access.session],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(WorkbenchError::Denied);
    }
    if instance.trim().is_empty() || instance.len() > 256 {
        return Err(WorkbenchError::Invalid);
    }
    if let Some(key) = key {
        if key.kind != ResourceKind::Application {
            return Err(WorkbenchError::Invalid);
        }
        check_id(&key.id)?;
    }
    Ok(scope)
}

struct Application<'a> {
    access: &'a Access,
    scope: String,
    instance: &'a str,
    key: &'a ResourceKey,
    sources: SourceAccess,
}

impl<'a> Application<'a> {
    fn new(
        db: &Connection,
        access: &'a Access,
        instance: &'a str,
        key: &'a ResourceKey,
        sources: SourceAccess,
    ) -> Result<Self> {
        let scope = read_scope(db, access, instance, Some(key))?;
        Ok(Self {
            access,
            scope,
            instance,
            key,
            sources,
        })
    }

    fn check_sources(
        &self,
        db: &Connection,
        version: &AppVersion,
        mut visit: impl FnMut(&Document) -> Result<()>,
    ) -> Result<()> {
        if !version.bundle.sources.is_empty() && !self.sources.trade {
            return Err(WorkbenchError::Denied);
        }
        for source in &version.bundle.sources {
            let document = load_reference(db, self.access, source.key.clone(), source.revision)?;
            visit(&document)?;
        }
        Ok(())
    }

    fn load_validated(&self, db: &Connection, at: Revision) -> Result<AppVersion> {
        if at.0 == 0 {
            return Err(WorkbenchError::Invalid);
        }
        let raw: String = db
            .query_row(
                "SELECT version FROM application_versions
            WHERE session=? AND scope=? AND instance=? AND app_id=? AND revision=?",
                params![
                    self.key.session,
                    self.scope,
                    self.instance,
                    self.key.id,
                    number(at)?
                ],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(WorkbenchError::NotFound)?;
        let version: AppVersion = serde_json::from_str(&raw)?;
        if version.key != *self.key || version.revision != at {
            return Err(WorkbenchError::Invalid);
        }
        validate_version(&version).map_err(|_| WorkbenchError::Invalid)?;
        Ok(version)
    }

    fn load(&self, db: &Connection, at: Revision) -> Result<AppVersion> {
        let version = self.load_validated(db, at)?;
        self.check_sources(db, &version, |_| Ok(()))?;
        Ok(version)
    }
}

impl Store {
    // Resume from the last visible id (heads) or revision (versions), exclusively.
    pub(crate) fn app_summaries<G>(
        &self,
        access: &Access,
        instance: &str,
        view: ApplicationView,
        query: SummaryQuery<'_>,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Vec<AppSummary>> {
        let _authority = current()?;
        if !view.negotiated {
            return Ok(Vec::new());
        }
        let tx = self.db.unchecked_transaction()?;
        let key = match query {
            SummaryQuery::Exact(key, _) | SummaryQuery::Versions(key, _) => Some(key),
            SummaryQuery::Heads(_) => None,
        };
        let scope = match read_scope(&tx, access, instance, key) {
            Err(WorkbenchError::Denied) => return Ok(Vec::new()),
            result => result?,
        };
        let mut page = Vec::new();
        let mut visit = |key: &ResourceKey, revision| -> Result<bool> {
            let app = Application {
                access,
                scope: scope.clone(),
                instance,
                key,
                sources: self.source_access,
            };
            let version = match app.load_validated(&tx, revision) {
                Err(WorkbenchError::NotFound) if matches!(query, SummaryQuery::Exact(..)) => {
                    return Ok(false)
                }
                result => result?,
            };
            // Only source failures may turn a valid stored version into a hidden item.
            match app.check_sources(&tx, &version, |_| Ok(())) {
                Err(
                    WorkbenchError::Denied | WorkbenchError::NotFound | WorkbenchError::Invalid,
                ) => return Ok(true),
                result => result?,
            }
            if let Some(summary) =
                app_summary(&version, true, view.negotiated, view.local, &view.support)
                    .map_err(|_| WorkbenchError::Invalid)?
            {
                page.push(summary);
            }
            Ok(page.len() < 16)
        };
        match query {
            SummaryQuery::Exact(key, revision) => {
                visit(key, revision)?;
            }
            SummaryQuery::Heads(after) => {
                // A synthetic first-page bound could hide malformed keys before validation.
                // Choose the actual head before checking visibility. Never promote an older row.
                let mut stmt;
                let mut rows = match after {
                    Some(id) => {
                        check_id(id)?;
                        stmt = tx.prepare(
                            "SELECT app_id,MAX(revision) FROM application_versions
                             WHERE session=? AND scope=? AND instance=? AND app_id>?
                             GROUP BY app_id ORDER BY app_id",
                        )?;
                        stmt.query(params![access.session, scope, instance, id])?
                    }
                    None => {
                        stmt = tx.prepare(
                            "SELECT app_id,MAX(revision) FROM application_versions
                             WHERE session=? AND scope=? AND instance=?
                             GROUP BY app_id ORDER BY app_id",
                        )?;
                        stmt.query(params![access.session, scope, instance])?
                    }
                };
                while let Some(row) = rows.next()? {
                    let key = ResourceKey {
                        session: access.session.clone(),
                        kind: ResourceKind::Application,
                        id: row.get(0)?,
                    };
                    check_id(&key.id)?;
                    if !visit(&key, Revision(row.get::<_, i64>(1)? as u64))? {
                        break;
                    }
                }
            }
            SummaryQuery::Versions(key, before) => {
                let mut stmt;
                let mut rows = match before {
                    Some(Revision(0)) => return Err(WorkbenchError::Invalid),
                    Some(at) => {
                        let cursor = number(at)?;
                        stmt = tx.prepare(
                            "SELECT revision FROM application_versions
                             WHERE session=? AND scope=? AND instance=? AND app_id=? AND revision<?
                             ORDER BY revision DESC",
                        )?;
                        stmt.query(params![access.session, scope, instance, key.id, cursor])?
                    }
                    None => {
                        stmt = tx.prepare(
                            "SELECT revision FROM application_versions
                             WHERE session=? AND scope=? AND instance=? AND app_id=?
                             ORDER BY revision DESC",
                        )?;
                        stmt.query(params![access.session, scope, instance, key.id])?
                    }
                };
                while let Some(row) = rows.next()? {
                    if !visit(key, Revision(row.get::<_, i64>(0)? as u64))? {
                        break;
                    }
                }
            }
        }
        Ok(page)
    }

    /// Core only, for an independently authorized runtime request. The returned
    /// data carries no authority beyond the caller's live instance guard.
    pub(crate) fn app_version_with_snapshots<G>(
        &self,
        access: &Access,
        instance: &str,
        key: &ResourceKey,
        at: Revision,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<(AppVersion, Vec<Snapshot>)> {
        let _authority = current()?;
        let tx = self.db.unchecked_transaction()?;
        let app = Application::new(&tx, access, instance, key, self.source_access)?;
        let version = app.load_validated(&tx, at)?;
        let mut snapshots = Vec::with_capacity(version.bundle.sources.len());
        app.check_sources(&tx, &version, |document| {
            snapshots.push(snapshot_for(access, &version, document)?);
            Ok(())
        })?;
        Ok((version, snapshots))
    }

    // The caller supplies the live session instance and holds its authority through commit.
    pub(crate) fn commit_application<G>(
        &mut self,
        access: &Access,
        instance: &str,
        key: &ResourceKey,
        base: Revision,
        request: &str,
        change: ApplicationChange,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<ApplicationCommit> {
        check_id(request)?;
        access.scope(match &change {
            ApplicationChange::Publish(_) if base.0 == 0 => Action::Create,
            _ => Action::Edit,
        })?;
        let fingerprint = Sha256::digest(serde_json::to_vec(&(key, base, &change))?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _authority = current()?;
        let app = Application::new(&tx, access, instance, key, self.source_access)?;
        // The immutable row contains all receipt fields, including the original revision.
        let replay: Option<(String, i64, Vec<u8>)> = tx
            .query_row(
                "SELECT app_id,revision,fingerprint FROM application_versions
            WHERE session=? AND scope=? AND instance=? AND request=?",
                params![key.session, app.scope, instance, request],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let receipt = |revision, written| ApplicationCommit {
            receipt: Receipt {
                key: key.clone(),
                revision,
                request_id: request.into(),
            },
            written,
        };
        if let Some((id, revision, digest)) = replay {
            if id != key.id || digest != fingerprint[..] {
                return Err(WorkbenchError::RequestMismatch);
            }
            let version = app.load(&tx, Revision(revision as u64))?;
            return Ok(receipt(version.revision, false));
        }
        let head = Revision(tx.query_row(
            "SELECT COALESCE(MAX(revision),0) FROM application_versions
            WHERE session=? AND scope=? AND instance=? AND app_id=?",
            params![key.session, app.scope, instance, key.id],
            |r| r.get::<_, i64>(0),
        )? as u64);
        if head != base {
            return Err(WorkbenchError::Conflict { current: head });
        }
        let revision = Revision(head.0 + 1);
        let (parent, bundle, config) = match change {
            ApplicationChange::Publish(bundle) => {
                ((head.0 != 0).then_some(head), bundle, BTreeMap::new())
            }
            ApplicationChange::SaveConfig { parent, config } => {
                let original = app.load(&tx, parent)?;
                if !original.bundle.outputs.contains(&OutputKind::SaveVersion) {
                    return Err(WorkbenchError::Denied);
                }
                (Some(parent), original.bundle, config)
            }
        };
        let version = AppVersion {
            key: key.clone(),
            revision,
            parent,
            bundle,
            config,
        };
        validate_version(&version).map_err(|_| WorkbenchError::Invalid)?;
        app.check_sources(&tx, &version, |_| Ok(()))?;
        tx.execute(
            "INSERT INTO application_versions(
                session,scope,instance,app_id,revision,version,request,fingerprint)
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                key.session,
                app.scope,
                instance,
                key.id,
                number(revision)?,
                serde_json::to_string(&version)?,
                request,
                &fingerprint[..]
            ],
        )?;
        tx.commit()?;
        Ok(receipt(revision, true))
    }
}
