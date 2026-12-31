//! Explicit review snapshots share the live canvas lock and asset directory.
//! The filename binds each revision to the exact persisted bytes without an index.
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use aleph_protocol::canvas::{CanvasDoc, MAX_DOCUMENT_BYTES};
use aleph_protocol::workbench::{
    design_review::{Source, MAX_SOURCES},
    Revision,
};
use sha2::{Digest, Sha256};
use tokio::fs;

use super::{assets, doc_io, CanvasError, CanvasStore};

const MAX_REVISIONS: usize = 16;
const MAX_REVISION_BYTES: u64 = 32 * 1024 * 1024;
const MAX_RETAINED_ASSET_BYTES: u64 = 128 * 1024 * 1024;

fn storage_error(error: impl std::fmt::Display) -> CanvasError {
    CanvasError::Internal(format!("canvas revision: {error}"))
}

async fn ensure_revisions_dir(dir: &std::path::Path) -> Result<(), CanvasError> {
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || ensure_revisions_dir_sync(&dir))
        .await
        .map_err(storage_error)?
}

fn ensure_revisions_dir_sync(dir: &std::path::Path) -> Result<(), CanvasError> {
    // A cancelled mkdir may finish after deletion. Never recreate its parent.
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(dir)
                .map_err(storage_error)?
                .is_dir()
            {
                Ok(())
            } else {
                Err(storage_error("invalid revisions directory"))
            }
        }
        Err(e) => Err(storage_error(e)),
    }
}

fn filename(revision: u64, bytes: &[u8]) -> String {
    let digest = hex::encode(Sha256::digest(bytes));
    format!("{revision}-{digest}.json")
}

fn references(doc: &CanvasDoc) -> impl Iterator<Item = String> + '_ {
    doc.shapes
        .iter()
        .flat_map(|shape| shape.asset_ids())
        .map(str::to_owned)
}

#[derive(Default)]
struct History {
    versions: HashSet<u64>,
    bytes: u64,
    assets: HashSet<String>,
    selected: Vec<CanvasDoc>,
}

impl History {
    fn reserve(&mut self, revision: u64, size: u64) -> Result<(), CanvasError> {
        if !self.versions.insert(revision) {
            return Err(storage_error("duplicate revision"));
        }
        if self.versions.len() > MAX_REVISIONS
            || size > MAX_DOCUMENT_BYTES as u64
            || size > MAX_REVISION_BYTES - self.bytes
        {
            return Err(CanvasError::Invalid(format!(
                "review limits: {MAX_REVISIONS} revisions, {MAX_DOCUMENT_BYTES} bytes per document, \
                 {MAX_REVISION_BYTES} document bytes per canvas"
            )));
        }
        self.bytes += size;
        Ok(())
    }
}

/// Move this value into the blocking transaction and keep it until commit.
#[must_use]
pub(crate) struct PinnedRevisions {
    docs: Vec<CanvasDoc>,
    _guards: Vec<tokio::sync::OwnedMutexGuard<()>>,
}

impl AsRef<[CanvasDoc]> for PinnedRevisions {
    fn as_ref(&self) -> &[CanvasDoc] {
        &self.docs
    }
}

/// Staging files must be dropped before the canvas locks, including on denial.
#[must_use]
pub(crate) struct PreparedReviewRevisions {
    staged: Vec<(tempfile::NamedTempFile, PathBuf)>,
    pinned: PinnedRevisions,
}

impl AsRef<[CanvasDoc]> for PreparedReviewRevisions {
    fn as_ref(&self) -> &[CanvasDoc] {
        self.pinned.as_ref()
    }
}

impl PreparedReviewRevisions {
    /// Run under the synchronous effect guard after checking every live scope.
    /// Each rename is atomic. On I/O failure earlier snapshots remain reusable.
    #[cfg(test)]
    pub(crate) fn publish(self) -> Result<PinnedRevisions, CanvasError> {
        let (publish, pinned) = self.split();
        publish()?;
        Ok(pinned)
    }

    /// Keep the pin through commit. Run the publisher only after the final
    /// authority check, while a new review is still inside its transaction.
    pub(crate) fn split(self) -> (impl FnOnce() -> Result<(), CanvasError>, PinnedRevisions) {
        (
            move || {
                for (file, path) in self.staged {
                    file.persist(path).map_err(storage_error)?;
                }
                Ok(())
            },
            self.pinned,
        )
    }
}

impl CanvasStore {
    fn revisions_dir(&self, id: &str) -> PathBuf {
        self.root.join(id).join("revisions")
    }

    // Scan before removing any assets. A partial scan cannot prove orphanhood.
    async fn history(
        &self,
        id: &str,
        current: &CanvasDoc,
        selected: &[u64],
    ) -> Result<History, CanvasError> {
        self.scan_history(id, current, selected, |history, doc| {
            history.assets.extend(references(doc));
        })
        .await
    }

