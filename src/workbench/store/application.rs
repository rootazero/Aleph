use super::*;
use aleph_protocol::workbench::{
    application::{validate_version, AppBundle, AppVersion, OutputKind},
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
        let scope = access.scope(Action::Read)?;
        if key.session != access.session
            || db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_deletions WHERE session=?)",
                [&access.session],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(WorkbenchError::Denied);
        }
        if key.kind != ResourceKind::Application
            || instance.trim().is_empty()
            || instance.len() > 256
        {
            return Err(WorkbenchError::Invalid);
        }
        check_id(&key.id)?;
        Ok(Self {
            access,
            scope,
            instance,
            key,
            sources,
        })
    }

    fn check(&self, db: &Connection, version: &AppVersion) -> Result<()> {
        validate_version(version).map_err(|_| WorkbenchError::Invalid)?;
        if !version.bundle.sources.is_empty() && !self.sources.trade {
            return Err(WorkbenchError::Denied);
        }
        for source in &version.bundle.sources {
            load_reference(db, self.access, source.key.clone(), source.revision)?;
        }
        Ok(())
    }

    fn load(&self, db: &Connection, at: Revision) -> Result<AppVersion> {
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
        self.check(db, &version)?;
        Ok(version)
    }
}

impl Store {
    pub(crate) fn app_version<G>(
        &self,
        access: &Access,
        instance: &str,
        key: &ResourceKey,
        at: Revision,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<AppVersion> {
        let tx = self.db.unchecked_transaction()?;
        let _authority = current()?;
        Application::new(&tx, access, instance, key, self.source_access)?.load(&tx, at)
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
        app.check(&tx, &version)?;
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
