//! Read-only reviews. A generation binds both list cursors and raw Git path identities.
use super::*;
use crate::sandbox::worktree::{git_command, resolve_commit};
use aleph_protocol::worktrees::{
    ChangeScope, WorktreeChanges, WorktreeChangesPage, WorktreeDiff, WorktreeDiffPage,
    WorktreeFile, WorktreeReviews,
};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, fs, process::Stdio, sync::Mutex};
use tokio::{io::AsyncReadExt, process::Command};

const FILE_PAGE: usize = 64;
const PATCH_LIMIT: usize = 256 * 1024;
const PATCH_PAGE: usize = 16 * 1024;

struct Entry {
    scope: ChangeScope,
    status: char,
    path: PathBuf,
    old: Option<PathBuf>,
}

impl Entry {
    fn sort_key(&self) -> (u8, &Path, char, Option<&Path>) {
        (
            self.scope as u8,
            &self.path,
            self.status,
            self.old.as_deref(),
        )
    }

    fn identity(&self, mut hash: Sha256) -> String {
        hash.update([self.scope as u8, self.status as u8]);
        if let Some(old) = &self.old {
            hash.update(old.as_os_str().as_encoded_bytes());
        }
        hash.update([0]);
        hash.update(self.path.as_os_str().as_encoded_bytes());
        hex::encode(hash.finalize())
    }

    fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.old.iter().chain([&self.path])
    }

    // Return the exact NUL-delimited names expected before this patch.
    fn tracked_patch_args(
        &self,
        cmd: &mut Command,
        files: &[Entry],
    ) -> Result<Vec<u8>, WorktreeError> {
        // Leave room for Git, the environment and encoded arguments on Windows.
        let mut expected_names = Vec::new();
        cmd.arg(format!("--diff-filter={}", self.status))
            .args(["--raw", "-z", "--patch", "--"]);
        let mut budget: usize = if cfg!(windows) { 12 * 1024 } else { 64 * 1024 };
        let mut add = |arg: std::ffi::OsString| -> Result<(), WorktreeError> {
            budget = budget
                .checked_sub(arg.len() + 1)
                .ok_or(WorktreeError::Conflict)?;
            cmd.arg(arg);
            Ok(())
        };
        for path in self.paths() {
            let mut include = std::ffi::OsString::from(":(literal)");
            include.push(path);
            add(include)?;
            // Literal pathspecs recurse. For a nested rename, exclude only the
            // competing descendants so Git cannot pair a sibling with the parent.
            if let Some(child) = self.paths().find(|p| *p != path && p.starts_with(path)) {
                for sibling in files
                    .iter()
                    .filter(|file| file.scope == self.scope && file.status != '?')
                    .flat_map(Entry::paths)
                    .filter(|p| *p != path && *p != child && p.starts_with(path))
                {
                    let mut exclude = std::ffi::OsString::from(":(exclude,literal)");
                    exclude.push(sibling);
                    add(exclude)?;
                }
            } else {
                let mut exclude = std::ffi::OsString::from(":(exclude,literal)");
                exclude.push(path);
                exclude.push("/");
                add(exclude)?;
            }
            expected_names.extend_from_slice(path.as_os_str().as_encoded_bytes());
            expected_names.push(0);
        }
        expected_names.push(0);
        Ok(expected_names)
    }
}

struct Patch {
    text: String,
    binary: bool,
    truncated: bool,
    lossy: bool,
}

pub(super) type ReviewCache = Mutex<VecDeque<Arc<Review>>>;

pub(super) struct Review {
    generation: String,
    head: String,
    files: Vec<Entry>,
    // Only retain the most recently opened patch per snapshot.
    patch: Mutex<Option<(usize, Arc<Patch>)>>,
}

fn command(root: &Path) -> Command {
    let mut cmd = git_command(root);
    cmd.args([
        "--no-optional-locks",
        "--no-literal-pathspecs",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ])
    .env("LC_ALL", "C")
    .kill_on_drop(true);
    cmd
}

async fn output(mut cmd: Command) -> Result<Vec<u8>, WorktreeError> {
    let result = cmd.output().await.map_err(|_| WorktreeError::Storage)?;
    if !result.status.success() {
        return Err(WorktreeError::Conflict);
    }
    Ok(result.stdout)
}

