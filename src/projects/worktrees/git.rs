mod worktree_path;
pub(super) use worktree_path::argument as worktree_argument;

use super::*;
use crate::projects::directory::linked_git_admin;
use crate::sandbox::worktree::{git_command, resolve_commit};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    process::Output,
};

pub(super) fn text(path: &Path) -> Result<&str, WorktreeError> {
    path.to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or(WorktreeError::InvalidRequest)
}

#[cfg(windows)]
fn same_path(path: &Path, resolved: &Path) -> bool {
    use std::path::{Component, Prefix};

    if path == resolved {
        return true;
    }
    // canonicalize returns verbatim paths. Only the drive or UNC prefix may differ.
    let (mut input, mut actual) = (path.components(), resolved.components());
    let (Some(Component::Prefix(a)), Some(Component::Prefix(b))) = (input.next(), actual.next())
    else {
        return false;
    };
    let same_volume = match (a.kind(), b.kind()) {
        (Prefix::Disk(x), Prefix::VerbatimDisk(y)) => x == y,
        (Prefix::UNC(host, share), Prefix::VerbatimUNC(server, name)) => {
            host == server && share == name
        }
        _ => false,
    };
    same_volume && input.eq(actual)
}

#[cfg(not(windows))]
fn same_path(path: &Path, resolved: &Path) -> bool {
    path == resolved
}

pub(super) fn canonical(path: &Path) -> Result<PathBuf, WorktreeError> {
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(WorktreeError::InvalidRequest);
    }
    text(path)?;
    let resolved = path
        .canonicalize()
        .map_err(|_| WorktreeError::InvalidRequest)?;
    if !same_path(path, &resolved) {
        return Err(WorktreeError::InvalidRequest);
    }
    Ok(resolved)
}

fn check_admin_directory(common: &Path) -> Result<(), WorktreeError> {
    let admin = common.join("worktrees");
    if !absent(&admin) {
        canonical(&admin)?;
    }
    Ok(())
}

pub(super) fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn command(root: &Path, args: &[&str]) -> tokio::process::Command {
    let mut cmd = git_command(root);
    cmd.args(["-c", "core.hooksPath=/dev/null", "--literal-pathspecs"])
        .args(args);
    cmd
}

pub(super) async fn mutate(
    root: &Path,
    args: &[&str],
    lease: Option<&File>,
) -> Result<(), WorktreeError> {
    let mut cmd = command(root, args);
    // These commands need no input. On Unix the inherited descriptor keeps the
    // flock alive even if Core exits while Git is still modifying the checkout.
    if let Some(lease) = lease {
        cmd.stdin(lease.try_clone().map_err(|_| WorktreeError::Storage)?);
    }
    let output = cmd.output().await.map_err(|_| WorktreeError::Storage)?;
    output
        .status
        .success()
        .then_some(())
        .ok_or(WorktreeError::Conflict)
}

pub(super) async fn run(root: &Path, args: &[&str]) -> Result<Output, WorktreeError> {
    command(root, args)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| WorktreeError::Storage)
}

async fn checkout_output(root: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let out = run(root, args).await?;
    out.status
        .success()
        .then_some(out.stdout)
        .ok_or(WorktreeError::Conflict)
}

pub(super) async fn checked(root: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let out = run(root, args).await?;
    if !out.status.success() {
        return Err(WorktreeError::InvalidRequest);
    }
    String::from_utf8(out.stdout)
        .map(|s| s.trim_end_matches(['\n', '\r']).to_owned())
        .map_err(|_| WorktreeError::InvalidRequest)
}

pub(super) async fn repository(root: &Path) -> Result<PathBuf, WorktreeError> {
    let info = checked(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    )
    .await?;
    let mut lines = info.lines();
    let mut path = || {
        Path::new(lines.next().ok_or(WorktreeError::InvalidRequest)?)
            .canonicalize()
            .map_err(|_| WorktreeError::InvalidRequest)
    };
    if path()? != root {
        return Err(WorktreeError::InvalidRequest);
    }
    let common = path()?;
    if lines.next().is_some() || !common.is_dir() {
        return Err(WorktreeError::InvalidRequest);
    }
    check_admin_directory(&common)?;
    Ok(common)
}

