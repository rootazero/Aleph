//! Check captures after the gateway authorizes the owner and canonical session.
use super::{
    capture::{canonical_web_locator, MAX_EXCERPT_BYTES, MAX_LOCATOR_BYTES},
    store::Store,
};
use std::{collections::HashSet, path::Path};

pub(crate) struct EvidenceSelection<'a> {
    pub owner: &'a str,
    pub session_key: &'a str,
    pub study_id: &'a str,
    pub run_id: &'a str,
    pub revision: String,
    pub source_id: &'a str,
    pub digest: &'a str,
}

impl EvidenceSelection<'_> {
    /// Run synchronously under ResearchLease::with_current, including on replay.
    pub(crate) fn excerpt(&self, max_bytes: usize) -> Option<String> {
        let file = aleph_protocol::paths::data_dir()?.join("research.sqlite");
        self.read_at(&file, max_bytes)
    }

    pub(crate) fn is_current(&self) -> bool {
        self.excerpt(MAX_EXCERPT_BYTES).is_some()
    }

    fn validate_key(&self) -> Option<()> {
        let revision = self.revision.parse::<u64>().ok()?;
        // V4 bounds the wire identifiers by the capture locator limit. The owner is local.
        if self.owner.trim().is_empty()
            || [self.session_key, self.study_id, self.run_id, self.source_id]
                .iter()
                .any(|field| field.len() > MAX_LOCATOR_BYTES || field.trim().is_empty())
            || revision == 0
            || revision.to_string() != self.revision
            || self.digest.len() != 64
            || !self
                .digest
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return None;
        }
        Some(())
    }

    fn read_at(&self, path: &Path, max_bytes: usize) -> Option<String> {
        self.validate_key()?;
        let study = Store::with_public_session(path, self.session_key, |db| {
            db.get(self.session_key, self.study_id)
        })
        .ok()?;
        self.checked_excerpt(&study, max_bytes).map(str::to_owned)
    }

    fn checked_excerpt<'s>(
        &self,
        study: &'s super::state::Study,
        max_bytes: usize,
    ) -> Option<&'s str> {
        if study.owner != self.owner
            || study.session_key != self.session_key
            || study.study_id != self.study_id
            || study.run_id != self.run_id
            || study.revision != self.revision
            || study.private
            || study.interrupted()
        {
            return None;
        }
        let mut matches = study.sources.iter().filter(|s| s.id == self.source_id);
        let source = matches.next()?;
        // Capture hashes the entire observed body, even when the excerpt is truncated.
        if matches.next().is_some()
            || source.digest != self.digest
            || !source.citable()
            || source.private
            || source.observed_ms.is_none()
            || source.call_id.trim().is_empty()
            || !study.calls.contains(&source.call_id)
            || source.file_version.is_some()
            || canonical_web_locator(&source.locator)? != source.locator
            || !study.permits_locator(&source.locator)
            || source.excerpt.len() > max_bytes.min(MAX_EXCERPT_BYTES)
            || source.excerpt.trim().is_empty()
            || source.excerpt.contains('\0')
        {
            return None;
        }
        Some(&source.excerpt)
    }
}

pub(super) fn source_ids<'a>(
    owner: &str,
    session_key: &str,
    study_id: &str,
    study: &'a super::state::Study,
) -> Vec<&'a str> {
    study
        .sources
        .iter()
        .filter_map(|source| {
            let pick = EvidenceSelection {
                owner,
                session_key,
                study_id,
                run_id: &study.run_id,
                revision: study.revision.clone(),
                source_id: &source.id,
                digest: &source.digest,
            };
            pick.validate_key()?;
            pick.checked_excerpt(study, MAX_EXCERPT_BYTES)?;
            Some(source.id.as_str())
        })
        .collect()
}

pub(crate) fn current_on_page(
    session: &str,
    picks: Vec<(usize, EvidenceSelection<'_>)>,
) -> HashSet<usize> {
    let Some(dir) = aleph_protocol::paths::data_dir() else {
        return HashSet::new();
    };
    current_at(&dir.join("research.sqlite"), session, picks)
}

fn current_at(
    path: &Path,
    session: &str,
    mut picks: Vec<(usize, EvidenceSelection<'_>)>,
) -> HashSet<usize> {
    picks.retain(|(_, pick)| pick.session_key == session && pick.validate_key().is_some());
    if picks.is_empty() {
        return HashSet::new();
    }
    // Load each requested study once, retaining only one decoded body at a time.
    picks.sort_unstable_by_key(|(_, pick)| pick.study_id);
    Store::with_public_session(path, session, |db| {
        let mut current = HashSet::new();
        for group in picks.chunk_by(|a, b| a.1.study_id == b.1.study_id) {
            let Ok(study) = db.get(session, group[0].1.study_id) else {
                continue;
            };
            for (index, pick) in group {
                if pick.checked_excerpt(&study, MAX_EXCERPT_BYTES).is_some() {
                    current.insert(*index);
                }
            }
        }
        Ok(current)
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests;
