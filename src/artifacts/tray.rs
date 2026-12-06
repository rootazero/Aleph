//! The private, short-lived workspace tray for one verified Gateway user.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use aleph_protocol::artifact::{DOWNLOAD_CHUNK_BYTES, MAX_ARTIFACT_BYTES};
use aleph_protocol::workspace_tray::{TrayItem, TraySource};
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;

use super::store::publication_lock;
use crate::utils::filename::sanitize_filename;

const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const UPLOAD_IDLE_MS: i64 = 60 * 60 * 1000;
const MAX_PENDING_UPLOADS: usize = 4;
const CAPACITY: usize = 50;

pub(crate) fn new_item(
    id: Uuid,
    filename: &str,
    mime_type: &str,
    size: u64,
    source: TraySource,
) -> TrayItem {
    TrayItem {
        id,
        filename: sanitize_filename(filename),
        mime_type: super::store::normalize_mime(mime_type),
        size,
        pinned_at: now(),
        source,
    }
}

pub(crate) struct TrayStore {
    root: PathBuf,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn not_found() -> std::io::Error {
    std::io::Error::new(ErrorKind::NotFound, "Tray item not found")
}

fn invalid(message: &'static str) -> std::io::Error {
    std::io::Error::new(ErrorKind::InvalidInput, message)
}

async fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path).await {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

async fn metadata(path: &Path) -> std::io::Result<TrayItem> {
    let file = fs::File::open(path.join("item.json")).await?;
    let mut content = Vec::new();
    file.take(16 * 1024).read_to_end(&mut content).await?;
    serde_json::from_slice(&content).map_err(std::io::Error::other)
}

async fn matches_chunk(file: &mut fs::File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    let mut saved = vec![0; bytes.len()];
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    file.read_exact(&mut saved).await?;
    if saved != bytes {
        return Err(invalid("Tray retry has different bytes"));
    }
    Ok(())
}

impl TrayStore {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn owner_dir(&self, owner: &str) -> PathBuf {
        self.root
            .join(hex::encode(Sha256::digest(owner.as_bytes())))
    }

    async fn retained(dir: &Path) -> std::io::Result<Vec<TrayItem>> {
        let mut items = Vec::new();
        let mut entries = match fs::read_dir(dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(items),
            Err(error) => return Err(error),
        };
        let cutoff = now().saturating_sub(RETENTION_MS);
        while let Some(entry) = entries.next_entry().await? {
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| Uuid::parse_str(name).ok())
            else {
                continue;
            };
            let item = metadata(&entry.path()).await?;
            if item.id != id || item.pinned_at <= cutoff {
                remove(&entry.path()).await?;
            } else {
                items.push(item);
            }
        }
        items.sort_unstable_by_key(|item| std::cmp::Reverse((item.pinned_at, item.id)));
        for item in items.drain(CAPACITY.min(items.len())..) {
            remove(&dir.join(item.id.to_string())).await?;
        }
        Ok(items)
    }

    pub async fn list(&self, owner: &str) -> std::io::Result<Vec<TrayItem>> {
        let dir = self.owner_dir(owner);
        let _guard = publication_lock(&dir).lock_owned().await;
        Self::retained(&dir).await
    }

    pub async fn pin_artifact(&self, owner: &str, item: TrayItem) -> std::io::Result<TrayItem> {
        let dir = self.owner_dir(owner);
        let _guard = publication_lock(&dir).lock_owned().await;
        fs::create_dir_all(&dir).await?;
        let stage = dir.join("reference");
        remove(&stage).await?;
        fs::create_dir(&stage).await?;
        fs::write(stage.join("item.json"), serde_json::to_vec(&item)?).await?;
        fs::rename(&stage, dir.join(item.id.to_string())).await?;
        Self::retained(&dir).await?;
        Ok(item)
    }

    /// Writes a bounded chunk. Publication and retries are serialized per owner,
    /// while independent uploads use separate bounded staging directories.
    pub async fn put_chunk(
        &self,
        owner: &str,
        item: TrayItem,
        offset: u64,
        bytes: &[u8],
    ) -> std::io::Result<Option<TrayItem>> {
        if item.size > MAX_ARTIFACT_BYTES
            || offset > item.size
            || (offset > 0 && offset == item.size)
            || !offset.is_multiple_of(DOWNLOAD_CHUNK_BYTES)
            || bytes.len() as u64 != (item.size - offset).min(DOWNLOAD_CHUNK_BYTES)
        {
            return Err(invalid("Invalid tray upload range"));
        }
        let dir = self.owner_dir(owner);
        let _guard = publication_lock(&dir).lock_owned().await;
        let finished = dir.join(item.id.to_string());
        let same_upload = |saved: &TrayItem| {
            matches!(saved.source, TraySource::File)
                && saved.size == item.size
                && saved.filename == item.filename
                && saved.mime_type == item.mime_type
        };
        if let Ok(saved) = metadata(&finished).await {
            if !same_upload(&saved) {
                return Err(invalid("Tray upload does not match the saved file"));
            }
            if saved.pinned_at <= now().saturating_sub(RETENTION_MS) {
                remove(&finished).await?;
                return Err(not_found());
            }
            matches_chunk(
                &mut fs::File::open(finished.join("data")).await?,
                offset,
                bytes,
            )
            .await?;
            return Ok(Some(saved));
        }
        let uploads = dir.join("uploads");
        let stage = uploads.join(item.id.to_string());
        if offset == 0 {
            fs::create_dir_all(&uploads).await?;
            let mut entries = fs::read_dir(&uploads).await?;
            let cutoff = std::time::SystemTime::now()
                - std::time::Duration::from_millis(UPLOAD_IDLE_MS as u64);
            let mut pending = 0;
            while let Some(entry) = entries.next_entry().await? {
                if entry.metadata().await?.modified()? < cutoff {
                    remove(&entry.path()).await?;
                } else {
                    pending += 1;
                }
            }
            if !fs::try_exists(&stage).await? {
                if pending >= MAX_PENDING_UPLOADS {
                    return Err(invalid("Too many tray uploads are in progress"));
                }
                fs::create_dir(&stage).await?;
                fs::write(stage.join("item.json"), serde_json::to_vec(&item)?).await?;
            }
        }
        let saved = metadata(&stage).await?;
        if saved.id != item.id || !same_upload(&saved) {
            return Err(invalid("Tray upload does not match the staged file"));
        }
        let mut file = fs::OpenOptions::new()
            .create(offset == 0)
            .read(true)
            .write(true)
            .truncate(false)
            .open(stage.join("data"))
            .await?;
        let length = file.metadata().await?.len();
        let end = offset + bytes.len() as u64;
        if offset > length {
            return Err(invalid("Tray upload offset changed"));
        }
        if length >= end {
            matches_chunk(&mut file, offset, bytes).await?;
        } else {
            // A previous write may have stopped between chunks.
            file.set_len(offset).await?;
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            file.write_all(bytes).await?;
        }
        if end < item.size {
            return Ok(None);
        }
        file.sync_data().await?;
        drop(file);
        fs::rename(&stage, finished).await?;
        Self::retained(&dir).await?;
        Ok(Some(saved))
    }

    pub async fn remove(&self, owner: &str, id: Uuid) -> std::io::Result<()> {
        let dir = self.owner_dir(owner);
        let _guard = publication_lock(&dir).lock_owned().await;
        let path = dir.join(id.to_string());
        metadata(&path).await?;
        remove(&path).await
    }

    pub async fn read(
        &self,
        owner: &str,
        id: Uuid,
        offset: u64,
    ) -> std::io::Result<(TrayItem, Vec<u8>)> {
        let dir = self.owner_dir(owner);
        let _guard = publication_lock(&dir).lock_owned().await;
        let path = dir.join(id.to_string());
        let item = metadata(&path).await?;
        if item.pinned_at <= now().saturating_sub(RETENTION_MS) {
            remove(&path).await?;
            return Err(not_found());
        }
        let mut bytes = Vec::new();
        if matches!(item.source, TraySource::File) {
            if offset > item.size {
                return Err(invalid("Invalid tray read offset"));
            }
            let mut file = fs::File::open(path.join("data")).await?;
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            let length = (item.size - offset).min(DOWNLOAD_CHUNK_BYTES) as usize;
            bytes.resize(length, 0);
            file.read_exact(&mut bytes).await?;
        }
        Ok((item, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn publishes_only_complete_uploads_and_handles_interleaved_retries() {
        let temp = tempfile::tempdir().unwrap();
        let tray = TrayStore::new(temp.path().to_path_buf());
        let first = new_item(
            Uuid::new_v4(),
            "payload.bin",
            "application/octet-stream",
            DOWNLOAD_CHUNK_BYTES + 1,
            TraySource::File,
        );
        let second = new_item(
            Uuid::new_v4(),
            "small.txt",
            "text/plain",
            1,
            TraySource::File,
        );
        let chunk = vec![7; DOWNLOAD_CHUNK_BYTES as usize];
        assert!(tray
            .put_chunk("owner", first.clone(), 0, &chunk)
            .await
            .unwrap()
            .is_none());
        assert!(tray.list("owner").await.unwrap().is_empty());
        tray.put_chunk("owner", second, 0, b"x")
            .await
            .unwrap()
            .unwrap();
        assert!(tray
            .put_chunk("owner", first.clone(), 0, &chunk)
            .await
            .unwrap()
            .is_none());
        let saved = tray
            .put_chunk("owner", first.clone(), DOWNLOAD_CHUNK_BYTES, b"!")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.id, first.id);
        assert!(tray
            .put_chunk("owner", first.clone(), DOWNLOAD_CHUNK_BYTES, b"!")
            .await
            .unwrap()
            .is_some());
        let failure = tray
            .put_chunk("owner", first, DOWNLOAD_CHUNK_BYTES, b"?")
            .await
            .unwrap_err();
        assert_eq!(failure.kind(), ErrorKind::InvalidInput);
        assert_eq!(tray.read("owner", saved.id, 0).await.unwrap().1, chunk);
        assert_eq!(
            tray.read("owner", saved.id, DOWNLOAD_CHUNK_BYTES)
                .await
                .unwrap()
                .1,
            b"!"
        );
    }

    #[tokio::test]
    async fn isolates_owners_and_removes_expired_items() {
        let temp = tempfile::tempdir().unwrap();
        let tray = TrayStore::new(temp.path().to_path_buf());
        let item = new_item(
            Uuid::new_v4(),
            "secret.txt",
            "text/plain",
            1,
            TraySource::File,
        );
        tray.put_chunk("one", item.clone(), 0, b"a")
            .await
            .unwrap()
            .unwrap();
        assert!(tray.list("two").await.unwrap().is_empty());
        assert_eq!(
            tray.read("two", item.id, 0).await.unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            tray.remove("two", item.id).await.unwrap_err().kind(),
            ErrorKind::NotFound
        );
        let path = tray.owner_dir("one").join(item.id.to_string());
        let expired = TrayItem {
            pinned_at: now() - RETENTION_MS,
            ..item
        };
        fs::write(
            path.join("item.json"),
            serde_json::to_vec(&expired).unwrap(),
        )
        .await
        .unwrap();
        assert!(tray.list("one").await.unwrap().is_empty());
        assert!(!path.exists());
    }
}