async fn branch_ref(root: &Path, name: &str) -> Result<String, WorktreeError> {
    let short = name.strip_prefix("refs/heads/").unwrap_or(name);
    if short.starts_with(['-', '/']) || short.starts_with("refs/") || short == "HEAD" {
        return Err(WorktreeError::InvalidRequest);
    }
    let reference = format!("refs/heads/{short}");
    checked(root, &["check-ref-format", &reference]).await?;
    Ok(reference)
}

// Let the ref volume resolve aliases. The checkout's core.ignoreCase can differ.
fn check_branch_path(mut path: PathBuf, short: &str) -> Result<(), WorktreeError> {
    for component in short.split('/') {
        path.push(component);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(WorktreeError::Conflict),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(WorktreeError::Storage),
        }
    }
    // Git can replace an empty directory, but a descendant blocks the new ref.
    let mut entries = fs::read_dir(path).map_err(|_| WorktreeError::Storage)?;
    match entries.next() {
        None => Ok(()),
        Some(_) => Err(WorktreeError::Conflict),
    }
}

pub(super) async fn new_branch(
    root: &Path,
    common: &Path,
    name: &str,
) -> Result<String, WorktreeError> {
    let reference = branch_ref(root, name).await?;
    let short = reference.trim_start_matches("refs/heads/");
    let heads = common.join("refs/heads");
    // Reftable uses a placeholder file here. Packing loose refs leaves their logs.
    if !heads.is_file() {
        check_branch_path(heads, short)?;
        check_branch_path(common.join("logs/refs/heads"), short)?;
    }

    // Include packed refs and reftable entries. Unrelated names need not be UTF-8.
    let top = short.split('/').next().unwrap_or_default();
    let namespace = format!("refs/heads/{top}");
    let branches = run(root, &["for-each-ref", "--format=%(refname)", &namespace]).await?;
    if !branches.status.success() {
        return Err(WorktreeError::InvalidRequest);
    }
    let contains = |a: &[u8], b: &[u8]| {
        a.strip_prefix(b)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(b"/"))
    };
    let target = reference.as_bytes();
    if branches
        .stdout
        .split(|&b| b == b'\n')
        .any(|name| contains(name, target) || contains(target, name))
    {
        return Err(WorktreeError::Conflict);
    }
    Ok(reference)
}

pub(super) async fn base(
    root: &Path,
    input: &CreateWorktree,
) -> Result<(String, String, Option<String>), WorktreeError> {
    let base = input.base_ref.as_deref().unwrap_or("HEAD");
    if base.is_empty() || base.starts_with('-') || base.chars().any(char::is_control) {
        return Err(WorktreeError::InvalidRequest);
    }
    let symbolic = checked(
        root,
        &[
            "rev-parse",
            "--verify",
            "--symbolic-full-name",
            "--end-of-options",
            base,
        ],
    )
    .await?;
    let reference = if symbolic.is_empty() {
        base.to_owned()
    } else {
        symbolic
    };
    let commit = resolve_commit(root, &reference)
        .await
        .map_err(|_| WorktreeError::InvalidRequest)?;
    let target = match &input.merge_target {
        Some(target) => {
            let target = branch_ref(root, target).await?;
            checked(root, &["show-ref", "--verify", "--quiet", &target]).await?;
            Some(target)
        }
        None if reference.starts_with("refs/heads/") => Some(reference.clone()),
        None => None,
    };
    Ok((reference, commit, target))
}

pub(super) async fn check_subdirectory(
    workspace: &SelectedDirectory,
    commit: &str,
) -> Result<(), WorktreeError> {
    let root = &workspace.project_root;
    let relative = workspace
        .cwd
        .strip_prefix(root)
        .map_err(|_| WorktreeError::InvalidRequest)?;
    if !relative.as_os_str().is_empty() {
        let path = text(relative)?.replace(std::path::MAIN_SEPARATOR, "/");
        if checked(root, &["cat-file", "-t", &format!("{commit}:{path}")]).await? != "tree" {
            return Err(WorktreeError::InvalidRequest);
        }
    }
    Ok(())
}

fn folded_path(path: &Path) -> PathBuf {
    use unicode_normalization::UnicodeNormalization;
    path.iter()
        .map(|part| match part.to_str() {
            Some(text) => std::ffi::OsString::from(
                text.nfd()
                    .flat_map(char::to_lowercase)
                    .nfd()
                    .collect::<String>(),
            ),
            None => part.to_owned(),
        })
        .collect()
}