pub(super) fn raw_path(bytes: &[u8]) -> Result<PathBuf, WorktreeError> {
    #[cfg(unix)]
    let path = Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes));
    #[cfg(not(unix))]
    let path = Path::new(std::str::from_utf8(bytes).map_err(|_| WorktreeError::Conflict)?);
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(WorktreeError::Conflict);
    }
    Ok(path.to_owned())
}

fn display(path: &Path) -> String {
    let mut name = String::new();
    for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
        for ch in chunk.valid().chars() {
            match ch {
                '\\' => name.push_str("\\\\"),
                c if c.is_ascii_control() => name.push_str(&format!("\\x{:02x}", c as u8)),
                c if c.is_control() => name.extend(c.escape_unicode()),
                c => name.push(c),
            }
        }
        for byte in chunk.invalid() {
            name.push_str(&format!("\\x{byte:02x}"));
        }
    }
    name
}

// Never follow a worktree symlink when fingerprinting dirty entries. A tracked
// directory replaced by a link can still have deleted children in the index.
fn metadata(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, WorktreeError> {
    let mut full = root.to_owned();
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        full.push(part);
        match full.symlink_metadata() {
            Ok(meta) if parts.peek().is_none() => return Ok(Some(meta)),
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(WorktreeError::Conflict),
        }
    }
    Ok(None)
}

async fn generation(tree: &WorktreeSnapshot) -> Result<(String, String), WorktreeError> {
    let root = Path::new(&tree.path);
    let mut index = command(root);
    index.args(["ls-files", "--stage", "-z"]);
    let mut dirty = command(root);
    dirty.args([
        "ls-files",
        "--modified",
        "--others",
        "--exclude-standard",
        "-z",
    ]);
    let (head, index, dirty) =
        tokio::join!(resolve_commit(root, "HEAD"), output(index), output(dirty));
    let head = head.map_err(|_| WorktreeError::Conflict)?;
    let mut hash = Sha256::new();
    for key in [
        &tree.repository,
        &tree.id.0,
        &tree.path,
        &tree.base_commit,
        &head,
    ] {
        hash.update(key.as_bytes());
        hash.update([0]);
    }
    hash.update(tree.revision.0.to_le_bytes());
    let (index, dirty) = (index?, dirty?);
    let root = root.to_owned();
    // A checkout can have thousands of dirty entries. Keep their filesystem
    // metadata and the index digest off the async request executor.
    let key = tokio::task::spawn_blocking(move || fingerprint(hash, &root, index, dirty))
        .await
        .map_err(|_| WorktreeError::Storage)??;
    Ok((key, head))
}

fn fingerprint(
    mut hash: Sha256,
    root: &Path,
    index: Vec<u8>,
    dirty: Vec<u8>,
) -> Result<String, WorktreeError> {
    hash.update(Sha256::digest(index));
    hash.update(Sha256::digest(&dirty));
    for bytes in dirty.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        if let Some(meta) = metadata(root, &raw_path(bytes)?)? {
            hash.update([1]);
            hash.update(meta.len().to_le_bytes());
            let modified = meta.modified().map_err(|_| WorktreeError::Conflict)?;
            hash.update(format!("{modified:?}"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                hash.update(meta.ino().to_le_bytes());
                hash.update(meta.ctime().to_le_bytes());
                hash.update(meta.ctime_nsec().to_le_bytes());
            }
        } else {
            hash.update([0]);
        }
    }
    Ok(hex::encode(hash.finalize()))
}

fn diff_command(tree: &WorktreeSnapshot, head: &str, scope: ChangeScope) -> Command {
    let mut cmd = command(Path::new(&tree.path));
    cmd.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--find-renames",
    ]);
    match scope {
        ChangeScope::Cumulative => cmd.arg(&tree.base_commit),
        ChangeScope::Committed => cmd.args([&tree.base_commit, head]),
        ChangeScope::Staged => cmd.args(["--cached", head]),
        ChangeScope::Unstaged => &mut cmd,
        ChangeScope::Untracked => cmd.arg("--no-index"),
    };
    cmd
}

