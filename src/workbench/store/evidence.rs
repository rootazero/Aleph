//! A binding survives reopen. Only the current authorized history read supplies content.
use super::*;
use aleph_protocol::{
    session_thread::{HistoryToolCall, HistoryToolStatus},
    workbench::catalog::{Component, EmbedRole, SourceKey, SourceKind, Surface},
    FileChangeKind, Presentation,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use WorkbenchError::Denied;

pub(crate) use aleph_protocol::workbench::selection::Owner;
use aleph_protocol::workbench::selection::{valid_file_version, LineRange, Side};

#[derive(Deserialize, Serialize, Eq, PartialEq)]
struct Binding {
    instance: String,
    generation: u64,
    owners: Vec<Owner>,
}

pub(crate) struct Plan {
    scope: String,
    key: ResourceKey,
    binding: Binding,
    revision: Revision,
    references: Vec<Reference>,
    creating: bool,
}

pub(crate) struct Snapshot {
    plan: Plan,
    sources: Vec<Option<Value>>,
}

fn references(surface: &Surface) -> impl Iterator<Item = &Reference> {
    surface
        .references
        .iter()
        .filter(|r| r.key.kind == SourceKind::Evidence)
}

fn binding(db: &Connection, scope: &str, key: &ResourceKey) -> Result<Binding> {
    let raw: String = db
        .query_row(
            "SELECT binding FROM evidence_origins WHERE session=? AND scope=? AND resource=?",
            params![key.session, scope, serde_json::to_string(key)?],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Denied)?;
    Ok(serde_json::from_str(&raw)?)
}

impl Store {
    pub(crate) fn plan_evidence(
        &self,
        access: &Access,
        key: &ResourceKey,
        instance: &str,
        create: Option<(&Document, Vec<Owner>)>,
    ) -> Result<Plan> {
        let versions = self.catalog.filter(|c| c.v2).ok_or(Denied)?;
        let scope = access.authorize(Action::Read, key)?;
        if key.kind != ResourceKind::Surface || instance.trim().is_empty() {
            return Err(Denied);
        }
        let creating = create.is_some();
        let stored;
        let (doc, binding) = if let Some((doc, owners)) = create {
            access.authorize(Action::Create, key)?;
            (
                doc,
                Binding {
                    instance: instance.into(),
                    generation: 0,
                    owners,
                },
            )
        } else {
            stored = load(&self.db, &scope, key, &serde_json::to_string(key)?)?.ok_or(Denied)?;
            (&stored, binding(&self.db, &scope, key)?)
        };
        versions.check(doc)?;
        let Body::Surface(surface) = &doc.body else {
            return Err(Denied);
        };
        crate::workbench::composition::validate_composition(surface)?;
        let references: Vec<_> = references(surface).cloned().collect();
        if doc.key != *key
            || binding.instance != instance
            || references.is_empty()
            || references.len() != binding.owners.len()
        {
            return Err(Denied);
        }
        for (r, owner) in references.iter().zip(&binding.owners) {
            if r.key.session != access.session
                || owner.session != access.session
                || owner.message != r.key.id
                || owner.call.trim().is_empty()
                || owner.run.trim().is_empty()
                || r.available.is_some()
                || !surface
                    .components
                    .iter()
                    .any(|c| matches!(c,Component::Embed{reference,..} if reference==&r.id))
            {
                return Err(Denied);
            }
        }
        Ok(Plan {
            scope,
            key: key.clone(),
            binding,
            revision: doc.revision,
            references,
            creating,
        })
    }

    pub(crate) fn with_evidence(mut self, snapshot: Snapshot) -> Self {
        self.evidence = Some(snapshot);
        self
    }

    #[cfg(test)]
    pub(crate) fn evidence_view(&self, r: &Reference) -> Result<Value> {
        self.evidence.as_ref().ok_or(Denied)?.view(r)
    }
}

impl Snapshot {
    pub(super) fn instance(&self) -> &str {
        &self.plan.binding.instance
    }

    pub(super) fn view(&self, r: &Reference) -> Result<Value> {
        let index = self.index(r).ok_or(Denied)?;
        Ok(self.sources[index].clone().unwrap_or_else(|| {
            json!({"id":r.id, "key":r.key, "revision":r.revision,
                "owner":self.plan.binding.owners[index], "available":false})
        }))
    }
}

impl Plan {
    pub(crate) fn keys(&self) -> Vec<SourceKey> {
        self.references.iter().map(|r| r.key.clone()).collect()
    }

    pub(crate) fn resolve(
        mut self,
        generation: u64,
        cards: Vec<(&SourceKey, HistoryToolCall)>,
    ) -> Result<Snapshot> {
        if !self.creating && self.binding.generation != generation {
            return Err(Denied);
        }
        self.binding.generation = generation;
        let mut sources = Vec::new();
        let mut remaining = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
        for (reference, owner) in self.references.iter().zip(&self.binding.owners) {
            let mut matches = cards.iter().filter(|(key, _)| *key == &reference.key);
            let source = matches
                .next()
                .filter(|_| matches.next().is_none())
                .and_then(|(_, card)| project(reference, owner, card));
            if let Some(value) = &source {
                remaining = remaining
                    .checked_sub(serde_json::to_vec(value)?.len())
                    .ok_or(WorkbenchError::TooLarge)?;
            }
            sources.push(source);
        }
        Ok(Snapshot {
            plan: self,
            sources,
        })
    }
}

fn intact_changes(changes: &[aleph_protocol::FileChange]) -> bool {
    let mut paths = std::collections::HashSet::new();
    !changes.is_empty()
        && changes.iter().all(|change| {
            !change.path.trim().is_empty()
                && paths.insert(&change.path)
                && change.kind == FileChangeKind::Modified
                && change.unavailable.is_none()
                && change.hunk_line_count() > 0
                && change.versions.as_ref().is_some_and(|versions| {
                    valid_file_version(&versions.before) && valid_file_version(&versions.after)
                })
        })
}

fn project(r: &Reference, owner: &Owner, card: &HistoryToolCall) -> Option<Value> {
    if card.delivery_missing
        || card.status != HistoryToolStatus::Succeeded
        || card.request_row_id.as_ref() != Some(&owner.message)
        || card.evidence_revision.as_ref() != Some(&r.revision.0.to_string())
        || card.run_id != owner.run
        || card.call_id != owner.call
    {
        return None;
    }
    let mut value = json!({"id":r.id,"key":r.key,"revision":r.revision,"owner":owner});
    match (&card.presentation, &card.code_check, card.name.as_str()) {
        (
            Some(Presentation::FileChanges { changes }),
            None,
            "apply_patch" | "file_edit" | "file_write",
        ) if intact_changes(changes) => {
            value["changes"] = json!(changes);
        }
        (None, Some(check), "code_check")
            if !check.truncated
                && (check.execution.is_some() || !check.diagnostics.is_empty())
                && !check
                    .execution
                    .as_ref()
                    .is_some_and(|e| e.output_truncated || e.drain_incomplete) =>
        {
            value["code_check"] = json!(check);
        }
        _ => return None,
    }
    Some(value)
}

impl Snapshot {
    fn index(&self, r: &Reference) -> Option<usize> {
        self.plan.references.iter().position(|saved| {
            saved.id == r.id && saved.key == r.key && saved.revision == r.revision
        })
    }
    pub(super) fn available(&self, r: &Reference) -> bool {
        self.index(r)
            .is_some_and(|index| self.sources[index].is_some())
    }
    pub(super) fn insert(
        &self,
        db: &Connection,
        session: &str,
        scope: &str,
        resource: &str,
    ) -> Result<()> {
        db.execute(
            "INSERT INTO evidence_origins(session,scope,resource,binding) VALUES(?,?,?,?)",
            params![
                session,
                scope,
                resource,
                serde_json::to_string(&self.plan.binding)?
            ],
        )?;
        Ok(())
    }
}

pub(super) fn check(
    proof: Option<&Snapshot>,
    surface: &Surface,
    stored: Option<&Connection>,
    scope: &str,
    key: &ResourceKey,
    writing: bool,
) -> Result<()> {
    let Some(proof) = proof else {
        return if references(surface).next().is_some() {
            Err(Denied)
        } else {
            Ok(())
        };
    };
    if proof.plan.scope != scope
        || proof.plan.key != *key
        || !references(surface).eq(&proof.plan.references)
    {
        return Err(Denied);
    }
    if let Some(db) = stored {
        if binding(db, scope, key)? != proof.plan.binding {
            return Err(Denied);
        }
    }
    for (r, source) in proof.plan.references.iter().zip(&proof.sources) {
        let Some(source) = source else {
            if writing {
                return Err(Denied);
            }
            continue;
        };
        for c in &surface.components {
            if let Component::Embed {
                reference, role, ..
            } = c
            {
                if *reference != r.id {
                    continue;
                }
                let compatible = match role {
                    EmbedRole::Diff => source.get("changes").is_some(),
                    EmbedRole::Diagnostic => source.pointer("/code_check/diagnostics").is_some(),
                    EmbedRole::Verification => source.pointer("/code_check/execution").is_some(),
                    _ => false,
                };
                if !compatible {
                    return Err(Denied);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn selected_lines(
    snapshots: &[Snapshot],
    db: &Connection,
    scope: &str,
    doc: &Document,
    instance: &str,
    range: &LineRange,
) -> Result<Vec<String>> {
    let Body::Surface(surface) = &doc.body else {
        return Err(Denied);
    };
    let mut matching = snapshots.iter().filter(|proof| proof.plan.key == doc.key);
    let proof = matching.next().ok_or(Denied)?;
    if matching.next().is_some()
        || proof.plan.creating
        || proof.instance() != instance
        || proof.plan.revision != doc.revision
    {
        return Err(Denied);
    }
    crate::workbench::composition::validate_composition(surface)?;
    check(Some(proof), surface, Some(db), scope, &doc.key, false)?;
    let embeds = surface.components.iter().filter(|component| {
        matches!(component, Component::Embed { reference, role: EmbedRole::Diff, .. }
            if reference == &range.reference)
    });
    if embeds.count() != 1 {
        return Err(Denied);
    }
    let index = proof
        .plan
        .references
        .iter()
        .position(|r| r.id == range.reference)
        .ok_or(Denied)?;
    if proof.plan.binding.owners[index] != range.owner {
        return Err(Denied);
    }
    // Only project() can populate changes, after validating unique paths and intact versions.
    let change = proof.sources[index]
        .as_ref()
        .and_then(|v| v.get("changes"))
        .and_then(Value::as_array)
        .and_then(|files| files.iter().find(|f| f["path"] == range.path))
        .ok_or(Denied)?;
    visible_lines(aleph_protocol::FileChange::deserialize(change)?, range)
}

fn visible_lines(change: aleph_protocol::FileChange, range: &LineRange) -> Result<Vec<String>> {
    use aleph_protocol::LineTag::{Add, Del};
    let versions = change.versions.as_ref().ok_or(Denied)?;
    let version = match range.side {
        Side::Before => &versions.before,
        Side::After => &versions.after,
    };
    if version != &range.version
        || change.hunk_line_count() > aleph_protocol::file_change::MAX_HUNK_LINES
    {
        return Err(Denied);
    }
    let mut values = Vec::new();
    let (mut added, mut removed) = (0, 0);
    let (mut old, mut new) = (1, 1);
    for hunk in change.hunks {
        // Omitted lines are unchanged on both sides, including before the first hunk.
        if hunk.old_start.checked_sub(old).ok_or(Denied)?
            != hunk.new_start.checked_sub(new).ok_or(Denied)?
        {
            return Err(Denied);
        }
        (old, new) = (hunk.old_start, hunk.new_start);
        for line in hunk.lines {
            let number = match range.side {
                Side::Before if line.tag != Add => Some(old),
                Side::After if line.tag != Del => Some(new),
                _ => None,
            };
            if number.is_some_and(|n| (range.start..=range.end).contains(&n)) {
                if line.text.contains('\n') {
                    return Err(Denied);
                }
                values.push(line.text);
            }
            if line.tag == Add {
                added += 1
            } else {
                old = old.checked_add(1).ok_or(Denied)?
            }
            if line.tag == Del {
                removed += 1
            } else {
                new = new.checked_add(1).ok_or(Denied)?
            }
        }
    }
    // Strictly increasing side coordinates make this an exact coverage check.
    if added != change.added
        || removed != change.removed
        || values.len() != (range.end - range.start + 1) as usize
    {
        return Err(Denied);
    }
    Ok(values)
}
