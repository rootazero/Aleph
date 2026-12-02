use std::path::{Path, PathBuf};

use tokio::io::AsyncReadExt;

use crate::generation::{GenerationError, GenerationResult};

use super::batch::MAX_AUDIO_BYTES;

pub(super) async fn load_local(
    path: &Path,
    max_audio_bytes: usize,
) -> GenerationResult<(Vec<u8>, String, String)> {
    use std::path::Component;
    let path_buf = PathBuf::from(path);
    // Path-traversal guard: reject absolute paths and any `..` segments
    // before touching the filesystem. Combined with the extension allow-list
    // and a canonicalize() check, this blocks `../../etc/passwd.mp3`,
    // `/etc/passwd.mp3`, and symlink TOCTOU attempts that would otherwise
    // exfiltrate arbitrary files via the third-party API.
    let has_bad_components = path_buf
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
    if has_bad_components || path_buf.is_absolute() {
        return Err(GenerationError::invalid_parameters(
            format!(
                "Refusing to read '{}': path must be relative without '..' components",
                path_buf.display()
            ),
            Some("file_path".to_string()),
        ));
    }
    // The local path comes from user/LLM-controlled request fields
    // (`request.prompt` or `params.reference_audio`) and its bytes are
    // uploaded to a third-party API, so confine reads to recognized audio
    // file types instead of any path on disk.
    let ext = path_buf.extension().and_then(|s| s.to_str());
    if !is_audio_extension(ext) {
        return Err(GenerationError::invalid_parameters(
            format!(
                "Refusing to read '{}': expected an audio file (.mp3/.wav/.ogg/.flac/.m4a/.webm)",
                path_buf.display()
            ),
            Some("file_path".to_string()),
        ));
    }
    // Resolve symlinks to defeat TOCTOU; reject canonical paths that escape
    // the working directory via either `..` components OR absolute paths.
    //
    // The pre-fix check only rejected `Component::ParentDir` AFTER canonicalize.
    // A symlink whose target is an absolute path (e.g. `look.mp3 → /etc/passwd`)
    // canonicalizes to `/etc/passwd` — a Normal+Root-prefixed path with NO
    // ParentDir components — and would pass the old check. The upstream
    // check above rejects absolute INPUT paths, but does NOT cover absolute
    // SYMLINK TARGETS, which is the gap a hostile caller exploits.
    let canonical = tokio::fs::canonicalize(&path_buf).await.map_err(|e| {
        GenerationError::invalid_parameters(
            format!(
                "Failed to resolve audio file '{}': {}",
                path_buf.display(),
                e
            ),
            Some("file_path".to_string()),
        )
    })?;
    // Resolve the current working directory once for the descendant check.
    // If CWD itself cannot be canonicalized, fall back to rejecting any
    // absolute canonical path (a defense-in-depth posture).
    let cwd_canonical = tokio::fs::canonicalize(".").await.ok();
    let escapes_cwd = match &cwd_canonical {
        Some(cwd) => !canonical.starts_with(cwd),
        None => canonical.is_absolute(),
    };
    if canonical
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || escapes_cwd
    {
        return Err(GenerationError::invalid_parameters(
            format!(
                "Refusing to read '{}': symlink target escapes working directory",
                path_buf.display()
            ),
            Some("file_path".to_string()),
        ));
    }
    let path_buf = canonical;
    // Async read: a blocking std::fs::read here would stall the tokio
    // worker thread for large audio files.
    let mut file = open_audio(&path_buf).await.map_err(|e| {
        GenerationError::invalid_parameters(
            format!("Failed to open audio file: {e}"),
            Some("file_path".to_string()),
        )
    })?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(max_audio_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| {
            GenerationError::invalid_parameters(
                format!("Failed to read audio file '{}': {}", path_buf.display(), e),
                Some("file_path".to_string()),
            )
        })?;
    let name = path_buf
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio.bin")
        .to_string();
    let mime = mime_from_extension(ext);
    Ok((bytes, name, mime))
}

fn is_audio_extension(ext: Option<&str>) -> bool {
    matches!(
        ext.unwrap_or("").to_lowercase().as_str(),
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "mp4" | "webm"
    )
}

pub(super) fn mime_from_extension(ext: Option<&str>) -> String {
    match ext.unwrap_or("").to_lowercase().as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" | "mp4" => "audio/mp4",
        "webm" => "audio/webm",
        _ => "application/octet-stream",
    }
    .to_string()
}

#[cfg(test)]
#[test]
fn mime_from_extension_known_types() {
    assert_eq!(mime_from_extension(Some("mp3")), "audio/mpeg");
    assert_eq!(mime_from_extension(Some("WAV")), "audio/wav");
    assert_eq!(mime_from_extension(Some("flac")), "audio/flac");
    assert_eq!(mime_from_extension(None), "application/octet-stream");
    assert_eq!(mime_from_extension(Some("xyz")), "application/octet-stream");
}

async fn open_audio(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path).await?;
    if !file.metadata().await?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "audio source is not a regular file",
        ));
    }
    Ok(file)
}

pub(crate) async fn read_cached_audio(path: &Path) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_audio(path)
        .await?
        .take(MAX_AUDIO_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    anyhow::ensure!(bytes.len() <= MAX_AUDIO_BYTES, "voice input exceeds 25 MiB");
    Ok(bytes)
}