async fn entries(
    tree: &WorktreeSnapshot,
    head: &str,
    scope: ChangeScope,
) -> Result<Vec<Entry>, WorktreeError> {
    let mut cmd = diff_command(tree, head, scope);
    cmd.args(["--name-status", "-z", "--"]);
    let data = output(cmd).await?;
    let mut parts = data.split(|b| *b == 0);
    let mut files = Vec::new();
    while let Some(&status) = parts.next().and_then(|s| s.first()) {
        let mut path = || raw_path(parts.next().ok_or(WorktreeError::Conflict)?);
        let old = matches!(status, b'R' | b'C').then(&mut path).transpose()?;
        files.push(Entry {
            scope,
            status: status as char,
            old,
            path: path()?,
        });
    }
    Ok(files)
}

impl Review {
    async fn load(
        tree: &WorktreeSnapshot,
        generation: String,
        head: String,
    ) -> Result<Self, WorktreeError> {
        use ChangeScope::*;
        let mut others = command(Path::new(&tree.path));
        others.args(["ls-files", "--others", "--exclude-standard", "-z"]);
        let (mut files, committed, staged, unstaged, untracked) = tokio::try_join!(
            entries(tree, &head, Cumulative),
            entries(tree, &head, Committed),
            entries(tree, &head, Staged),
            entries(tree, &head, Unstaged),
            output(others)
        )?;
        let others = |scope| {
            untracked
                .split(|b| *b == 0)
                .filter(|b| !b.is_empty())
                .map(move |bytes| {
                    Ok(Entry {
                        scope,
                        status: '?',
                        old: None,
                        path: raw_path(bytes)?,
                    })
                })
                .collect::<Result<Vec<_>, WorktreeError>>()
        };
        files.extend(others(Cumulative)?);
        files.extend(committed);
        files.extend(staged);
        files.extend(unstaged);
        files.extend(others(Untracked)?);
        // Page boundaries must survive cache eviction and changes to diff.orderFile.
        files.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        Ok(Self {
            generation,
            head,
            files,
            patch: Mutex::default(),
        })
    }

    fn file_id(&self, index: usize) -> String {
        let hash = self.files[index].identity(Sha256::new().chain_update(&self.generation));
        format!("{hash}:{index}")
    }

    fn page(&self, request: &WorktreeChanges) -> Result<WorktreeChangesPage, WorktreeError> {
        let start = match &request.cursor {
            Some(cursor) => {
                let (generation, offset) = cursor
                    .split_once(':')
                    .ok_or(WorktreeError::InvalidRequest)?;
                if generation != self.generation {
                    return Err(WorktreeError::Conflict);
                }
                offset
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n < self.files.len())
                    .ok_or(WorktreeError::InvalidRequest)?
            }
            None => 0,
        };
        let end = (start + FILE_PAGE).min(self.files.len());
        let files = (start..end)
            .map(|i| {
                let entry = &self.files[i];
                WorktreeFile {
                    selection_key: entry
                        .identity(Sha256::new().chain_update(&request.id.0).chain_update([0])),
                    file_id: self.file_id(i),
                    scope: entry.scope,
                    status: entry.status.to_string(),
                    path: display(&entry.path),
                    old_path: entry.old.as_deref().map(display),
                }
            })
            .collect();
        Ok(WorktreeChangesPage {
            id: request.id.clone(),
            generation: self.generation.clone(),
            files,
            next_cursor: (end < self.files.len()).then(|| format!("{}:{end}", self.generation)),
        })
    }
}

pub(super) async fn review_patch(
    root: &Path,
    target: &str,
    source: &str,
    cursor: Option<usize>,
) -> Result<WorktreeReviews, WorktreeError> {
    let mut cmd = command(root);
    cmd.args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--patch",
        target,
        source,
        "--",
    ]);
    let patch = Patch::read_output(cmd, None, false, 2 * 1024 * 1024).await?;
    // The patch is one IPC string. Even six-byte JSON escapes fit the Web v1 frame.
    let (text, next_cursor) =
        patch.chunk(cursor, aleph_client::local_ipc::MAX_STRING_BYTES, 4096)?;
    Ok(WorktreeReviews {
        patch: Some(text.to_owned()),
        next_cursor,
        binary: patch.binary,
        lossy: patch.lossy,
        truncated: patch.truncated,
        ..Default::default()
    })
}

