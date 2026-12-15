//! Files observed during one synchronous package parse.
//!
//! The reader records inputs before use, including absent paths and directories
//! whose entries are enumerated. The existing component parsers also run outside
//! package ingestion, so recording is scoped to the synchronous parse on this
//! thread and ends before control returns to the caller.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, ReadDir};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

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

#[derive(Debug, Default)]
pub(super) struct SourceObservations {
    paths: HashMap<PathBuf, PathStamp>,
    canonical: HashMap<PathBuf, Result<PathBuf, ErrorKind>>,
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

fn read_path(path: &Path) -> io::Result<std::borrow::Cow<'_, Path>> {
    let root = OBSERVATIONS.with_borrow(|active| active.as_ref()?.project_package.clone());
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

pub(super) fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    let path = path.as_ref();
    observe(path);
    #[cfg(test)]
    super::bench::count(|counts| counts.content_reads += 1);
    fs::read_to_string(read_path(path)?)
}

pub(super) fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    let path = path.as_ref();
    observe(path);
    #[cfg(test)]
    super::bench::count(|counts| counts.directory_reads += 1);
    fs::read_dir(read_path(path)?)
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
}