fn directory_handle(path: &Path) -> Result<Option<same_file::Handle>, WorktreeError> {
    match path.metadata() {
        Ok(meta) if meta.is_dir() => same_file::Handle::from_path(path)
            .map(Some)
            .map_err(|_| WorktreeError::Conflict),
        Ok(_) => Ok(None),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        #[cfg(target_os = "macos")]
        Err(e) if e.raw_os_error() == Some(libc::EILSEQ) && path.to_str().is_none() => Ok(None),
        Err(_) => Err(WorktreeError::Conflict),
    }
}

fn check_entries(root: &Path, protected: &[PathBuf], entries: &[u8]) -> Result<(), WorktreeError> {
    use std::collections::HashSet;
    let mut checkouts = HashSet::new();
    let mut parents = HashSet::new();
    for checkout in protected {
        if let Some(handle) = directory_handle(&root.join(checkout))? {
            checkouts.insert(handle);
        }
        for parent in checkout.ancestors().skip(1) {
            if let Some(handle) = directory_handle(&root.join(parent))? {
                parents.insert(handle);
            }
        }
    }
    let folded: Vec<_> = protected.iter().map(|p| folded_path(p)).collect();
    let mut checked_dirs = HashSet::new();
    for entry in entries.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        // Both ls-files --stage and ls-tree separate the mode and object metadata
        // from the raw path at the first tab. Tabs in the path are significant.
        let tab = entry
            .iter()
            .position(|&b| b == b'\t')
            .ok_or(WorktreeError::Conflict)?;
        let symlink = entry.starts_with(b"120000 ");
        let path = changes::raw_path(&entry[tab + 1..])?;
        let key = folded_path(&path);
        if folded
            .iter()
            .any(|p| key.starts_with(p) || p.starts_with(&key))
        {
            return Err(WorktreeError::Conflict);
        }
        // Volume-specific aliases can escape Unicode folding. Compare actual directories,
        // including a leaf that would replace a parent of a managed checkout.
        let mut prefix = root.to_owned();
        let mut parts = path.iter().peekable();
        while let Some(part) = parts.next() {
            prefix.push(part);
            let leaf = parts.peek().is_none();
            if !leaf && !checked_dirs.insert(prefix.clone()) {
                continue;
            }
            // Git replaces a tracked symlink itself, without traversing its target.
            // An intermediate link can jump into another checkout's subdirectory.
            if (!leaf || symlink) && prefix.is_symlink() {
                if leaf {
                    continue;
                }
                return Err(WorktreeError::Conflict);
            }
            if let Some(handle) = directory_handle(&prefix)? {
                if checkouts.contains(&handle) || (leaf && parents.contains(&handle)) {
                    return Err(WorktreeError::Conflict);
                }
            }
        }
    }
    Ok(())
}

// Inspect leaf entries, including symlinks and gitlinks. A pathspec for a checkout
// alone misses a file that replaces one of its parent directories.
pub(super) async fn protect_checkouts(
    root: &Path,
    commit: &str,
    records: &[[String; 4]],
) -> Result<(), WorktreeError> {
    let protected: Vec<_> = records
        .iter()
        .filter_map(|[_, path, _, _]| Path::new(path).strip_prefix(root).ok().map(Path::to_owned))
        .collect();
    if protected.is_empty() {
        return Ok(());
    }
    for args in [
        &["ls-files", "--stage", "-z"][..],
        &["ls-tree", "-r", "-z", commit],
    ] {
        let entries = checkout_output(root, args).await?;
        let root = root.to_owned();
        let paths = protected.clone();
        tokio::task::spawn_blocking(move || check_entries(&root, &paths, &entries))
            .await
            .map_err(|_| WorktreeError::Storage)??;
    }
    Ok(())
}

pub(super) async fn untracked(root: &Path, path: &Path, commit: &str) -> Result<(), WorktreeError> {
    let Ok(relative) = path.strip_prefix(root) else {
        return Ok(());
    };
    let relative = text(relative)?;
    for args in [
        &["ls-files", "-z", "--", relative][..],
        &["ls-tree", "-z", commit, "--", relative],
    ] {
        if !checkout_output(root, args).await?.is_empty() {
            return Err(WorktreeError::Conflict);
        }
    }
    Ok(())
}

