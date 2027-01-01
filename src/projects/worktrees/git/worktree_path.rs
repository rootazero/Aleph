use std::path::{Component, Path};

pub(crate) fn argument<'a>(root: &Path, path: &'a str) -> &'a str {
    if cfg!(windows) {
        windows_argument(root, path)
    } else {
        path
    }
}

// Git for Windows accepts a verbatim -C root but fails to create a verbatim destination.
// Keep the verified absolute path for storage and for every other checkout layout.
fn windows_argument<'a>(root: &Path, path: &'a str) -> &'a str {
    let Ok(relative) = Path::new(path).strip_prefix(root) else {
        return path;
    };
    let mut parts = relative.components();
    // Restrict the leaf to the character set used by create::name.
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Component::Normal(parent)), Some(Component::Normal(name)), None)
            if root.is_absolute()
                && parent == ".worktrees"
                && name
                    .to_str()
                    .is_some_and(|s| s.chars().all(|c| c.is_alphanumeric() || c == '-')) =>
        {
            relative.to_str().unwrap_or(path)
        }
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_worktrees_under_git_root_are_relative() {
        let root = std::env::current_dir().unwrap().join("中文 项目");
        let relative = Path::new(".worktrees").join("登录-0123abcd");
        let path = root.join(&relative);
        let path = path.to_str().unwrap();
        assert_eq!(windows_argument(&root, path), relative.to_str().unwrap());
        #[cfg(not(windows))]
        assert_eq!(argument(&root, path), path);

        #[cfg(not(windows))]
        for suffix in [".worktrees/..", ".worktrees/../other"] {
            let other = root.join(suffix);
            let path = other.to_str().unwrap();
            assert_eq!(windows_argument(&root, path), path);
        }
        for other in [
            root.clone(),
            root.join(".worktrees"),
            root.join("custom").join("task"),
            root.join(".worktrees").join("task."),
            root.join("nested").join(&relative),
            root.join(&relative).join("child"),
            root.with_file_name("sibling").join(&relative),
            relative,
        ] {
            let path = other.to_str().unwrap();
            assert_eq!(windows_argument(&root, path), path);
        }
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_worktree_argument_preserves_unmatched_paths() {
        let root = Path::new(r"\\?\C:\中文 项目");
        assert_eq!(
            argument(root, r"\\?\C:\中文 项目\.worktrees\登录-0123abcd"),
            r".worktrees\登录-0123abcd"
        );
        for path in [
            r"\\?\C:\中文 项目\.worktrees\..",
            r"\\?\C:\中文 项目\.worktrees\..\other",
            r"\\?\C:\中文 项目\.worktrees\task/../other",
            r"\\?\C:\中文 项目\.worktrees\task.",
            r"\\?\D:\中文 项目\.worktrees\task",
            r"C:\中文 项目\.worktrees\task",
        ] {
            assert_eq!(argument(root, path), path);
        }
    }
}
