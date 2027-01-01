use std::path::{Component, Path};

pub(crate) fn argument<'a>(root: &Path, path: &'a str) -> &'a str {
    if cfg!(windows) {
        windows_argument(root, path)
    } else {
        path
    }
}

// Git for Windows accepts a verbatim -C root but fails to create a verbatim destination.
// Only adapt the Git argument. The caller owns canonicalization and authorization.
fn windows_argument<'a>(root: &Path, path: &'a str) -> &'a str {
    let absolute = if let Some(drive) = path.strip_prefix(r"\\?\") {
        let [letter, b':', b'\\', ..] = drive.as_bytes() else {
            return path;
        };
        let tail = &drive[3..];
        if !letter.is_ascii_alphabetic() || !tail.split('\\').all(ordinary_component) {
            return path;
        }
        // Only create::name destinations qualify for the absolute fallback.
        let leaf = tail.rsplit('\\').next().unwrap_or_default();
        if managed_leaf(leaf) && drive.encode_utf16().count() < 260 {
            drive
        } else {
            path
        }
    } else {
        path
    };
    let Ok(relative) = Path::new(path).strip_prefix(root) else {
        return absolute;
    };
    let mut parts = relative.components();
    // Restrict the leaf to the character set used by create::name.
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Component::Normal(parent)), Some(Component::Normal(name)), None)
            if root.is_absolute()
                && parent == ".worktrees"
                && name
                    .to_str()
                    .is_some_and(|s| slug_characters(s) && ordinary_component(s)) =>
        {
            relative.to_str().unwrap_or(path)
        }
        _ => absolute,
    }
}

fn managed_leaf(leaf: &str) -> bool {
    let Some((stem, id)) = leaf.rsplit_once('-') else {
        return false;
    };
    !stem.is_empty()
        && slug_characters(stem)
        && id.len() == 8
        && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn slug_characters(s: &str) -> bool {
    s.chars().all(|c| c.is_alphanumeric() || c == '-')
}

fn ordinary_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part.eq_ignore_ascii_case(".git")
        || part
            .chars()
            .any(|c| c.is_control() || r#"<>:"/|?*"#.contains(c))
        || crate::utils::paths::is_windows_reserved_name(part)
    {
        return false;
    }
    // Additional device aliases recognized by Windows or excluded by create::parent.
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "LPT0"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    )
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

    #[test]
    fn verified_nested_and_custom_destinations_use_absolute_drive_paths() {
        let root = Path::new(r"\\?\C:\中文 项目");
        for ordinary in [
            r"C:\中文 项目\apps\中 [a] !\.worktrees\登录-0123abcd",
            r"C:\任务 根\登录-0123abcd",
            r"D:\custom.dir\task-12345678",
        ] {
            let path = format!(r"\\?\{ordinary}");
            assert_eq!(windows_argument(root, &path), ordinary);
            #[cfg(not(windows))]
            assert_eq!(argument(root, &path), path);
        }
    }

    #[test]
    fn unsafe_windows_destinations_are_never_shortened() {
        let root = Path::new(r"\\?\C:\repo");
        for parent in [
            r"\\?\UNC\host\share",
            r"\\.\C:\dir",
            r"\\?\C:relative",
            r"\\?\中:\dir",
            r"\\?\1:\dir",
            r"\\?\C:\repo\..",
            r"\\?\C:\repo\.",
            r"\\?\C:\repo\\dir",
            r"\\?\C:\dir/other",
            r"\\?\C:\dir.",
            r"\\?\C:\dir ",
            r"\\?\C:\dir:stream",
            r"\\?\C:\a*b",
            r"\\?\C:\NUL.txt",
            r"\\?\C:\con .txt",
            r"\\?\C:\COM¹",
            r"\\?\C:\Lpt0",
            r"\\?\C:\CONOUT$",
            r"\\?\C:\CONIN$",
            r"\\?\C:\.git",
            r"..\dir",
        ] {
            let path = format!(r"{parent}\task-12345678");
            assert_eq!(windows_argument(root, &path), path);
        }
        for path in [
            r"\\?\D:\中文 项目\.worktrees\task",
            r"\\?\C:\任务 根\task-zzzzzzzz",
            r"C:\任务 根\task-12345678",
        ] {
            assert_eq!(windows_argument(root, path), path);
        }
        let long = format!(r"\\?\C:\{}\task-12345678", "x".repeat(245));
        assert_eq!(windows_argument(root, &long), long);
        for leaf in ["NUL", "COM1", "task.", "task ", ".."] {
            let path = format!(r"\\?\C:\repo\.worktrees\{leaf}");
            assert_eq!(windows_argument(root, &path), path);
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
