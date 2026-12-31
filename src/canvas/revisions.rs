//! Explicit review snapshots share the live canvas lock and asset directory.
//! The filename binds each revision to the exact persisted bytes without an index.
use std::{collections::HashSet, path::PathBuf};

use aleph_protocol::canvas::{CanvasDoc, MAX_DOCUMENT_BYTES};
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
    // A cancelled mkdir may finish after deletion. Never recreate its parent.
    match fs::create_dir(dir).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(dir)
                .await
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
    selected: Option<CanvasDoc>,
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

impl CanvasStore {
    fn revisions_dir(&self, id: &str) -> PathBuf {
        self.root.join(id).join("revisions")
    }

    // Scan before removing any assets. A partial scan cannot prove orphanhood.
    async fn history(
        &self,
        id: &str,
        current: &CanvasDoc,
        selected: Option<u64>,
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
            history.assets.extend(references(&doc));
            if selected == Some(revision) {
                history.selected = Some(doc);
            }
        }
        Ok(history)
    }

    async fn verify_assets(&self, id: &str, assets: &HashSet<String>) -> Result<(), CanvasError> {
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
        Ok(())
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
        let mut history = self.history(id, current, Some(revision)).await?;
        if let Some(existing) = history.selected {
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
        Self::checked_id(id)?;
        let mut guard = self.locks.lock(id, self.doc_path(id)).await?;
        let current = guard
            .existing_mut()
            .ok_or_else(|| CanvasError::NotFound(format!("canvas {id}")))?;
        let doc = self
            .history(id, current, Some(revision))
            .await?
            .selected
            .ok_or_else(|| CanvasError::NotFound(format!("canvas {id} revision {revision}")))?;
        self.verify_assets(id, &references(&doc).collect()).await?;
        Ok(doc)
    }

    pub(super) async fn sweep_unreferenced_assets(
        &self,
        id: &str,
        current: &CanvasDoc,
    ) -> Result<usize, CanvasError> {
        let mut referenced = self.history(id, current, None).await?.assets;
        referenced.extend(references(current));
        self.sweep_assets_with(id, &referenced).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CanvasError, CanvasStore};
    use aleph_protocol::canvas::{CanvasOp, FracIndex, Shape, ShapeCommon};
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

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
        fs::write(&path, b"bad").unwrap();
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
