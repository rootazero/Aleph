//! Cold-start projection of build-time official Skills metadata into Hub entries.
//!
//! The `aleph-hub` slot remains browsable offline. The remote fetch later
//! replaces it wholesale. Bundled manifests are parsed only at build time for
//! this projection, leaving runtime Skill discovery to the companion.

use crate::bundled::OFFICIAL_SKILLS_REPO;
use crate::hub::types::{ExtensionEntry, ExtensionKind, InstallSpec};

const BUNDLED_INDEX: &[(&str, &str, &str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/official_skills_index.rs"));

fn project_skill(directory: &str, id: &str, name: &str, description: &str) -> ExtensionEntry {
    let spec = InstallSpec::GitDir {
        git_url: OFFICIAL_SKILLS_REPO.to_string(),
        subdir: Some(directory.to_string()),
        git_ref: None,
        sha256: None,
    };
    super::official_plugins::aleph_hub_official_entry(
        ExtensionKind::Skill,
        id,
        name.to_string(),
        description.to_string(),
        OFFICIAL_SKILLS_REPO,
        None,
        spec,
    )
}

/// Project the build-time index. An absent submodule yields an empty catalog.
pub fn primer_entries() -> Vec<ExtensionEntry> {
    BUNDLED_INDEX
        .iter()
        .map(|&(directory, id, name, description)| project_skill(directory, id, name, description))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // Dropped from the parent's imports by cea4632b3 as production-unused —
    // but the assertions below read them. Test-only, on purpose.
    use crate::hub::types::{ExtensionCategory, TrustTier};

    #[test]
    fn project_skill_yields_official_aleph_hub_entry() {
        let e = project_skill("pdf-tools-dir", "pdf-tools", "PDF Tools", "Work with PDFs.");
        assert_eq!(e.id, "aleph-hub:pdf-tools");
        assert_eq!(e.kind, ExtensionKind::Skill);
        assert_eq!(e.category, ExtensionCategory::Other);
        assert_eq!(e.trust_tier, TrustTier::Official);
        assert_eq!(e.source_id, "aleph-hub");
        assert_eq!(e.via.as_deref(), Some("aleph-hub"));
        assert_eq!(e.name, "PDF Tools");
        assert!(!e.installed);
        match e.install_spec.unwrap() {
            InstallSpec::GitDir {
                git_url,
                subdir,
                git_ref,
                sha256,
            } => {
                assert_eq!(git_url, OFFICIAL_SKILLS_REPO);
                assert_eq!(subdir.as_deref(), Some("pdf-tools-dir"));
                assert!(git_ref.is_none() && sha256.is_none());
            }
            other => panic!("expected GitDir, got {other:?}"),
        }
        assert!(!e.requires_config);
    }

    #[test]
    fn primer_entries_tolerates_absent_bundle() {
        // The skills submodule may be empty in dev/CI; primer_entries must not
        // panic, and whatever it returns must be well-formed official skills.
        let entries = primer_entries();
        for e in &entries {
            assert_eq!(e.kind, ExtensionKind::Skill);
            assert_eq!(e.trust_tier, TrustTier::Official);
            assert!(e.id.starts_with("aleph-hub:"));
        }
    }
}
