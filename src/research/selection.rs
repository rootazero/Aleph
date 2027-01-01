//! Read a single capture after the gateway authorizes the owner and canonical session.
use super::{
    capture::{canonical_web_locator, MAX_EXCERPT_BYTES},
    store::Store,
};
use std::path::Path;

pub(crate) struct EvidenceSelection<'a> {
    pub owner: &'a str,
    pub session_key: &'a str,
    pub study_id: &'a str,
    pub run_id: &'a str,
    pub revision: &'a str,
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

    fn read_at(&self, path: &Path, max_bytes: usize) -> Option<String> {
        let revision = self.revision.parse::<u64>().ok()?;
        if [
            self.owner,
            self.session_key,
            self.study_id,
            self.run_id,
            self.source_id,
        ]
        .iter()
        .any(|field| field.trim().is_empty())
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
        let study = Store::public_study(path, self.session_key, self.study_id).ok()?;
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
        Some(source.excerpt.clone())
    }
}

#[cfg(test)]
mod tests;