pub(super) async fn lock_refs(tree: &WorktreeSnapshot) -> Result<File, WorktreeError> {
    lock(Path::new(&tree.repository).join("aleph-refs.lock")).await
}

pub(super) async fn lock(path: PathBuf) -> Result<File, WorktreeError> {
    let file = tokio::task::spawn_blocking(move || {
        if !absent(&path) && !path.symlink_metadata()?.is_file() {
            return Err(std::io::Error::from(ErrorKind::InvalidInput));
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)
    })
    .await
    .map_err(|_| WorktreeError::Storage)?
    .map_err(|_| WorktreeError::Storage)?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await
            }
            Err(_) => return Err(WorktreeError::Storage),
        }
    }
}

pub(super) async fn exclude(
    root: &Path,
    common: &Path,
    parent: &Path,
) -> Result<(), WorktreeError> {
    let relative = parent
        .strip_prefix(root)
        .map_err(|_| WorktreeError::InvalidRequest)?;
    let directory = format!(
        "{}/",
        text(relative)?.replace(std::path::MAIN_SEPARATOR, "/")
    );
    let _guard = lock(common.join("aleph-exclude.lock")).await?;
    let info = common.join("info");
    if absent(&info) {
        fs::create_dir_all(&info).map_err(|_| WorktreeError::Storage)?;
    }
    canonical(&info)?;
    let file = info.join("exclude");
    if !absent(&file) && !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(WorktreeError::Storage);
    }
    let ignored = || async {
        // check-ignore does not support literal pathspec magic.
        let status = git_command(root)
            .args(["check-ignore", "-q", "--", &directory])
            .output()
            .await
            .map_err(|_| WorktreeError::Storage)?
            .status;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(WorktreeError::Storage),
        }
    };
    if ignored().await? {
        return Ok(());
    }
    let mut rule = String::from("/");
    for c in directory.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            rule.push('\\');
        }
        rule.push(c);
    }
    let mut output = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .map_err(|_| WorktreeError::Storage)?;
    let contents = fs::read(file).map_err(|_| WorktreeError::Storage)?;
    if contents
        .split(|b| *b == b'\n')
        .any(|s| s == rule.as_bytes())
    {
        return Err(WorktreeError::Storage);
    }
    if !contents.is_empty() && contents.last() != Some(&b'\n') {
        rule.insert(0, '\n');
    }
    writeln!(output, "{rule}").map_err(|_| WorktreeError::Storage)?;
    if !ignored().await? {
        return Err(WorktreeError::Storage);
    }
    Ok(())
}

pub(super) async fn add(root: &Path, tree: &WorktreeSnapshot) -> Result<(), WorktreeError> {
    let branch = tree
        .branch
        .strip_prefix("refs/heads/")
        .ok_or(WorktreeError::InvalidRequest)?;
    let common = Path::new(&tree.repository);
    let path = Path::new(&tree.path);
    let _refs = lock_refs(tree).await?;
    new_branch(root, common, branch).await?;
    canonical(path.parent().ok_or(WorktreeError::InvalidRequest)?)?;
    if !absent(path) {
        return Err(WorktreeError::Conflict);
    }
    check_admin_directory(common)?;
    checked(
        root,
        &[
            "worktree",
            "add",
            "--lock",
            "--reason",
            &format!("aleph:{}", tree.id.0),
            "-b",
            branch,
            "--",
            worktree_argument(root, &tree.path),
            &tree.base_commit,
        ],
    )
    .await?;
    Ok(())
}

fn marker_matches(path: &Path, expected: &str) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 256)
        && fs::read_to_string(path).is_ok_and(|s| s.trim_end() == expected)
}

