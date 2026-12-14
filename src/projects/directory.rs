//! Durable session selection, deliberately independent from the project catalog.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

pub const DIRECTORY_KEY: &str = "session_directory";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedDirectory {
    pub cwd: PathBuf,
    pub project_root: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryBinding {
    pub revision: u64,
    pub selection: Option<SelectedDirectory>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDirectory {
    pub revision: u64,
    pub selection: SelectedDirectory,
}

impl DirectoryBinding {
    pub fn from_custom(custom: &HashMap<String, Value>) -> Result<Self, String> {
        let Some(value) = custom.get(DIRECTORY_KEY) else {
            return Ok(Self::default());
        };
        let saved: Self =
            serde_json::from_value(value.clone()).map_err(|_| "invalid session directory")?;
        if saved.revision == 0
            || saved.selection.as_ref().is_some_and(|d| {
                !d.project_root.is_absolute() || !d.cwd.starts_with(&d.project_root)
            })
        {
            return Err("invalid session directory".into());
        }
        Ok(saved)
    }

    pub fn write_custom(&self, custom: &mut HashMap<String, Value>) -> Result<(), String> {
        let value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        custom.insert(DIRECTORY_KEY.into(), value);
        if let Some(selection) = &self.selection {
            custom.insert(
                "project_root".into(),
                Value::String(selection.cwd.display().to_string()),
            );
        } else {
            custom.remove("project_root");
        }
        Ok(())
    }

    pub fn into_run(self) -> Option<RunDirectory> {
        self.selection.map(|selection| RunDirectory {
            revision: self.revision,
            selection,
        })
    }
}

impl SelectedDirectory {
    pub fn available(&self) -> bool {
        resolve_directory(&self.cwd)
            .as_ref()
            .is_ok_and(|now| now == self)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DirectoryError {
    InvalidPath,
    Missing,
    NotDirectory,
    Denied,
    Unavailable,
}
impl DirectoryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPath => "invalid_path",
            Self::Missing => "not_found",
            Self::NotDirectory => "not_directory",
            Self::Denied => "permission_denied",
            Self::Unavailable => "unavailable",
        }
    }
}
impl From<io::Error> for DirectoryError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::NotADirectory => Self::NotDirectory,
            io::ErrorKind::PermissionDenied => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

fn linked_git_directory(marker: &Path) -> bool {
    fn read_link(path: &Path, prefix: &str) -> Option<PathBuf> {
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 8192 {
            return None;
        }
        let line = std::fs::read_to_string(path).ok()?;
        let target = line.strip_prefix(prefix)?.trim_end_matches(['\r', '\n']);
        if target.is_empty() || target.contains(['\r', '\n']) {
            return None;
        }
        Some(path.parent()?.join(target))
    }
    let Some(admin) = read_link(marker, "gitdir: ") else {
        return false;
    };
    if !admin.join("HEAD").is_file() {
        return false;
    }
    // Linked worktrees point back to their own marker. Submodules and
    // separate Git directories can legitimately have no backlink.
    let backlink = admin.join("gitdir");
    match backlink.symlink_metadata() {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        Ok(_) => read_link(&backlink, "")
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| p == marker),
        Err(_) => false,
    }
}

pub fn resolve_directory(path: &Path) -> Result<SelectedDirectory, DirectoryError> {
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err(DirectoryError::InvalidPath);
    }
    let cwd = path.canonicalize()?;
    if cwd.to_str().is_none() {
        return Err(DirectoryError::InvalidPath);
    }
    if !cwd.metadata()?.is_dir() {
        return Err(DirectoryError::NotDirectory);
    }
    std::fs::read_dir(&cwd)?;
    let project_root = cwd
        .ancestors()
        .find(|parent| {
            let marker = parent.join(".git");
            let Ok(meta) = marker.symlink_metadata() else {
                return false;
            };
            // Empty sandbox mount points do not establish a new working tree.
            (meta.is_dir() && marker.join("HEAD").is_file())
                || (meta.is_file() && linked_git_directory(&marker))
        })
        .unwrap_or(&cwd)
        .to_owned();
    Ok(SelectedDirectory { cwd, project_root })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_cas_legacy_hint_is_never_a_binding() {
        let mut custom =
            HashMap::from([("project_root".to_owned(), serde_json::json!("/tmp/old"))]);
        assert_eq!(
            DirectoryBinding::from_custom(&custom).unwrap(),
            DirectoryBinding::default()
        );
        let reset = DirectoryBinding {
            revision: 8,
            selection: None,
        };
        reset.write_custom(&mut custom).unwrap();
        assert!(!custom.contains_key("project_root"));
        assert_eq!(DirectoryBinding::from_custom(&custom).unwrap(), reset);
        custom.insert(
            "session_directory".into(),
            serde_json::json!({"revision":-1}),
        );
        assert!(DirectoryBinding::from_custom(&custom).is_err());
    }

    #[test]
    fn directory_cas_rejects_changed_nested_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let child = root.join("中文 project");
        std::fs::create_dir(&child).unwrap();
        let marker = root.join(".git");
        let admin = root.join("worktree admin");
        std::fs::write(&marker, "gitdir: worktree admin\n").unwrap();
        assert_eq!(resolve_directory(&child).unwrap().project_root, child);
        std::fs::create_dir(&admin).unwrap();
        assert_eq!(resolve_directory(&child).unwrap().project_root, child);
        std::fs::write(admin.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            admin.join("gitdir"),
            root.join("other/.git").to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(resolve_directory(&child).unwrap().project_root, child);
        std::fs::write(admin.join("gitdir"), "../.git\n").unwrap();
        assert_eq!(resolve_directory(&child).unwrap().project_root, root);
        std::fs::write(&marker, format!("gitdir: {}\r\n", admin.display())).unwrap();
        let selected = resolve_directory(&child).unwrap();
        assert_eq!(selected.cwd, child);
        assert_eq!(selected.project_root, root);
        // Linux sandbox mount points may leave an empty .git below a real repo.
        std::fs::create_dir(child.join(".git")).unwrap();
        assert!(selected.available());
        assert_eq!(resolve_directory(&child).unwrap().project_root, root);
        std::fs::write(child.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(!selected.available());
        assert_eq!(resolve_directory(&child).unwrap().project_root, child);
        assert!(resolve_directory(Path::new("relative")).is_err());
        assert!(resolve_directory(&root.join(".git")).is_err());
    }
}