    async fn scan_history(
        &self,
        id: &str,
        current: &CanvasDoc,
        selected: &[u64],
        mut collect_assets: impl FnMut(&mut History, &CanvasDoc),
    ) -> Result<History, CanvasError> {
        if current.id != id {
            return Err(storage_error("live canvas id mismatch"));
        }
        let dir = self.revisions_dir(id);
        let mut history = History::default();
        match fs::symlink_metadata(&dir).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(storage_error(e)),
            Ok(m) if !m.is_dir() => return Err(storage_error("invalid revisions directory")),
            Ok(_) => {}
        }
        let mut entries = fs::read_dir(dir).await.map_err(storage_error)?;
        while let Some(entry) = entries.next_entry().await.map_err(storage_error)? {
            let name = entry.file_name();
            let meta = entry.metadata().await.map_err(storage_error)?;
            if !meta.is_file() {
                return Err(storage_error("invalid revision file"));
            }
            // A staged write may still be active. Only published files count.
            let name = name
                .to_str()
                .ok_or_else(|| storage_error("invalid revision filename"))?;
            if crate::utils::atomic_write::is_staging_name(name) {
                continue;
            }
            let revision = name
                .split_once('-')
                .and_then(|(r, _)| r.parse::<u64>().ok())
                .ok_or_else(|| storage_error("invalid revision filename"))?;
            history.reserve(revision, meta.len())?;
            let bytes = fs::read(entry.path()).await.map_err(storage_error)?;
            if name != filename(revision, &bytes) {
                return Err(storage_error("revision digest mismatch"));
            }
            let doc: CanvasDoc = serde_json::from_slice(&bytes).map_err(storage_error)?;
            if doc.id != id
                || doc.revision != revision
                || revision > current.revision
                || doc.owner_user_id != current.owner_user_id
                || doc.project_id != current.project_id
                || (revision == current.revision && doc != *current)
            {
                return Err(storage_error("revision conflicts with live canvas"));
            }
            collect_assets(&mut history, &doc);
            if selected.contains(&revision) {
                history.selected.push(doc);
            }
        }
        Ok(history)
    }

    async fn verify_assets(&self, id: &str, assets: &HashSet<String>) -> Result<u64, CanvasError> {
        let dir = self.assets_dir(id);
        if !assets.is_empty()
            && !fs::symlink_metadata(&dir)
                .await
                .map_err(storage_error)?
                .is_dir()
        {
            return Err(storage_error("invalid assets directory"));
        }
        let mut total = 0;
        for asset in assets {
            let mime =
                assets::parse_asset_id(asset).ok_or_else(|| storage_error("invalid asset id"))?;
            let path = dir.join(asset);
            let meta = fs::symlink_metadata(&path).await.map_err(storage_error)?;
            if !meta.is_file() || meta.len() == 0 || meta.len() > assets::asset_limit(mime) as u64 {
                return Err(storage_error("invalid asset file or size"));
            }
            total += meta.len();
            if total > MAX_RETAINED_ASSET_BYTES {
                return Err(CanvasError::Invalid(format!(
                    "review assets exceed {MAX_RETAINED_ASSET_BYTES} bytes per canvas"
                )));
            }
            let bytes = fs::read(path).await.map_err(storage_error)?;
            if bytes.len() as u64 != meta.len()
                || hex::encode(Sha256::digest(&bytes)) != asset[..64]
            {
                return Err(storage_error("asset digest mismatch"));
            }
        }
        Ok(total)
    }

    /// Pin only the current revision explicitly selected for review.
    pub async fn retain_revision(&self, id: &str, revision: u64) -> Result<CanvasDoc, CanvasError> {
        Self::checked_id(id)?;
        let mut guard = self.locks.lock(id, self.doc_path(id)).await?;
        let current = guard
            .existing_mut()
            .ok_or_else(|| CanvasError::NotFound(format!("canvas {id}")))?;
        if current.revision != revision {
            return Err(CanvasError::Conflict {
                current_revision: current.revision,
            });
        }
        let mut history = self.history(id, current, &[revision]).await?;
        if let Some(existing) = history.selected.pop() {
            self.verify_assets(id, &references(&existing).collect())
                .await?;
            return Ok(existing);
        }
        let contents = doc_io::serialize(current)?;
        history.reserve(revision, contents.len() as u64)?;
        history.assets.extend(references(current));
        self.verify_assets(id, &history.assets).await?;
        let doc = current.clone();
        let dir = self.revisions_dir(id);
        ensure_revisions_dir(&dir).await?;
        let path = dir.join(filename(revision, contents.as_bytes()));
        crate::utils::atomic_write::atomic_write_bytes_with_rename_guard(
            &path,
            contents.as_bytes(),
            guard,
        )
        .await
        .map_err(storage_error)?;
        Ok(doc)
    }

    /// Callers must authorize against the live canvas, never against a snapshot.
    pub async fn retained_revision(
        &self,
        id: &str,
        revision: u64,
    ) -> Result<CanvasDoc, CanvasError> {
        self.pin_retained_revisions(&[Source {
            canvas_id: id.to_owned(),
            revision: Revision(revision),
        }])
        .await?
        .docs
        .pop()
        .ok_or_else(|| storage_error("missing selected revision"))
    }

    /// Authorize each source against its live scope. History checks that the
    /// owner and project in each returned document still match under lock.
    pub(crate) async fn pin_retained_revisions(
        &self,
        sources: &[Source],
    ) -> Result<PinnedRevisions, CanvasError> {
        self.pin_sources(sources, None).await
    }

    /// Prepare only retained or exact live revisions. Dropping the result
    /// without publishing discards all candidates and releases the locks.
    pub(crate) async fn prepare_review_revisions(
        &self,
        sources: &[Source],
    ) -> Result<PreparedReviewRevisions, CanvasError> {
        let mut candidates = Vec::new();
        let pinned = self.pin_sources(sources, Some(&mut candidates)).await?;
        let mut prepared = PreparedReviewRevisions {
            staged: Vec::new(),
            pinned,
        };
        if candidates.is_empty() {
            return Ok(prepared);
        }
        // Cancellation cannot release the locks while a staging write is active.
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            for (dir, revision, contents) in candidates {
                ensure_revisions_dir_sync(&dir)?;
                let path = dir.join(filename(revision, contents.as_bytes()));
                // Match atomic_write::is_staging_name for interrupted preparations.
                let mut file = tempfile::Builder::new()
                    .prefix(".aleph_atomic_")
                    .rand_bytes(6)
                    .suffix(".tmp")
                    .tempfile_in(dir)
                    .map_err(storage_error)?;
                file.write_all(contents.as_bytes()).map_err(storage_error)?;
                file.as_file().sync_all().map_err(storage_error)?;
                prepared.staged.push((file, path));
            }
            Ok(prepared)
        })
        .await
        .map_err(storage_error)?
    }

    async fn readable_revisions(
        &self,
        id: &str,
        current: &CanvasDoc,
    ) -> Result<HashSet<u64>, CanvasError> {
        let mut dependents = BTreeMap::<String, HashSet<u64>>::new();
        let history = self
            .scan_history(id, current, &[], |_, doc| {
                for asset in references(doc) {
                    dependents.entry(asset).or_default().insert(doc.revision);
                }
            })
            .await?;
        // Verify each file once, but apply the single-read byte limit per revision.
        let mut readable = history.versions;
        let mut totals = BTreeMap::<u64, u64>::new();
        for (asset, revisions) in dependents {
            let Ok(bytes) = self.verify_assets(id, &HashSet::from([asset])).await else {
                readable.retain(|revision| !revisions.contains(revision));
                continue;
            };
            for revision in revisions {
                let total = totals.entry(revision).or_default();
                *total += bytes;
                if *total > MAX_RETAINED_ASSET_BYTES {
                    readable.remove(&revision);
                }
            }
        }
        Ok(readable)
    }

    // Directory reads share the batch lock order, but keep only metadata, not
    // every document. An unavailable canvas invalidates just its own entries.
    pub(crate) fn pin_review_directory<'a>(
        &'a self,
        ids: impl Iterator<Item = &'a str>,
        mut record: impl FnMut(CanvasDoc, HashSet<u64>) + 'a,
    ) -> impl std::future::Future<Output = Vec<tokio::sync::OwnedMutexGuard<()>>> + 'a {
        // Consume borrowing iterators before the future enters a boxed Send tool call.
        let ordered = ids
            .filter(|id| Self::checked_id(id).is_ok())
            .map(|id| (doc_io::DocLocks::key(id), id))
            .collect::<std::collections::BTreeSet<_>>();
        async move {
            let mut guards = Vec::new();
            let mut previous = None;
            for (key, id) in ordered {
                if previous.as_ref() != Some(&key) {
                    guards.push(self.locks.acquire(id).await);
                    previous = Some(key);
                }
                let Ok(current) = self.get(id).await else {
                    continue;
                };
                if let Ok(versions) = self.readable_revisions(id, &current).await {
                    record(current, versions);
                }
            }
            guards
        }
    }

    async fn pin_sources(
        &self,
        sources: &[Source],
        mut candidates: Option<&mut Vec<(PathBuf, u64, String)>>,
    ) -> Result<PinnedRevisions, CanvasError> {
        if !(1..=MAX_SOURCES).contains(&sources.len()) {
            return Err(CanvasError::Invalid(format!(
                "expected 1..={MAX_SOURCES} review sources"
            )));
        }
        // A single lock order for all requests, even when versions interleave.
        let mut grouped = BTreeMap::<(String, &str), Vec<u64>>::new();
        for source in sources {
            Self::checked_id(&source.canvas_id)?;
            let key = doc_io::DocLocks::key(&source.canvas_id);
            let revisions = grouped.entry((key, &source.canvas_id)).or_default();
            let revision = source.revision.0;
            if revision == 0 || revisions.contains(&revision) {
                return Err(CanvasError::Invalid(
                    "invalid or duplicate review revision".into(),
                ));
            }
            revisions.push(revision);
        }
        let mut guards = Vec::with_capacity(grouped.len());
        let mut docs = Vec::with_capacity(sources.len());
        // Distinct exact IDs may coexist on case-sensitive volumes. Read each
        // separately while holding their shared lock exactly once.
        let mut previous = None;
        for ((key, id), revisions) in grouped {
            if previous.as_ref() != Some(&key) {
                guards.push(self.locks.acquire(id).await);
                previous = Some(key);
            }
            let current = self.get(id).await?;
            let mut history = self.history(id, &current, &revisions).await?;
            if history.selected.len() == revisions.len() {
                self.verify_assets(id, &history.selected.iter().flat_map(references).collect())
                    .await?;
            } else if let Some(pending) = candidates.as_deref_mut() {
                if revisions
                    .iter()
                    .any(|r| *r != current.revision && !history.versions.contains(r))
                {
                    return Err(CanvasError::Conflict {
                        current_revision: current.revision,
                    });
                }
                let contents = doc_io::serialize(&current)?;
                history.reserve(current.revision, contents.len() as u64)?;
                history.assets.extend(references(&current));
                self.verify_assets(id, &history.assets).await?;
                pending.push((self.revisions_dir(id), current.revision, contents));
                history.selected.push(current);
            } else {
                return Err(CanvasError::NotFound(format!(
                    "missing retained revision for canvas {id}"
                )));
            }
            docs.extend(history.selected);
        }
        docs.sort_unstable_by_key(|doc| {
            sources
                .iter()
                .position(|s| s.canvas_id == doc.id && s.revision.0 == doc.revision)
        });
        Ok(PinnedRevisions {
            docs,
            _guards: guards,
        })
    }

    pub(super) async fn sweep_unreferenced_assets(
        &self,
        id: &str,
        current: &CanvasDoc,
    ) -> Result<usize, CanvasError> {
        let mut referenced = self.history(id, current, &[]).await?.assets;
        referenced.extend(references(current));
        self.sweep_assets_with(id, &referenced).await
    }
}