/// Git may append a number to an admin directory when checkout names collide.
fn collect_private_admins(
    paths: &mut Vec<String>,
    admins: &Path,
    marker: &Path,
    id: &str,
) -> Result<(), WorktreeError> {
    if let Some(admin) = linked_git_admin(marker, true)
        .and_then(|dir| dir.canonicalize().ok())
        .filter(|dir| dir.parent() == Some(admins))
    {
        paths.push(text(&admin)?.to_owned());
        return Ok(());
    }
    // A missing or broken checkout still has private logs and an index.
    let entries = match fs::read_dir(admins) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(WorktreeError::Storage),
    };
    for entry in entries {
        let entry = entry.map_err(|_| WorktreeError::Storage)?;
        let kind = entry.file_type().map_err(|_| WorktreeError::Storage)?;
        if !kind.is_dir() {
            continue;
        }
        let admin = entry.path();
        if marker_matches(&admin.join("aleph-worktree"), id)
            || marker_matches(&admin.join("locked"), &format!("aleph:{id}"))
        {
            paths.push(text(&admin)?.to_owned());
        }
    }
    Ok(())
}

impl ProjectStore {
    /// Keep the shared repository readable even when a private checkout disappears.
    pub(crate) fn private_worktree_paths(
        &self,
        actor: Option<&str>,
    ) -> Result<Vec<String>, WorktreeError> {
        let mut paths = Vec::new();
        for [id, path, repository, branch] in self.private_worktree_records(actor)? {
            let common = Path::new(&repository);
            paths.push(text(&common.join(format!("aleph-{id}.lock")))?.to_owned());
            // Use the registered full ref, including custom names, and its reflog.
            for file in [common.join(&branch), common.join("logs").join(&branch)] {
                let file = file.display().to_string();
                paths.push(format!("{file}.lock"));
                paths.push(file);
            }
            let admins = common.join("worktrees");
            let marker = Path::new(&path).join(".git");
            paths.push(path);
            if collect_private_admins(&mut paths, &admins, &marker, &id).is_err() {
                // Fail closed locally without blocking unrelated projects or shared Git files.
                paths.push(text(&admins)?.to_owned());
            }
        }
        Ok(paths)
    }
}

pub(super) async fn worktree_list(root: &Path) -> Result<Vec<u8>, WorktreeError> {
    checkout_output(root, &["worktree", "list", "--porcelain", "-z"]).await
}

pub(super) async fn verify(
    root: &Path,
    tree: &WorktreeSnapshot,
    pending: bool,
) -> Result<(), WorktreeError> {
    let path = Path::new(&tree.path);
    canonical(path)?;
    let admin = linked_git_admin(&path.join(".git"), true).ok_or(WorktreeError::Conflict)?;
    let admin = admin.canonicalize().map_err(|_| WorktreeError::Conflict)?;
    if admin.parent() != Some(Path::new(&tree.repository).join("worktrees").as_path())
        || !admin.join("index").is_file()
        || repository(path).await? != Path::new(&tree.repository)
    {
        return Err(WorktreeError::Conflict);
    }
    let list = worktree_list(root).await?;
    // Decode only a matching path. Other checkouts may contain arbitrary bytes.
    let mut fields = list.split(|b| *b == 0);
    let mut found = false;
    while let Some(first) = fields.next() {
        let matches = first
            .strip_prefix(b"worktree ")
            .and_then(|raw| std::str::from_utf8(raw).ok())
            .is_some_and(|s| Path::new(s).canonicalize().as_deref().ok() == Some(path));
        let mut branch = false;
        let mut head = false;
        for field in fields.by_ref().take_while(|field| !field.is_empty()) {
            branch |= field.strip_prefix(b"branch ") == Some(tree.branch.as_bytes());
            head |= field.strip_prefix(b"HEAD ") == Some(tree.base_commit.as_bytes());
        }
        if matches {
            found = branch && (!pending || head);
            break;
        }
    }
    if !found {
        return Err(WorktreeError::Conflict);
    }
    // Git writes this reason during add. A crash before SQLite commits must never
    // turn an unrelated checkout with a matching path and branch into our own.
    let locked = admin.join("locked");
    let marker = admin.join("aleph-worktree");
    let ours = pending && marker_matches(&locked, &format!("aleph:{}", tree.id.0));
    if ours && absent(&marker) {
        File::create_new(&marker)
            .and_then(|mut f| f.write_all(tree.id.0.as_bytes()))
            .map_err(|_| WorktreeError::Storage)?;
    }
    if !marker_matches(&marker, &tree.id.0) {
        return Err(WorktreeError::Conflict);
    }
    if ours {
        let destination = worktree_argument(root, &tree.path);
        checked(root, &["worktree", "unlock", "--", destination]).await?;
    }
    Ok(())
}
