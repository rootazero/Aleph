//! Files observed during one synchronous package parse.
//!
//! The reader records inputs before use, including absent paths and directories
//! whose entries are enumerated. The existing component parsers also run outside
//! package ingestion, so recording is scoped to the synchronous parse on this
//! thread and ends before control returns to the caller.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, ReadDir};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use sha2::{Digest, Sha256};

use super::manifest_cache::FileStamp;

type JsonInput = Rc<Result<serde_json::Value, serde_json::Error>>;

#[derive(Debug, PartialEq, Eq)]
struct PathStamp {
    entry: Result<(FileStamp, fs::FileType), ErrorKind>,
    target: Option<Result<(FileStamp, fs::FileType), ErrorKind>>,
}

impl PathStamp {
    fn read(path: &Path) -> Self {
        #[cfg(test)]
        super::bench::count(|counts| counts.metadata += 1);
        match fs::symlink_metadata(path) {
            Ok(meta) => Self {
                entry: Ok((FileStamp::from_metadata(&meta), meta.file_type())),
                target: meta.is_symlink().then(|| {
                    #[cfg(test)]
                    super::bench::count(|counts| counts.metadata += 1);
                    fs::metadata(path)
                        .map(|meta| (FileStamp::from_metadata(&meta), meta.file_type()))
                        .map_err(|error| error.kind())
                }),
            },
            Err(error) => Self {
                entry: Err(error.kind()),
                target: None,
            },
        }
    }