impl Patch {
    async fn read(
        tree: &WorktreeSnapshot,
        review: &Review,
        index: usize,
    ) -> Result<Self, WorktreeError> {
        let entry = &review.files[index];
        let untracked = entry.status == '?';
        let scope = if untracked {
            ChangeScope::Untracked
        } else {
            entry.scope
        };
        let mut cmd = diff_command(tree, &review.head, scope);
        let expected_names = if untracked {
            let meta =
                metadata(Path::new(&tree.path), &entry.path)?.ok_or(WorktreeError::Conflict)?;
            if !meta.is_file() && !meta.is_symlink() {
                return Err(WorktreeError::Conflict);
            }
            // A bare '-' is stdin for diff --no-index.
            cmd.args(["--patch", "--", "/dev/null"])
                .arg(Path::new(".").join(&entry.path));
            None
        } else {
            let names = entry.tracked_patch_args(&mut cmd, &[])?;
            match Self::read_output(cmd, Some(names), false, PATCH_LIMIT).await {
                Err(WorktreeError::Conflict)
                    if entry.old.as_ref().is_some_and(|old| {
                        old.starts_with(&entry.path) || entry.path.starts_with(old)
                    }) =>
                {
                    ()
                }
                result => return result,
            }
            // Only retry an ambiguous nested rename. Both attempts validate raw names.
            cmd = diff_command(tree, &review.head, scope);
            Some(entry.tracked_patch_args(&mut cmd, &review.files)?)
        };
        Self::read_output(cmd, expected_names, untracked, PATCH_LIMIT).await
    }

    async fn read_output(
        mut cmd: Command,
        expected_names: Option<Vec<u8>>,
        untracked: bool,
        patch_limit: usize,
    ) -> Result<Self, WorktreeError> {
        // The raw header contains modes, two object IDs, status and names.
        let limit = patch_limit + expected_names.as_ref().map_or(0, |names| 256 + names.len());
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| WorktreeError::Storage)?;
        let mut data = Vec::new();
        child
            .stdout
            .take()
            .ok_or(WorktreeError::Storage)?
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .await
            .map_err(|_| WorktreeError::Storage)?;
        if data.len() > limit {
            let _ = child.kill().await;
        } else {
            let status = child.wait().await.map_err(|_| WorktreeError::Storage)?;
            if !(status.success() || untracked && status.code() == Some(1)) {
                return Err(WorktreeError::Conflict);
            }
        }
        let mut data = data.as_slice();
        if let Some(expected_names) = expected_names {
            // --raw -z separates the records from the patch with an extra NUL.
            // Reject missing, mismatched or additional records before rendering.
            let end = data
                .iter()
                .position(|&b| b == 0)
                .ok_or(WorktreeError::Conflict)?;
            data = data[end + 1..]
                .strip_prefix(expected_names.as_slice())
                .ok_or(WorktreeError::Conflict)?;
        }
        let truncated = data.len() > patch_limit;
        let decoded = String::from_utf8_lossy(&data[..data.len().min(patch_limit)]);
        let lossy = matches!(decoded, std::borrow::Cow::Owned(_));
        let text = decoded.into_owned();
        let binary = text
            .lines()
            .any(|l| l.starts_with("Binary files ") || l == "GIT binary patch");
        Ok(Self {
            text,
            binary,
            truncated,
            lossy,
        })
    }

    fn chunk(
        &self,
        cursor: Option<usize>,
        bytes: usize,
        lines: usize,
    ) -> Result<(&str, Option<usize>), WorktreeError> {
        let start = cursor.unwrap_or(0);
        let remaining = self
            .text
            .get(start..)
            .ok_or(WorktreeError::InvalidRequest)?;
        let mut size = remaining.len().min(bytes);
        while !remaining.is_char_boundary(size) {
            size -= 1;
        }
        if let Some((pos, _)) = remaining[..size].match_indices('\n').nth(lines - 1) {
            size = pos + 1;
        } else if size < remaining.len() {
            if let Some(pos) = remaining[..size].rfind('\n') {
                size = pos + 1;
            }
        }
        Ok((
            &remaining[..size],
            (size < remaining.len()).then_some(start + size),
        ))
    }

    fn page(&self, request: &WorktreeDiff) -> Result<WorktreeDiffPage, WorktreeError> {
        let (patch, next_cursor) = self.chunk(request.cursor, PATCH_PAGE, 128)?;
        Ok(WorktreeDiffPage {
            id: request.id.clone(),
            generation: request.generation.clone(),
            file_id: request.file_id.clone(),
            patch: patch.to_owned(),
            binary: self.binary,
            truncated: self.truncated,
            next_cursor,
        })
    }
}

