//! Compact references from authorized history only. Core rechecks the source on open.
use super::Message;
use aleph_protocol::{
    session_thread::{HistoryToolCall, HistoryToolStatus},
    workbench::catalog::EmbedRole,
    FileChangeKind, Presentation,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Clone, Debug, Serialize)]
pub(super) struct Reference {
    owner: Owner,
    revision: String,
    roles: Vec<EmbedRole>,
}

#[derive(Clone, Debug, Serialize)]
struct Owner {
    session: String,
    run: String,
    message: String,
    call: String,
}

pub(super) type Call = (String, String);

#[derive(Default)]
pub(super) struct Evidence {
    instance: Option<String>,
    latest: HashMap<Call, Observation>,
    pub(super) visible: Vec<(usize, String, bool)>,
}

struct Observation {
    head: u64,
    // None marks a revoked snapshot, including conflicts at the same head.
    fingerprint: Option<u64>,
    reference: Option<Reference>,
}

impl Evidence {
    pub(super) fn suspend(&mut self) {
        for observation in self.latest.values_mut() {
            observation.reference = None;
        }
    }

    pub(super) fn observe(
        &mut self,
        session: &str,
        instance: Option<&str>,
        messages: &mut [Message],
    ) {
        if instance.is_none() {
            self.suspend();
        } else if self.instance.as_deref() != instance {
            self.latest.clear();
            self.instance = instance.map(str::to_owned);
        }
        for message in messages {
            let Some(raw) = message.tool_call.take() else {
                continue;
            };
            if instance.is_none() || message.role != "tool" {
                continue;
            }
            let (Some(run), Some(call), Some(head)) = (
                raw["run_id"].as_str(),
                raw["call_id"].as_str(),
                raw["observed_through"].as_u64(),
            ) else {
                continue;
            };
            if !address(run)
                || !address(call)
                || message.run_id.as_deref().is_some_and(|id| id != run)
            {
                continue;
            }
            let key = (run.to_owned(), call.to_owned());
            message.evidence_call = Some(key.clone());
            let previous = self.latest.get_mut(&key);
            if previous.as_ref().is_some_and(|p| p.head > head) {
                continue;
            }
            // Compare repeated snapshots without retaining their diagnostics or hunks.
            let mut hash = DefaultHasher::new();
            raw.hash(&mut hash);
            let fingerprint = hash.finish();
            if let Some(previous) = previous.filter(|p| p.head == head) {
                if previous.fingerprint != Some(fingerprint)
                    || previous
                        .reference
                        .as_ref()
                        .is_some_and(|r| !r.matches_row(message))
                {
                    previous.fingerprint = None;
                    previous.reference = None;
                    continue;
                }
                if previous.reference.is_some() {
                    continue;
                }
                // Rebuild a suspended reference only from an identical fresh observation.
            }
            // Even an unreadable newer body retires the previous reference.
            let reference = serde_json::from_value::<HistoryToolCall>(*raw)
                .ok()
                .and_then(|card| project(session, &card))
                .filter(|r| r.matches_row(message));
            self.latest.insert(
                key,
                Observation {
                    head,
                    fingerprint: reference.as_ref().map(|_| fingerprint),
                    reference,
                },
            );
        }
    }

    // The page boundary already matched message IDs. Retain cached text and check
    // the original call identity even when its grant has been suspended.
    pub(super) fn restore_overlap(&self, incoming: &mut Message, cached: &mut Message) {
        let Some(key) = incoming.evidence_call.as_ref() else {
            return;
        };
        if cached.role == "tool"
            && cached.run_id.as_ref().is_none_or(|run| run == &key.0)
            && cached.evidence_call.as_ref().is_none_or(|old| old == key)
            && self
                .latest
                .get(key)
                .and_then(|o| o.reference.as_ref())
                .is_some_and(|r| r.matches_row(cached))
        {
            cached.evidence_call = incoming.evidence_call.take();
            cached.evidence_suspended = false;
        }
    }

