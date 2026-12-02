//! Core-managed browser artifact paths.

use std::path::{Path, PathBuf};

const MANAGED_DIR: &str = "recordings";

/// Characters that are safe in a filename component of every supported
/// filesystem; everything else becomes `_`. Engine-chosen tab ids are
/// arbitrary strings, and a `/` must never become a directory.
///
/// `pub(crate)` since C3: `browser_qa`'s evidence paths
/// (`builtin_tools::browser_tools::qa`) share the rule — a second copy of
/// "what is safe in a filename" would drift (判据 §1).
pub(crate) fn sanitize_component(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The managed default: `~/.aleph/recordings/<profile>/<utc>-<tab_id>.<ext>`
/// (spec §3). Pure in its inputs; the Aleph home follows the one authoritative
/// rule (`ALEPH_HOME` override included), and if no home exists at all the
/// fallback is the temp dir rather than a panic — a machine with no HOME has
/// bigger problems, and a recording that lands in tmp says so in its receipt.
pub(crate) fn default_recording_path(profile: &str, tab_id: &str, ext: &str) -> PathBuf {
    let home = crate::utils::paths::get_config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("aleph"));
    let utc = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    home.join(MANAGED_DIR)
        .join(sanitize_component(profile))
        .join(format!("{utc}-{}.{ext}", sanitize_component(tab_id)))
}

/// Move aside for a real collision (`a.webm` → `a-2.webm`, `a-3.webm`, …) so a
/// second recording started within the same UTC second never clobbers the
/// first one's file. Existence is checked at START; host-owned files are never
/// overwritten silently (spec §3: 永不自动删, and never silently replaced).
///
/// `pub(crate)` since C3: `browser_qa`'s evidence screenshots share the
/// no-clobber rule.
pub(crate) fn uniquify(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 2..100 {
        let candidate = parent.join(format!("{stem}-{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path
}
