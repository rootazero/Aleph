//! Offline evidence is readable only within a current Core-authorized scope.
use super::{
    replica::{is_limit, update_tails, Generation, Protection, SourceRange, LIMIT_EXCEEDED},
    Position, PublicFact, RecoveryRecord, ScopeKey, Source,
};
use crate::session::SessionError;
use serde_json::{json, Value};
use std::path::Path;

/// A replica, a path and CLI filters cannot establish authority.
pub struct RecoveryAccess<'a> {
    grants: Vec<Grant<'a>>,
    rescue: Option<(&'a ScopeKey, Option<&'a Path>)>,
}

struct Grant<'a> {
    root: &'a Path,
    scope: &'a ScopeKey,
    visibility: u64,
    protection: Protection<'a>,
    // Only Core grants can resolve dynamic fork lineage.
    position: Option<Position>,
}

impl<'a> RecoveryAccess<'a> {
    #[cfg(feature = "test-helpers")]
    pub fn with_workspace_for_test(mut self, root: &'a Path) -> Self {
        self.rescue = self.rescue.map(|(scope, _)| (scope, Some(root)));
        self
    }

    pub(crate) fn rescue_inspection(
        &self,
        scope: &ScopeKey,
        roots: &[std::path::PathBuf],
    ) -> Result<Inspection, SessionError> {
        let denied = || SessionError::NotFound(scope.session.clone());
        let (authorized, workspace) = self.rescue.ok_or_else(denied)?;
        if scope != authorized
            || roots.len() > 1
            || roots
                .first()
                .is_some_and(|root| Some(root.as_path()) != workspace)
        {
            return Err(denied());
        }
        let Some(grant) = self.grants.iter().find(|g| g.scope == scope) else {
            return Ok(Inspection::diagnostic("replica_unavailable"));
        };
        let report = inspect(grant.root, scope, self)?;
        if report.diagnostics.contains(&DENIED) {
            return Err(denied());
        }
        Ok(report)
    }

    pub fn unavailable() -> Self {
        Self {
            grants: Vec::new(),
            rescue: None,
        }
    }

    #[cfg(feature = "test-helpers")]
    pub fn for_test(
        root: &'a Path,
        scope: &'a ScopeKey,
        visibility: u64,
        protection: Protection<'a>,
    ) -> Self {
        Self {
            rescue: Some((scope, None)),
            grants: vec![Grant {
                root,
                scope,
                visibility,
                protection,
                position: None,
            }],
        }
    }
}

#[derive(Default)]
pub struct Inspection {
    pub verified: Vec<RecoveryRecord>,
    pub gaps: Vec<SourceRange>,
    pub orphans: Vec<SourceRange>,
    pub diagnostics: Vec<&'static str>,
    // Only the isolated database reader can attest to non-exportable fields.
    pub(super) read_back: Option<Position>,
}

impl Inspection {
    fn diagnostic(reason: &'static str) -> Self {
        Self {
            diagnostics: vec![reason],
            ..Self::default()
        }
    }
}

const DENIED: &str = "authority_unavailable";

pub fn inspect(
    root: &Path,
    scope: &ScopeKey,
    access: &RecoveryAccess<'_>,
) -> Result<Inspection, SessionError> {
    let Some(grant) = access
        .grants
        .iter()
        .find(|grant| grant.root == root && grant.scope == scope)
    else {
        return Ok(Inspection::diagnostic(DENIED));
    };
    let reader = match Generation::reader(root, scope, grant.protection) {
        Ok(reader) => reader,
        Err(error) if is_limit(&error) => return Ok(Inspection::diagnostic(LIMIT_EXCEEDED)),
        Err(_) if grant.position.is_some() => return Ok(Inspection::diagnostic(DENIED)),
        Err(_) => return Ok(Inspection::diagnostic("replica_unavailable")),
    };
    let current = |range: &SourceRange| {
        let visibility = if range.source == Source::Session {
            grant.visibility
        } else {
            0
        };
        range.first.visibility == visibility && range.last.visibility == visibility
    };
    let manifest = match reader.manifest(scope) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => {
            let mut report = Inspection::diagnostic("manifest_missing");
            report.orphans = reader
                .candidates(scope)?
                .into_iter()
                .filter(current)
                .collect();
            return Ok(report);
        }
        Err(error) if is_limit(&error) => return Ok(Inspection::diagnostic(LIMIT_EXCEEDED)),
        Err(_) => return Ok(Inspection::diagnostic("manifest_invalid")),
    };
    if !manifest.files().flat_map(|file| &file.ranges).all(current) {
        return Ok(Inspection::diagnostic(DENIED));
    }
    let mut report = Inspection::default();
    let mut prior = Vec::new();
    let mut broken = Vec::new();
    for file in manifest.files() {
        match reader.segment(scope, file, &prior) {
            Ok(records) => {
                report.orphans.extend(
                    file.ranges
                        .iter()
                        .filter(|r| broken.contains(&r.source))
                        .cloned(),
                );
                report.verified.extend(
                    records
                        .into_iter()
                        .filter(|r| !broken.contains(&r.at.source)),
                );
            }
            Err(error) if is_limit(&error) => {
                // Preserve the verified prefix. Unread ranges are not proof of damage.
                report.diagnostics.push(LIMIT_EXCEEDED);
                break;
            }
            Err(_) => {
                for range in &file.ranges {
                    if !broken.contains(&range.source) {
                        broken.push(range.source);
                    }
                    report.gaps.push(range.clone());
                }
            }
        }
        // Use the declared predecessor to validate subsequent isolated files.
        // A valid later file never repairs a broken source's verified prefix.
        update_tails(&mut prior, file);
    }
    if grant.position.is_some() {
        // A display key can be reused. Only an original parent generation
        // already registered before this fork can supply a live reference.
        for record in &mut report.verified {
            let PublicFact::Fork { parent } = &record.payload else {
                continue;
            };
            let live = access.grants.iter().any(|candidate| {
                candidate.root == root
                    && candidate.scope.instance == scope.instance
                    && candidate.scope.workspace == scope.workspace
                    && candidate.scope.session.to_key_string() == *parent
                    && candidate.scope.session != scope.session
                    && candidate
                        .position
                        .is_some_and(|at| at.commit < record.at.commit)
                    && Generation::reader(root, candidate.scope, candidate.protection).is_ok()
            });
            if !live {
                record.dependencies.clear();
                record.payload = PublicFact::Boundary {
                    event: "fork_parent_unavailable".into(),
                };
            }
        }
    }
    if !report.gaps.is_empty() {
        report.diagnostics.push("segment_invalid");
    }
    Ok(report)
}