    pub(super) fn rows(&self, messages: &[Message]) -> HashMap<usize, Vec<Reference>> {
        let mut rows = HashMap::<usize, Vec<Reference>>::new();
        if self.latest.is_empty() {
            return rows;
        }
        let mut assistants = HashMap::<&str, Vec<usize>>::new();
        let mut users = HashMap::new();
        for (i, m) in messages.iter().enumerate() {
            let Some(run) = m.run_id.as_deref() else {
                continue;
            };
            match m.role.as_str() {
                "assistant" => assistants.entry(run).or_default().push(i),
                "user" => {
                    users.insert(run, i);
                }
                _ => (),
            }
        }
        let mut seen = HashSet::new();
        for (i, m) in messages.iter().enumerate() {
            let Some(key) = &m.evidence_call else {
                continue;
            };
            if m.evidence_suspended || !seen.insert(key) {
                continue;
            }
            let Some(reference) = self.latest.get(key).and_then(|o| o.reference.as_ref()) else {
                continue;
            };
            let run = key.0.as_str();
            let target = assistants
                .get(run)
                .map(|indices| {
                    let split = indices.partition_point(|&index| index < i);
                    match (split.checked_sub(1).map(|j| indices[j]), indices.get(split)) {
                        (Some(left), Some(&right)) if i - left < right - i => left,
                        (_, Some(&right)) => right,
                        _ => indices[split - 1],
                    }
                })
                .or_else(|| users.get(run).copied());
            if let Some(index) = target {
                rows.entry(index).or_default().push(reference.clone());
            }
        }
        rows
    }
}

fn address(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

fn decimal(value: &str) -> Option<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == value)
}

impl Reference {
    fn matches_row(&self, message: &Message) -> bool {
        message.message_id.as_ref().is_none_or(|id| {
            id == &self.owner.message || id == &format!("{}:{}", self.owner.session, self.revision)
        })
    }
}

fn project(session: &str, card: &HistoryToolCall) -> Option<Reference> {
    let request = card.request_row_id.as_ref()?;
    let seq = decimal(request.strip_prefix(session)?.strip_prefix(':')?)?;
    let revision = card.evidence_revision.as_ref()?;
    let delivery = decimal(revision)?;
    if session.trim().is_empty()
        || seq >= delivery
        || delivery > card.observed_through
        || card.delivery_missing
        || card.status != HistoryToolStatus::Succeeded
    {
        return None;
    }
    // Keep availability aligned with workbench/store/evidence.rs::project.
    let mut roles = Vec::new();
    match (&card.presentation, &card.code_check, card.name.as_str()) {
        (
            Some(Presentation::FileChanges { changes }),
            None,
            "apply_patch" | "file_edit" | "file_write",
        ) => {
            let version = |s: &str| {
                s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            };
            let mut paths = HashSet::new();
            if changes.is_empty()
                || !changes.iter().all(|c| {
                    !c.path.trim().is_empty()
                        && paths.insert(&c.path)
                        && c.kind == FileChangeKind::Modified
                        && c.unavailable.is_none()
                        && c.hunk_line_count() > 0
                        && c.versions
                            .as_ref()
                            .is_some_and(|v| version(&v.before) && version(&v.after))
                })
            {
                return None;
            }
            roles.push(EmbedRole::Diff);
        }
        (None, Some(check), "code_check") if !check.truncated => {
            if !check.diagnostics.is_empty() {
                roles.push(EmbedRole::Diagnostic);
            }
            if let Some(execution) = &check.execution {
                if execution.output_truncated || execution.drain_incomplete {
                    return None;
                }
                roles.push(EmbedRole::Verification);
            }
        }
        _ => return None,
    }
    (!roles.is_empty()).then(|| Reference {
        owner: Owner {
            session: session.into(),
            run: card.run_id.clone(),
            message: request.clone(),
            call: card.call_id.clone(),
        },
        revision: revision.clone(),
        roles,
    })
}