#[cfg(test)]
mod tests {
    use super::{CanvasError, CanvasStore, Revision, Source, MAX_SOURCES};
    use aleph_protocol::canvas::{CanvasOp, FracIndex, Shape, ShapeCommon};
    use std::{
        fs,
        time::{Duration, SystemTime},
    };
    use tokio::time::timeout;

    fn source(id: &str, revision: u64) -> Source {
        Source {
            canvas_id: id.into(),
            revision: Revision(revision),
        }
    }

    #[tokio::test]
    async fn pin_review_directory_isolates_shared_asset_damage() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = &store.create(None, None, None).await.unwrap().id;
        let asset = store.put_asset(id, "image/png", b"old").await.unwrap();
        let path = root.path().join(id).join("assets").join(&asset);
        let image = |asset_id, x| CanvasOp::UpsertShape {
            shape: Shape::Image {
                common: ShapeCommon {
                    id: "image".into(),
                    x,
                    y: 0.,
                    w: 2.,
                    h: 2.,
                    z: FracIndex::first(),
                    parent_id: None,
                    reveal: None,
                },
                asset_id,
                natural_w: 2.,
                natural_h: 2.,
            },
        };
        let other = &store.create(None, None, None).await.unwrap().id;
        store.put_asset(other, "image/png", b"old").await.unwrap();
        for canvas in [id, other] {
            store.retain_revision(canvas, 1).await.unwrap();
            store
                .apply(canvas, 1, vec![image(asset.clone(), 0.)], None)
                .await
                .unwrap();
            store.retain_revision(canvas, 2).await.unwrap();
        }
        store
            .apply(id, 2, vec![image(asset, 5.)], None)
            .await
            .unwrap();
        store.retain_revision(id, 3).await.unwrap();
        let replacement = store.put_asset(id, "image/png", b"new").await.unwrap();
        store
            .apply(id, 3, vec![image(replacement, 5.)], None)
            .await
            .unwrap();
        store.retain_revision(id, 4).await.unwrap();
        for payload in [b"old", b"bad", b"old"] {
            fs::write(&path, payload).unwrap();
            let mut readable = Vec::new();
            for revision in 1..=4 {
                if store
                    .pin_retained_revisions(&[source(id, revision)])
                    .await
                    .is_ok()
                {
                    readable.push(revision);
                }
            }
            assert_eq!(
                readable,
                if payload == b"bad" {
                    vec![1, 4]
                } else {
                    vec![1, 2, 3, 4]
                }
            );
            let mut listed = std::collections::BTreeMap::new();
            let _guards = store
                .pin_review_directory(
                    [id.as_str(), other.as_str(), id.as_str()].into_iter(),
                    |doc, versions| {
                        let mut versions: Vec<_> = versions.into_iter().collect();
                        versions.sort_unstable();
                        assert!(listed.insert(doc.id, versions).is_none());
                    },
                )
                .await;
            assert_eq!(listed.get(other), Some(&vec![1, 2]));
            assert_eq!(listed.get(id), Some(&readable));
        }
    }

    #[tokio::test]
    async fn prepare_review_revisions_publishes_in_source_order_and_keeps_locks() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let mut docs = [
            store.create(None, None, None).await.unwrap(),
            store.create(None, None, None).await.unwrap(),
        ];
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        let [a, b] = docs;
        store.retain_revision(&a.id, 1).await.unwrap();
        store.apply(&a.id, 1, rename(), None).await.unwrap();
        let next = store.get(&a.id).await.unwrap();
        let sources = [source(&b.id, 1), source(&a.id, 2), source(&a.id, 1)];
        let expected = [b.clone(), next.clone(), a.clone()];
        let prepared = store.prepare_review_revisions(&sources).await.unwrap();
        assert_eq!(prepared.as_ref(), &expected);
        assert_eq!(
            store
                .history(&a.id, &next, &[])
                .await
                .unwrap()
                .versions
                .len(),
            1
        );
        assert!(store
            .history(&b.id, &b, &[])
            .await
            .unwrap()
            .versions
            .is_empty());
        let mut delete = Box::pin(store.delete(&b.id));
        assert_pending(&mut delete).await;
        let pinned = tokio::task::spawn_blocking(move || prepared.publish())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pinned.as_ref(), &expected);
        assert_pending(&mut delete).await;
        drop(pinned);
        drop(delete);
        assert_eq!(
            store
                .pin_retained_revisions(&sources)
                .await
                .unwrap()
                .as_ref(),
            &expected
        );
        let retry = store.prepare_review_revisions(&sources).await.unwrap();
        assert!(retry.staged.is_empty());
        assert_eq!(retry.publish().unwrap().as_ref(), &expected);
        assert_eq!(store.get(&a.id).await.unwrap(), next);
        timeout(Duration::from_secs(2), store.delete(&b.id))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn prepare_review_revisions_denial_cancellation_and_conflict_publish_nothing() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let mut ids = [
            store.create(None, None, None).await.unwrap().id,
            store.create(None, None, None).await.unwrap().id,
        ];
        ids.sort();
        let [a, b] = ids;
        let sources = [source(&b, 1), source(&a, 1)];
        let held = store.locks.acquire(&b).await;
        let mut pending = Box::pin(store.prepare_review_revisions(&sources));
        assert_pending(&mut pending).await;
        assert_pending(store.locks.acquire(&a)).await;
        drop(pending);
        drop(held);
        let prepared = store.prepare_review_revisions(&sources).await.unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let (started, running) = tokio::sync::oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = wait.recv();
            // A revoked effect guard rejects the batch before publish.
            drop(prepared);
        });
        running.await.unwrap();
        worker.abort();
        assert_pending(store.delete(&a)).await;
        release.send(()).unwrap();
        worker.await.unwrap();
        for id in [&a, &b] {
            assert!(matches!(
                store.retained_revision(id, 1).await,
                Err(CanvasError::NotFound(_))
            ));
            assert_eq!(fs::read_dir(store.revisions_dir(id)).unwrap().count(), 0);
        }
        store.apply(&b, 1, rename(), None).await.unwrap();
        assert!(matches!(
            store.prepare_review_revisions(&sources).await,
            Err(CanvasError::Conflict {
                current_revision: 2
            })
        ));
        assert!(matches!(
            store.retained_revision(&a, 1).await,
            Err(CanvasError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn prepare_review_revisions_reuses_successful_renames_after_io_failure() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let a = store.create(None, None, None).await.unwrap();
        let b = store.create(None, None, None).await.unwrap();
        let sources = [source(&a.id, 1), source(&b.id, 1)];
        let prepared = store.prepare_review_revisions(&sources).await.unwrap();
        let first = prepared.staged[0].1.clone();
        let second = prepared.staged[1].1.clone();
        fs::create_dir(&second).unwrap();
        assert!(matches!(prepared.publish(), Err(CanvasError::Internal(_))));
        assert!(first.is_file());
        fs::remove_dir(&second).unwrap();
        let retry = store.prepare_review_revisions(&sources).await.unwrap();
        assert_eq!(retry.staged.len(), 1);
        assert_eq!(retry.staged[0].1, second);
        assert_eq!(retry.publish().unwrap().as_ref(), &[a, b]);
        assert!(second.is_file());
    }

    #[tokio::test]
    async fn pin_retained_revisions_case_aliases_share_lock_but_keep_exact_ids() {
        let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa/m4");
        fs::create_dir_all(&target).unwrap();
        let root = tempfile::tempdir_in(target).unwrap();
        let store = CanvasStore::new(root.path().into());
        let mut doc = store.create(None, None, None).await.unwrap();
        let id = "Cv-Mixed";
        let alias = "cv-mixed";
        doc.id = id.into();
        fs::create_dir(root.path().join(id)).unwrap();
        fs::write(store.doc_path(id), serde_json::to_vec(&doc).unwrap()).unwrap();
        store.retain_revision(id, 1).await.unwrap();
        let insensitive = store.doc_path(alias).exists();
        eprintln!("case-insensitive canvas volume: {insensitive}");
        if !insensitive {
            doc.id = alias.into();
            fs::create_dir(root.path().join(alias)).unwrap();
            fs::write(store.doc_path(alias), serde_json::to_vec(&doc).unwrap()).unwrap();
            store.retain_revision(alias, 1).await.unwrap();
        }
        let both = [source(alias, 1), source(id, 1)];
        let batch = timeout(Duration::from_secs(2), store.pin_retained_revisions(&both))
            .await
            .unwrap();
        if insensitive {
            assert!(batch.is_err());
        } else {
            let pinned = batch.unwrap();
            assert_eq!(pinned.as_ref()[0].id, alias);
            assert_eq!(pinned.as_ref()[1].id, id);
        }
        let held = store
            .pin_retained_revisions(&[source(id, 1)])
            .await
            .unwrap();
        assert_pending(store.apply(alias, 1, rename(), None)).await;
        assert_pending(store.put_asset(alias, "image/png", b"alias")).await;
        assert_pending(store.delete(alias)).await;
        drop(held);
        if insensitive {
            assert!(store.apply(alias, 1, rename(), None).await.is_err());
            assert!(store.put_asset(alias, "image/png", b"alias").await.is_err());
            assert!(store.delete(alias).await.is_err());
        } else {
            store.apply(alias, 1, rename(), None).await.unwrap();
            store.delete(alias).await.unwrap();
        }
        assert_eq!(store.get(id).await.unwrap().id, id);
        store.apply(id, 1, rename(), None).await.unwrap();
        fs::write(store.doc_path(id), b"broken").unwrap();
        let held = store.locks.acquire(id).await;
        assert_pending(store.delete(alias)).await;
        drop(held);
        assert!(store.delete(alias).await.is_err());
        assert!(store.doc_path(id).exists());
        store.delete(id).await.unwrap();
        assert!(!root.path().join(id).exists());
    }

    #[tokio::test]
    async fn pin_retained_revisions_holds_delete_and_apply_through_blocking_work() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let a = store.create(None, None, None).await.unwrap();
        let b = store.create(None, None, None).await.unwrap();
        store.retain_revision(&a.id, 1).await.unwrap();
        store.retain_revision(&b.id, 1).await.unwrap();
        store.apply(&a.id, 1, rename(), None).await.unwrap();
        let next = store.retain_revision(&a.id, 2).await.unwrap();
        let sources = [source(&a.id, 2), source(&b.id, 1), source(&a.id, 1)];
        let pinned = timeout(
            Duration::from_secs(2),
            store.pin_retained_revisions(&sources),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(pinned.as_ref(), &[next, b.clone(), a.clone()]);
        let (release, wait) = std::sync::mpsc::channel();
        let (started, running) = tokio::sync::oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = wait.recv();
            drop(pinned);
        });
        running.await.unwrap();
        // Cancelling a caller cannot release locks from a running transaction.
        worker.abort();
        let mut delete = Box::pin(store.delete(&a.id));
        let mut apply = Box::pin(store.apply(&b.id, 1, rename(), None));
        assert_pending(&mut delete).await;
        assert_pending(&mut apply).await;
        release.send(()).unwrap();
        worker.await.unwrap();
        timeout(Duration::from_secs(2), delete)
            .await
            .unwrap()
            .unwrap();
        timeout(Duration::from_secs(2), apply)
            .await
            .unwrap()
            .unwrap();
        assert!(store.pin_retained_revisions(&sources).await.is_err());
    }

    async fn assert_pending(future: impl std::future::Future) {
        assert!(timeout(Duration::from_millis(100), future).await.is_err());
    }

    #[tokio::test]
    async fn pin_retained_revisions_orders_by_lock_key_before_exact_spelling() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = store.create(None, None, None).await.unwrap().id;
        store.retain_revision(&id, 1).await.unwrap();
        // ASCII sorts Z before cv-, but its lock follows the canvas lock.
        let last = store.locks.acquire("Z").await;
        let sources = [source("Z", 1), source(&id, 1)];
        let mut batch = Box::pin(store.pin_retained_revisions(&sources));
        assert_pending(&mut batch).await;
        assert_pending(store.locks.acquire(&id)).await;
        drop(batch);
        drop(
            timeout(Duration::from_secs(2), store.locks.acquire(&id))
                .await
                .unwrap(),
        );
        drop(last);
    }

    #[tokio::test]
    async fn pin_retained_revisions_orders_locks_and_releases_partial_batch_on_cancel() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let mut ids = [
            store.create(None, None, None).await.unwrap().id,
            store.create(None, None, None).await.unwrap().id,
        ];
        ids.sort();
        let [a, b] = ids;
        store.retain_revision(&a, 1).await.unwrap();
        store.retain_revision(&b, 1).await.unwrap();
        let held = store
            .pin_retained_revisions(&[source(&b, 1)])
            .await
            .unwrap();
        let reverse = [source(&b, 1), source(&a, 1)];
        let mut pending = Box::pin(store.pin_retained_revisions(&reverse));
        assert_pending(&mut pending).await;
        let first = [source(&a, 1)];
        let mut read = Box::pin(store.pin_retained_revisions(&first));
        assert_pending(&mut read).await;
        drop(pending);
        drop(
            timeout(Duration::from_secs(2), read)
                .await
                .unwrap()
                .unwrap(),
        );
        drop(held);
        let forward = [source(&a, 1), source(&b, 1)];
        let store = &store;
        let check = |sources| async move {
            let pinned = store.pin_retained_revisions(sources).await.unwrap();
            assert_eq!(pinned.as_ref()[0].id, sources[0].canvas_id);
        };
        timeout(Duration::from_secs(2), async {
            tokio::join!(check(&forward), check(&reverse));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn pin_retained_revisions_rejects_invalid_or_unavailable_sources_atomically() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let a = store.create(None, None, None).await.unwrap();
        let b = store.create(None, None, None).await.unwrap();
        let valid = source(&a.id, 1);
        for invalid in [
            vec![],
            vec![source("../a", 1)],
            vec![source(&a.id, 0)],
            vec![valid.clone(); 2],
            (1..=MAX_SOURCES as u64 + 1)
                .map(|r| source(&a.id, r))
                .collect(),
        ] {
            assert!(matches!(
                store.pin_retained_revisions(&invalid).await,
                Err(CanvasError::Invalid(_))
            ));
        }
        store.retain_revision(&a.id, 1).await.unwrap();
        let sources = [valid, source(&b.id, 1)];
        assert!(matches!(
            store.pin_retained_revisions(&sources).await,
            Err(CanvasError::NotFound(_))
        ));
        store.retain_revision(&b.id, 1).await.unwrap();
        let mut changed = b.clone();
        changed.owner_user_id = Some("another".into());
        changed.revision = 2;
        fs::write(store.doc_path(&b.id), serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(store.pin_retained_revisions(&sources).await.is_err());
        fs::write(store.doc_path(&b.id), serde_json::to_vec(&b).unwrap()).unwrap();
        let path = fs::read_dir(store.revisions_dir(&b.id))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(path, b"{}").unwrap();
        assert!(store.pin_retained_revisions(&sources).await.is_err());
        timeout(Duration::from_secs(2), store.delete(&a.id))
            .await
            .unwrap()
            .unwrap();
    }

    fn rename() -> Vec<CanvasOp> {
        vec![CanvasOp::SetDocMeta {
            title: "Next".into(),
            timeline: None,
        }]
    }

    #[test]
    fn cancelled_directory_creation_cannot_recreate_deleted_canvas() {
        let root = tempfile::tempdir().unwrap();
        let canvas = root.path().join("canvas");
        fs::create_dir(&canvas).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            // Queue the filesystem operation behind a barrier until after deletion.
            let (release, wait) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || wait.recv().unwrap());
            let dir = canvas.join("revisions");
            let mut create = Box::pin(super::ensure_revisions_dir(&dir));
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(create.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            drop(create);
            fs::remove_dir_all(&canvas).unwrap();
            release.send(()).unwrap();
            blocker.await.unwrap();
        });
        drop(runtime);
        assert!(!canvas.exists());
    }

    #[tokio::test]
    async fn staging_exemption_requires_exact_name_and_regular_file() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = &store.create(None, None, None).await.unwrap().id;
        store.retain_revision(id, 1).await.unwrap();
        let dir = store.revisions_dir(id);
        for name in [
            ".aleph_atomic_12345.tmp",
            ".aleph_atomic_1234567.tmp",
            ".aleph_atomic_1234-6.tmp",
            ".aleph_atomic_123456.tmp.json",
            "aleph_atomic_123456.tmp",
        ] {
            let path = dir.join(name);
            fs::write(&path, b"{").unwrap();
            assert!(store.retained_revision(id, 1).await.is_err(), "{name}");
            fs::remove_file(path).unwrap();
        }
        let path = dir.join(".aleph_atomic_aB1234.tmp");
        fs::create_dir(&path).unwrap();
        assert!(store.retain_revision(id, 1).await.is_err());
        #[cfg(unix)]
        {
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(store.doc_path(id), &path).unwrap();
            assert!(store.retained_revision(id, 1).await.is_err());
        }
    }

    #[tokio::test]
    async fn legacy_revision_filename_preserves_leading_zeros_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = "cv-old";
        fs::create_dir(root.path().join(id)).unwrap();
        fs::write(
            store.doc_path(id),
            r#"{"id":"cv-old","title":"Sample","revision":12,"shapes":[],"decks":[],"created_at_ms":1,"updated_at_ms":283}"#,
        )
        .unwrap();
        let doc = store.retain_revision(id, 12).await.unwrap();
        // Generated by sha2 0.10.9 with the original LowerHex formatter.
        let name = "12-00f1c67ce728202790238e41a22f5a92b7136a2fd22add831b6322bfc39c7d69.json";
        assert!(store.revisions_dir(id).join(name).is_file());
        drop(store);
        let reopened = CanvasStore::new(root.path().into());
        assert_eq!(reopened.retained_revision(id, 12).await.unwrap(), doc);
    }

    #[tokio::test]
    async fn only_explicit_current_revisions_survive_restart_until_delete() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let doc = store
            .create(None, Some("project".into()), Some("owner".into()))
            .await
            .unwrap();
        let id = &doc.id;
        assert!(matches!(
            store.retained_revision(id, 1).await,
            Err(CanvasError::NotFound(_))
        ));
        store.apply(id, 1, rename(), None).await.unwrap();
        assert!(!root.path().join(id).join("revisions").exists());
        assert!(matches!(
            store.retain_revision(id, 1).await,
            Err(CanvasError::Conflict {
                current_revision: 2
            })
        ));
        let selected = store.get(id).await.unwrap();
        for _ in 0..2 {
            assert_eq!(store.retain_revision(id, 2).await.unwrap(), selected);
        }
        store.apply(id, 2, rename(), None).await.unwrap();
        drop(store);
        let store = CanvasStore::new(root.path().into());
        assert_eq!(store.retained_revision(id, 2).await.unwrap(), selected);
        assert!(store.retained_revision(id, 3).await.is_err());
        let (deleted, retained) = tokio::join!(store.delete(id), store.retain_revision(id, 3));
        deleted.unwrap();
        assert!(matches!(retained, Ok(_) | Err(CanvasError::NotFound(_))));
        assert!(!root.path().join(id).exists());
        assert!(store.retained_revision(id, 2).await.is_err());
    }

    #[tokio::test]
    async fn retained_image_survives_expiry_and_is_verified_on_both_paths() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = &store.create(None, None, None).await.unwrap().id;
        let asset = store.put_asset(id, "image/png", b"old").await.unwrap();
        let path = root.path().join(id).join("assets").join(&asset);
        let shape = Shape::Image {
            common: ShapeCommon {
                id: "image".into(),
                x: 0.,
                y: 0.,
                w: 2.,
                h: 2.,
                z: FracIndex::first(),
                parent_id: None,
                reveal: None,
            },
            asset_id: asset,
            natural_w: 2.,
            natural_h: 2.,
        };
        store
            .apply(id, 1, vec![CanvasOp::UpsertShape { shape }], None)
            .await
            .unwrap();
        fs::write(&path, b"bad").unwrap();
        assert!(store.retain_revision(id, 2).await.is_err());
        fs::File::create(&path)
            .unwrap()
            .set_len(aleph_protocol::canvas::MAX_ASSET_BYTES as u64 + 1)
            .unwrap();
        assert!(store.retain_revision(id, 2).await.is_err());
        fs::write(&path, b"old").unwrap();
        let selected = store.retain_revision(id, 2).await.unwrap();
        fs::File::open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        store
            .apply(
                id,
                2,
                vec![CanvasOp::DeleteShape { id: "image".into() }],
                None,
            )
            .await
            .unwrap();
        let partial = tempfile::Builder::new()
            .prefix(".aleph_atomic_")
            .suffix(".tmp")
            .tempfile_in(store.revisions_dir(id))
            .unwrap();
        fs::write(partial.path(), b"{").unwrap();
        drop(store);
        let store = CanvasStore::new(root.path().into());
        assert_eq!(store.retained_revision(id, 2).await.unwrap(), selected);
        let next = store.retain_revision(id, 3).await.unwrap();
        let orphan = store.put_asset(id, "image/png", b"unused").await.unwrap();
        let unused = path.with_file_name(orphan);
        fs::File::open(&unused)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        store.apply(id, 3, rename(), None).await.unwrap();
        assert!(!unused.exists());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read(partial.path()).unwrap(), b"{");
        assert_eq!(store.retained_revision(id, 3).await.unwrap(), next);
        let sources = [source(id, 3), source(id, 2)];
        assert!(store.pin_retained_revisions(&sources).await.is_ok());
        fs::write(&path, b"bad").unwrap();
        assert!(store.pin_retained_revisions(&sources).await.is_err());
        assert!(store.retained_revision(id, 2).await.is_err());
        fs::remove_file(&path).unwrap();
        assert!(store.retained_revision(id, 2).await.is_err());
        fs::create_dir(&path).unwrap();
        assert!(store.retained_revision(id, 2).await.is_err());
        #[cfg(unix)]
        {
            fs::remove_dir(&path).unwrap();
            fs::write(&path, b"old").unwrap();
            let assets = path.parent().unwrap();
            let renamed = assets.with_file_name("renamed");
            fs::rename(assets, &renamed).unwrap();
            std::os::unix::fs::symlink(renamed, assets).unwrap();
            assert!(store.retained_revision(id, 2).await.is_err());
        }
    }

    #[tokio::test]
    async fn corrupt_history_blocks_retention_and_sweep_but_not_edits() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let id = &store.create(None, None, None).await.unwrap().id;
        let asset = store.put_asset(id, "image/png", b"old").await.unwrap();
        let path = root.path().join(id).join("assets").join(asset);
        fs::File::open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        store.retain_revision(id, 1).await.unwrap();
        let file = fs::read_dir(root.path().join(id).join("revisions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&file, b"{").unwrap();
        assert!(store.retain_revision(id, 1).await.is_err());
        assert!(store.retained_revision(id, 1).await.is_err());
        assert_eq!(fs::read(file).unwrap(), b"{");
        assert_eq!(store.apply(id, 1, rename(), None).await.unwrap(), 2);
        assert!(path.exists());
        let dir = store.revisions_dir(id);
        fs::rename(&dir, dir.with_file_name("unavailable")).unwrap();
        fs::write(&dir, b"not a directory").unwrap();
        assert_eq!(store.apply(id, 2, rename(), None).await.unwrap(), 3);
        assert!(path.exists());
        fs::remove_file(dir).unwrap();
        assert_eq!(store.apply(id, 3, rename(), None).await.unwrap(), 4);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn same_revision_conflicts_and_scope_changes_do_not_replace_a_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let original = store.create(None, None, None).await.unwrap();
        let id = &original.id;
        store.retain_revision(id, 1).await.unwrap();
        let mut conflict = original.clone();
        conflict.title = "Conflict".into();
        let mut owner = original.clone();
        owner.revision = 2;
        owner.owner_user_id = Some("another".into());
        let mut project = original.clone();
        project.revision = 2;
        project.project_id = Some("another".into());
        let mut foreign = original.clone();
        foreign.id = "another".into();
        for changed in [conflict, owner, project, foreign] {
            fs::write(store.doc_path(id), serde_json::to_vec(&changed).unwrap()).unwrap();
            assert!(store.retain_revision(id, changed.revision).await.is_err());
            assert!(store.retained_revision(id, 1).await.is_err());
        }
        fs::write(store.doc_path(id), serde_json::to_vec(&original).unwrap()).unwrap();
        assert_eq!(store.retained_revision(id, 1).await.unwrap(), original);
    }

    #[tokio::test]
    async fn full_history_accepts_retries_and_rejects_new_versions_without_eviction() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let original = store.create(None, None, None).await.unwrap();
        let id = &original.id;
        let max = super::MAX_REVISIONS as u64;
        for revision in 1..=max {
            store.retain_revision(id, revision).await.unwrap();
            if revision == max {
                store.retain_revision(id, revision).await.unwrap();
            }
            store.apply(id, revision, rename(), None).await.unwrap();
        }
        assert!(matches!(
            store.retain_revision(id, max + 1).await,
            Err(CanvasError::Invalid(_))
        ));
        assert_eq!(store.retained_revision(id, 1).await.unwrap(), original);
        let sources: Vec<_> = (1..=MAX_SOURCES as u64)
            .rev()
            .map(|r| source(id, r))
            .collect();
        let pinned = store.pin_retained_revisions(&sources).await.unwrap();
        assert!(pinned
            .as_ref()
            .iter()
            .map(|d| d.revision)
            .eq((1..=MAX_SOURCES as u64).rev()));
    }

    #[test]
    fn document_byte_budget_includes_the_candidate() {
        let mut history = super::History::default();
        let size = super::MAX_DOCUMENT_BYTES as u64;
        let full = super::MAX_REVISION_BYTES / size;
        for revision in 1..=full {
            history.reserve(revision, size).unwrap();
        }
        assert!(history.reserve(full + 1, 1).is_err());
    }

    #[tokio::test]
    async fn concurrent_edit_never_substitutes_the_next_revision() {
        let root = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(root.path().into());
        let original = store.create(None, None, None).await.unwrap();
        let id = &original.id;
        let (pin, edit) = tokio::join!(
            store.retain_revision(id, 1),
            store.apply(id, 1, rename(), None)
        );
        assert_eq!(edit.unwrap(), 2);
        match pin {
            Ok(doc) => {
                assert_eq!(doc, original);
                assert_eq!(store.retained_revision(id, 1).await.unwrap(), original);
            }
            Err(CanvasError::Conflict {
                current_revision: 2,
            }) => assert!(store.retained_revision(id, 1).await.is_err()),
            other => panic!("unexpected result {other:?}"),
        }
    }
}