#[derive(Clone, Copy)]
pub enum Action {
    List,
    Inspect,
    Export,
}

#[derive(Clone, Copy, Default)]
pub struct Filter<'a> {
    pub id: Option<&'a str>,
    pub workspace: Option<&'a str>,
    pub keyword: Option<&'a str>,
}

/// Only the Core data directory can supply offline authority. No CLI selector
/// contributes to the decision, and the reader rechecks under the generation lock.
pub fn query_local(root: &Path, action: Action, filter: Filter<'_>) -> Result<Value, SessionError> {
    with_local_access(root, |access| query(root, access, action, filter))
}

pub(super) fn with_local_access<T>(root: &Path, read: impl FnOnce(&RecoveryAccess<'_>) -> T) -> T {
    let Ok((local, scopes)) = super::revocation::Local::offline(root) else {
        return read(&RecoveryAccess::unavailable());
    };
    let grants = scopes
        .iter()
        .map(|(scope, position)| Grant {
            root,
            scope,
            visibility: position.visibility,
            position: Some(*position),
            protection: Protection::Encrypted(&local.key),
        })
        .collect();
    read(&RecoveryAccess {
        grants,
        rescue: None,
    })
}

// Live owner and directory admission are checked by the recovery view. A missing
// replica never grants offline access or blocks inspection of the live sources.
pub(crate) fn with_rescue_access<T>(
    head: &super::view::Head,
    workspace: Option<&Path>,
    read: impl FnOnce(&RecoveryAccess<'_>) -> T,
) -> T {
    let scope = &head.scope;
    let owner = crate::gateway::security::store::OWNER_USER_ID;
    let local = head
        .root
        .as_deref()
        .filter(|_| scope.owner == owner && scope.workspace == format!("personal:{owner}"))
        .and_then(|root| {
            super::revocation::Local::open(root, false)
                .ok()
                .map(|local| (root, local))
        });
    let grants = local
        .as_ref()
        .filter(|(_, local)| !matches!(local.unpublished(scope), Ok(true)))
        .map(|(root, local)| Grant {
            root,
            scope,
            visibility: head.at.visibility,
            protection: Protection::Encrypted(&local.key),
            position: Some(head.at),
        })
        .into_iter()
        .collect();
    read(&RecoveryAccess {
        grants,
        rescue: Some((scope, workspace)),
    })
}

/// Only search verified public messages. Never use a filter as a path or
/// return the owner's identity, raw journal rows or orphaned payloads.
pub fn query(
    root: &Path,
    access: &RecoveryAccess<'_>,
    action: Action,
    filter: Filter<'_>,
) -> Result<Value, SessionError> {
    let mut results = Vec::new();
    let mut diagnostics = Vec::new();
    let keyword = filter.keyword.map(str::to_lowercase);
    if !access.grants.iter().any(|g| g.root == root) {
        diagnostics.push(DENIED);
    }
    for grant in access.grants.iter().filter(|g| g.root == root) {
        let scope = grant.scope;
        let id = scope.session.to_key_string();
        if filter.id.is_some_and(|value| value != id)
            || filter
                .workspace
                .is_some_and(|value| value != scope.workspace)
        {
            continue;
        }
        let report = inspect(root, scope, access)?;
        if report.diagnostics.contains(&DENIED) {
            diagnostics.push(DENIED);
            continue;
        }
        if let Some(word) = &keyword {
            if !report.verified.iter().any(|r| matches!(&r.payload, PublicFact::Message { text, .. } if text.to_lowercase().contains(word))) {
                continue;
            }
        }
        let mut item = json!({"id":id,"workspace":scope.workspace, "instance":scope.instance,"incarnation":scope.incarnation,"diagnostics":report.diagnostics});
        if !matches!(action, Action::List) {
            let mut ends: Vec<Position> = Vec::new();
            for record in &report.verified {
                if let Some(end) = ends.iter_mut().find(|p| p.source == record.at.source) {
                    *end = record.at;
                } else {
                    ends.push(record.at);
                }
            }
            item["verified_end"] = json!(ends);
            item["gaps"] = json!(report.gaps);
            item["orphans"] = json!(report.orphans);
        }
        if matches!(action, Action::Export) {
            item["verified"] = Value::Array(report.verified.iter().map(|r| json!({
                "version":r.version,"at":r.at,"native_id":r.native_id,"dependencies":r.dependencies,"payload":r.payload
            })).collect());
        }
        results.push(item);
    }
    Ok(json!({"diagnostics":diagnostics,"results":results}))
}
