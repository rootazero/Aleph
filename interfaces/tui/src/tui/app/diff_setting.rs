//! Device-local transcript diff layout preference.

use std::path::Path;

use shared_ui_logic::transcript::DiffViewMode;

const FILE_NAME: &str = "tui-diff-view";

#[cfg_attr(test, allow(dead_code))]
fn load_at(root: &Path) -> DiffViewMode {
    std::fs::read_to_string(root.join(FILE_NAME))
        .ok()
        .as_deref()
        .and_then(|text| DiffViewMode::parse(text.trim()))
        .unwrap_or_default()
}

fn remember_at(root: &Path, mode: DiffViewMode) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(root.join(FILE_NAME), mode.as_str())
}

#[cfg(not(test))]
pub fn boot() -> DiffViewMode {
    aleph_protocol::paths::aleph_home()
        .as_deref()
        .map_or_else(DiffViewMode::default, load_at)
}

#[cfg(test)]
pub fn boot() -> DiffViewMode {
    DiffViewMode::default()
}

pub fn remember(mode: DiffViewMode) -> std::io::Result<()> {
    let root = aleph_protocol::paths::aleph_home().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no home directory for tui-diff-view",
        )
    })?;
    remember_at(&root, mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_mode_round_trips_with_missing_and_invalid_fallback() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(load_at(root.path()), DiffViewMode::Auto);
        for mode in [
            DiffViewMode::Auto,
            DiffViewMode::Unified,
            DiffViewMode::Split,
        ] {
            remember_at(root.path(), mode).unwrap();
            assert_eq!(load_at(root.path()), mode);
        }
        std::fs::write(root.path().join(FILE_NAME), "unknown").unwrap();
        assert_eq!(load_at(root.path()), DiffViewMode::Auto);
    }
}