    fn file_type(&self, follow: bool) -> Option<fs::FileType> {
        let stamp = if follow {
            self.target.as_ref().unwrap_or(&self.entry)
        } else {
            &self.entry
        };
        stamp.as_ref().ok().map(|(_, kind)| *kind)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ContentStamp {
    len: u64,
    digest: [u8; 32],
}

impl ContentStamp {
    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            digest: Sha256::digest(bytes).into(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct SourceObservations {
    paths: HashMap<PathBuf, PathStamp>,
    canonical: HashMap<PathBuf, Result<PathBuf, ErrorKind>>,
    // None means different versions contributed to a single parse.
    contents: HashMap<PathBuf, Option<ContentStamp>>,
}

impl SourceObservations {
    pub(super) fn confined_to(&self, root: &Path) -> bool {
        self.paths.iter().all(|(path, stamp)| {
            stamp.file_type(true).is_none()
                || path
                    .canonicalize()
                    .is_ok_and(|target| target.starts_with(root))
        })
    }
    pub(super) fn verify(&self) -> anyhow::Result<()> {
        self.verify_under(None)
    }

    pub(super) fn verify_under(&self, root: Option<&Path>) -> anyhow::Result<()> {
        for (path, before) in &self.paths {
            anyhow::ensure!(
                PathStamp::read(path) == *before,
                "Plugin input changed while reading {}",
                path.display()
            );
        }
        for (path, before) in &self.canonical {
            #[cfg(test)]
            super::bench::count(|counts| counts.canonicalizations += 1);
            anyhow::ensure!(
                fs::canonicalize(path).map_err(|error| error.kind()) == *before,
                "Plugin path changed while reading {}",
                path.display()
            );
        }
        for (path, expected) in &self.contents {
            let Some(expected) = expected else {
                anyhow::bail!("Plugin input changed while reading {}", path.display());
            };
            let target: std::borrow::Cow<'_, Path> = match root {
                Some(_) => {
                    #[cfg(test)]
                    super::bench::count(|counts| counts.canonicalizations += 1);
                    fs::canonicalize(path)?.into()
                }
                None => path.as_path().into(),
            };
            #[cfg(test)]
            super::bench::count(|counts| counts.content_verifications += 1);
            let bytes = read_regular_file(&target, root, Some(expected.len))?;
            anyhow::ensure!(
                *expected == ContentStamp::from_bytes(&bytes),
                "Plugin input changed while reading {}",
                path.display()
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct Capture {
    project_package: Option<PathBuf>,
    observations: SourceObservations,
    json: HashMap<PathBuf, JsonInput>,
}

thread_local! {
    static OBSERVATIONS: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

pub(super) fn capture<T>(read: impl FnOnce() -> T) -> (T, SourceObservations) {
    capture_under(None, read)
}

pub(super) fn capture_under<T>(
    project_package: Option<&Path>,
    read: impl FnOnce() -> T,
) -> (T, SourceObservations) {
    let outer = OBSERVATIONS.with(|cell| {
        cell.replace(Some(Capture {
            project_package: project_package.map(Path::to_owned),
            ..Capture::default()
        }))
    });
    struct Restore(Option<Capture>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OBSERVATIONS.with(|cell| cell.replace(self.0.take()));
        }
    }
    let guard = Restore(outer);
    let result = read();
    let observed = OBSERVATIONS.with(|cell| cell.take().expect("package observation is active"));
    drop(guard);
    (result, observed.observations)
}

fn with_stamp<T>(path: &Path, read: impl FnOnce(&PathStamp) -> T) -> Option<T> {
    OBSERVATIONS.with_borrow_mut(|active| {
        let paths = &mut active.as_mut()?.observations.paths;
        if let Some(stamp) = paths.get(path) {
            return Some(read(stamp));
        }
        let stamp = PathStamp::read(path);
        let result = read(&stamp);
        paths.insert(path.to_owned(), stamp);
        Some(result)
    })
}

fn observe(path: &Path) {
    with_stamp(path, |_| ());
}

pub(crate) fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let path = path.as_ref();
    observe(path);
    #[cfg(test)]
    super::bench::count(|counts| counts.canonicalizations += 1);
    let result = fs::canonicalize(path);
    OBSERVATIONS.with_borrow_mut(|active| {
        if let Some(active) = active.as_mut() {
            let canonical = &mut active.observations.canonical;
            if !canonical.contains_key(path) {
                canonical.insert(
                    path.to_owned(),
                    result.as_ref().cloned().map_err(|error| error.kind()),
                );
            }
        }
    });
    result
}

fn file_type(path: &Path, follow: bool) -> Option<fs::FileType> {
    with_stamp(path, |stamp| stamp.file_type(follow)).unwrap_or_else(|| {
        #[cfg(test)]
        super::bench::count(|counts| counts.metadata += 1);
        let metadata = if follow {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        };
        metadata.ok().map(|meta| meta.file_type())
    })
}

pub(crate) fn is_file(path: impl AsRef<Path>) -> bool {
    file_type(path.as_ref(), true).is_some_and(|kind| kind.is_file())
}

pub(super) fn is_dir(path: impl AsRef<Path>) -> bool {
    file_type(path.as_ref(), true).is_some_and(|kind| kind.is_dir())
}

pub(super) fn is_dir_no_follow(path: impl AsRef<Path>) -> bool {
    file_type(path.as_ref(), false).is_some_and(|kind| kind.is_dir())
}

pub(super) fn exists(path: impl AsRef<Path>) -> bool {
    file_type(path.as_ref(), true).is_some()
}

pub(super) fn read_json(path: &Path) -> io::Result<JsonInput> {
    if let Some(parsed) =
        OBSERVATIONS.with_borrow(|active| active.as_ref()?.json.get(path).cloned())
    {
        return Ok(parsed);
    }
    let source = read_to_string(path)?;
    let parsed = Rc::new(serde_json::from_str(&source));
    OBSERVATIONS.with_borrow_mut(|active| {
        if let Some(active) = active {
            active.json.insert(path.to_owned(), Rc::clone(&parsed));
        }
    });
    Ok(parsed)
}

fn read_path<'a>(path: &'a Path, root: Option<&Path>) -> io::Result<std::borrow::Cow<'a, Path>> {
    let Some(root) = root else {
        return Ok(path.into());
    };
    let target = canonicalize(path)?;
    if !target.starts_with(root) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "Project package input escapes its root",
        ));
    }
    Ok(target.into())
}

fn read_regular_file(
    path: &Path,
    root: Option<&Path>,
    expected_len: Option<u64>,
) -> io::Result<Vec<u8>> {
    let file = if let Some(root) = root {
        let relative = path.strip_prefix(root).map_err(|_| {
            io::Error::new(
                ErrorKind::PermissionDenied,
                "Project package input escapes its root",
            )
        })?;
        let dir = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        dir.open_with(relative, &options)?.into_std()
    } else {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        options.open(path)?
    };
    #[cfg(test)]
    super::bench::count(|counts| counts.metadata += 1);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Expected a regular plugin input",
        ));
    }
    if expected_len.is_some_and(|len| len != metadata.len()) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Plugin input changed size",
        ));
    }
    let mut bytes = Vec::new();
    file.take(metadata.len().saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != metadata.len() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Plugin input changed size",
        ));
    }
    Ok(bytes)
}