impl WorktreeService {
    async fn review_tree(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        if !authz::may_choose_worktree_directory() {
            return Err(WorktreeError::Forbidden);
        }
        let (tree, workspace) =
            terminal_workspace(&self.store, actor, id, authz::WorktreeAction::Read)?;
        self.check_private_path(actor, &workspace.cwd)?;
        if git::repository(&workspace.project_root).await? != Path::new(&tree.repository) {
            return Err(WorktreeError::Conflict);
        }
        git::verify(&workspace.project_root, &tree, false).await?;
        Ok(tree)
    }

    async fn review(
        &self,
        tree: &WorktreeSnapshot,
        expected: Option<&str>,
    ) -> Result<Arc<Review>, WorktreeError> {
        let (key, head) = generation(tree).await?;
        if expected.is_some_and(|g| g != key) {
            return Err(WorktreeError::Conflict);
        }
        if let Some(hit) = self
            .reviews
            .lock()
            .map_err(|_| WorktreeError::Storage)?
            .iter()
            .find(|r| r.generation == key)
            .cloned()
        {
            return Ok(hit);
        }
        let review = Arc::new(Review::load(tree, key, head).await?);
        if generation(tree).await?.0 != review.generation {
            return Err(WorktreeError::Conflict);
        }
        if review.files.len() <= 10_000 {
            let mut cache = self.reviews.lock().map_err(|_| WorktreeError::Storage)?;
            cache.retain(|r| r.generation != review.generation);
            cache.push_front(review.clone());
            cache.truncate(5);
        }
        Ok(review)
    }

    pub async fn changes(
        &self,
        actor: &str,
        request: &WorktreeChanges,
    ) -> Result<WorktreeChangesPage, WorktreeError> {
        let tree = self.review_tree(actor, &request.id).await?;
        if request.revision != tree.revision {
            return Err(WorktreeError::Conflict);
        }
        let review = self.review(&tree, None).await?;
        if self.review_tree(actor, &request.id).await? != tree {
            return Err(WorktreeError::Conflict);
        }
        review.page(request)
    }

    pub async fn diff(
        &self,
        actor: &str,
        request: &WorktreeDiff,
    ) -> Result<WorktreeDiffPage, WorktreeError> {
        let tree = self.review_tree(actor, &request.id).await?;
        let review = self.review(&tree, Some(&request.generation)).await?;
        let index = request
            .file_id
            .split_once(':')
            .and_then(|(_, offset)| offset.parse::<usize>().ok())
            .filter(|i| *i < review.files.len() && review.file_id(*i) == request.file_id)
            .ok_or(WorktreeError::InvalidRequest)?;
        let cached = review
            .patch
            .lock()
            .map_err(|_| WorktreeError::Storage)?
            .clone();
        let patch = if let Some((_, patch)) = cached.filter(|(i, _)| *i == index) {
            patch
        } else {
            let patch = Arc::new(Patch::read(&tree, &review, index).await?);
            if generation(&tree).await?.0 != review.generation {
                return Err(WorktreeError::Conflict);
            }
            *review.patch.lock().map_err(|_| WorktreeError::Storage)? =
                Some((index, patch.clone()));
            patch
        };
        if self.review_tree(actor, &request.id).await? != tree {
            return Err(WorktreeError::Conflict);
        }
        patch.page(request)
    }
}

#[cfg(test)]
#[test]
fn worktree_nested_rename_pathspec_budget() {
    let rename = Entry {
        scope: ChangeScope::Staged,
        status: 'R',
        path: "dir/new".into(),
        old: Some("dir".into()),
    };
    let files: Vec<_> = (0..4000)
        .map(|i| Entry {
            scope: ChangeScope::Staged,
            status: 'A',
            path: format!("dir/{i}{}", "x".repeat(600)).into(),
            old: None,
        })
        .collect();
    assert!(rename
        .tracked_patch_args(&mut Command::new("git"), &[])
        .is_ok());
    assert_eq!(
        rename.tracked_patch_args(&mut Command::new("git"), &files),
        Err(WorktreeError::Conflict)
    );
}