pub(super) fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    let path = path.as_ref();
    observe(path);
    #[cfg(test)]
    super::bench::count(|counts| counts.content_reads += 1);
    let root = OBSERVATIONS.with_borrow(|active| active.as_ref()?.project_package.clone());
    let bytes = read_regular_file(&read_path(path, root.as_deref())?, root.as_deref(), None)?;
    OBSERVATIONS.with_borrow_mut(|active| {
        if let Some(active) = active {
            let stamp = Some(ContentStamp::from_bytes(&bytes));
            let contents = &mut active.observations.contents;
            let first = contents.entry(path.to_owned()).or_insert(stamp);
            if *first != stamp {
                *first = None;
            }
        }
    });
    String::from_utf8(bytes).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

pub(super) fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    let path = path.as_ref();
    observe(path);
    #[cfg(test)]
    super::bench::count(|counts| counts.directory_reads += 1);
    let root = OBSERVATIONS.with_borrow(|active| active.as_ref()?.project_package.clone());
    fs::read_dir(read_path(path, root.as_deref())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn directory_layers_package_inputs_recheck_links_before_reading() {
        let package = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = package.path().canonicalize().unwrap();
        let manifest = root.join("plugin.json");
        let target = outside.path().join("metadata.json");
        fs::write(&target, "foreign").unwrap();
        std::os::unix::fs::symlink(&target, &manifest).unwrap();
        let (result, _) = capture_under(Some(&root), || read_to_string(&manifest));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(read_to_string(&manifest).unwrap(), "foreign");
        let (_, observed) = capture(|| read_to_string(&manifest).unwrap());
        observed.verify().unwrap();
        assert!(observed.verify_under(Some(&root)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn replaced_fifo_is_rejected_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("SKILL.md");
        fs::write(&path, "one").unwrap();
        let (_, observed) = capture(|| read_to_string(&path).unwrap());
        fs::remove_file(&path).unwrap();
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        assert!(observed.verify().is_err());
        for scope in [None, Some(root.as_path())] {
            let (result, _) = capture_under(scope, || read_to_string(&path));
            assert!(result.is_err());
        }
    }

    #[test]
    fn project_verification_counts_reads_separately() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("plugin.json");
        fs::write(&path, "{}").unwrap();
        let measurement = super::super::bench::measure(|| {
            let (_, observed) = capture_under(Some(&root), || read_json(&path).unwrap());
            observed.verify_under(Some(&root)).unwrap();
            observed.verify_under(Some(&root)).unwrap();
        });
        assert_eq!(measurement["operations"]["content_reads"], 1);
        assert_eq!(measurement["operations"]["content_verifications"], 2);
    }

    #[test]
    fn equal_length_rewrite_invalidates_a_package_even_when_stamps_match() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("plugin.json");
        fs::write(&manifest, r#"{"name":"one"}"#).unwrap();
        let (parsed, mut observed) = capture(|| read_json(&manifest).unwrap());
        assert_eq!(parsed.as_ref().as_ref().unwrap()["name"], "one");
        observed.verify().unwrap();

        fs::write(&manifest, r#"{"name":"two"}"#).unwrap();
        // Simulate a filesystem whose timestamps did not advance during the write.
        observed
            .paths
            .insert(manifest.clone(), PathStamp::read(&manifest));
        assert!(observed.verify().is_err());
    }

    #[test]
    fn rejects_mixed_reads_even_if_the_original_bytes_return() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        fs::write(&path, "one").unwrap();
        let (_, mut observed) = capture(|| {
            assert_eq!(read_to_string(&path).unwrap(), "one");
            fs::write(&path, "two").unwrap();
            assert_eq!(read_to_string(&path).unwrap(), "two");
            fs::write(&path, "one").unwrap();
        });
        observed.paths.insert(path.clone(), PathStamp::read(&path));
        assert!(observed.verify().is_err());
    }

    #[test]
    fn rejects_changes_to_an_observed_file_before_parse_finishes() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("plugin.json");
        fs::write(&manifest, "before").unwrap();

        let ((first, second), observed) = capture(|| {
            let first = read_to_string(&manifest).unwrap();
            fs::write(&manifest, "after replacement").unwrap();
            let second = read_to_string(&manifest).unwrap();
            (first, second)
        });

        assert_eq!(first, "before");
        assert_eq!(second, "after replacement");
        assert!(observed.verify().is_err());
    }

    #[test]
    fn rejects_different_bytes_when_path_metadata_matches() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("plugin.json");
        fs::write(&manifest, "one").unwrap();
        let (content, mut observed) = capture(|| read_to_string(&manifest).unwrap());
        assert_eq!(content, "one");
        observed.verify().unwrap();

        fs::write(&manifest, "two").unwrap();
        // Model a filesystem that reports the same metadata for both writes.
        observed
            .paths
            .insert(manifest.clone(), PathStamp::read(&manifest));
        assert!(observed.verify().is_err());
    }
}
