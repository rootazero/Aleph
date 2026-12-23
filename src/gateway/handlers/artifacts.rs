//! Artifact metadata RPCs.
//!
//! Methods:
//! - `artifacts.list       { session_key }`      → `{ session_key, items, count }`
//! - `artifacts.read_text  { session_key, id }`  → `{ id, …, content, truncated }`
//! - `session.export_html  { session_key }`      → `{ url, filename, size }`
//!
//! These are pure I/O (R4): they parse params, ask core, and serialize. Where
//! the bytes live is [`crate::artifacts::ArtifactStore`]'s business; how the
//! exported document is built is [`crate::export`]'s. Nothing here decides
//! either — the only thing this file owns is the shape of the JSON.
//!
//! The `url` on every item is the [`crate::gateway::security::ArtifactCapabilities`]
//! capability route: `/artifact/<cap>/<id>/<filename>`. Minting it here is the
//! point — this RPC arrives over an already-authenticated WS connection, and
//! the capability is how that authentication is carried to the byte route,
//! which has no session of its own.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::json;

use crate::artifacts::{ArtifactOrigin, ArtifactRecord, ArtifactStore};
use crate::gateway::security::ArtifactCapabilities;
use crate::gateway::session_store::SessionStore;
use crate::sync_primitives::Arc;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

use super::super::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, RESOURCE_NOT_FOUND,
};
use super::super::router::SessionKey;
use super::parse_params;

mod tray;
pub use tray::handle_workspace_tray;

/// Largest slice of a text artifact returned as a preview.
///
/// Matches `fs.read_file`'s ceiling: both feed the same reading pane, and a
/// user who can preview half a megabyte of a project file would rightly ask why
/// the attachment beside it stops sooner. The pane is for *reading*, not for
/// shipping bytes — the capability URL is still there for the whole file.
const TEXT_PREVIEW_CAP: usize = 512 * 1024;
// Base64 for one image fits comfortably within the Web v1 response budget.
const IMAGE_PREVIEW_CAP: u64 = 256 * 1024;

fn can_preview_image(record: &ArtifactRecord) -> bool {
    record.size <= IMAGE_PREVIEW_CAP
        && matches!(record.mime_type.as_str(), "image/png" | "image/jpeg")
}

fn image_dimensions_are_bounded(mime: &str, bytes: &[u8]) -> bool {
    let format = match mime {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        _ => return false,
    };
    image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_dimensions()
        .is_ok_and(|(width, height)| {
            (1..=4096).contains(&width)
                && (1..=4096).contains(&height)
                && u64::from(width) * u64::from(height) <= 8 * 1024 * 1024
        })
}

/// Percent-encode set for the filename path segment of an artifact URL.
///
/// Filenames are already sanitized by the store (no directory components), but
/// they can still hold spaces, `#`, `?` and non-ASCII — all of which change how
/// a URL parses. `-`, `_` and `.` stay literal so an extension is still legible
/// in the address bar.
const URL_SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.');

/// Params for every RPC in this file: one session, addressed by key.
#[derive(Debug, Deserialize)]
pub struct SessionScopeParams {
    pub session_key: String,
}

/// Parse and canonicalise the session key, or return the error response.
///
/// Round-tripping through [`SessionKey`] matters: producers stamp artifacts
/// with `SessionKey::to_key_string()`, so a caller passing a legacy spelling
/// must be normalised to the same string or it would read an empty session.
// Same trade-off as `parse_params`: `JsonRpcResponse` is a large `Err` variant,
// but boxing it would make every handler call site unwrap a `Box` to return it.
#[allow(clippy::result_large_err)]
fn resolve_session(request: &JsonRpcRequest, raw: &str) -> Result<SessionKey, JsonRpcResponse> {
    SessionKey::from_key_string(raw).ok_or_else(|| {
        JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "Invalid session_key format",
        )
    })
}

/// The Task-6 addressed-key check (`gateway::visibility`), shared by every
/// handler in this file: resolve the session's metadata and deny with the
/// same `not_found_response` a missing key would produce (no existence
/// oracle) unless it is visible to the current caller.
async fn deny_unless_visible(
    request: &JsonRpcRequest,
    sessions: &dyn SessionStore,
    key: &SessionKey,
) -> Option<JsonRpcResponse> {
    match sessions.get_metadata(key).await {
        Ok(Some(meta)) if crate::gateway::visibility::session_visible(&meta) => None,
        _ => Some(crate::gateway::visibility::not_found_response(
            request.id.clone(),
        )),
    }
}

/// Build the capability URL for one record.
fn artifact_url(cap: &str, record: &ArtifactRecord) -> String {
    let filename = utf8_percent_encode(&record.filename, URL_SEGMENT_ENCODE_SET);
    format!("/artifact/{cap}/{}/{filename}", record.id)
}

/// Serialize one record for the wire, including its capability URL.
fn record_json(cap: &str, record: &ArtifactRecord) -> serde_json::Value {
    json!({
        "id": record.id,
        "filename": record.filename,
        "mime_type": record.mime_type,
        "size": record.size,
        "origin": record.origin,
        "run_id": record.run_id,
        "created_at": record.created_at,
        "url": artifact_url(cap, record),
    })
}

// ─── artifacts.list ──────────────────────────────────────────────────────────

/// `artifacts.list { session_key }` → every artifact of a session, newest first.
///
/// This is the authoritative read. The `session.artifact` event on the bus is a
/// content-free invalidation ping — the `agent_trace` stream is deliberately
/// lossy, so a client that treated live events as the record would show ghosts
/// the moment a frame is dropped. Clients re-read this list instead.
///
/// P1 (spec §11-1c): `sessions` is the same addressed-key check every other
/// session-scoped RPC uses (`gateway::visibility::session_visible`), applied
/// here as defense in depth — the store itself is already session-keyed and
/// cross-session-proof, but this handler must not depend on `sessions.list`
/// having filtered the key out first.
pub async fn handle_list(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    list(request, store, sessions, true).await
}

/// Lists metadata without minting a transferable download URL.
pub async fn handle_summary(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    list(request, store, sessions, false).await
}

async fn list(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
    include_download: bool,
) -> JsonRpcResponse {
    let params: SessionScopeParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let key = match resolve_session(&request, &params.session_key) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if let Some(resp) = deny_unless_visible(&request, &*sessions, &key).await {
        return resp;
    }
    let session_key = key.to_key_string();

    let records = match store.list(&session_key).await {
        Ok(r) => r,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to list artifacts: {e}"),
            );
        }
    };

    let items: Vec<serde_json::Value> = if include_download {
        let cap = ArtifactCapabilities::mint(&session_key);
        records.iter().map(|r| record_json(&cap, r)).collect()
    } else {
        records
            .iter()
            .take(crate::artifacts::MAX_ARTIFACTS_PER_SESSION)
            .map(|record| {
                json!({
                    "id": record.id,
                    "filename": record.filename,
                    "mime_type": record.mime_type,
                    "size": record.size,
                    "origin": record.origin,
                    "text_preview": aleph_protocol::artifact::is_previewable_text(&record.mime_type),
                    "image_preview": can_preview_image(record),
                    "browser_preview": record.is_rendered_html(),
                })
            })
            .collect()
    };
    let count = items.len();

    JsonRpcResponse::success(
        request.id,
        json!({
            "session_key": session_key,
            "items": items,
            "count": count,
        }),
    )
}

// ─── artifacts.read_text ─────────────────────────────────────────────────────

/// Params for the scoped artifact preview methods.
#[derive(Debug, Deserialize)]
pub struct PreviewParams {
    pub session_key: String,
    pub id: String,
}

/// Reads a bounded raster preview on the authenticated Panel connection.
pub async fn handle_read_image(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    use crate::artifacts::ArtifactError;

    let params: PreviewParams = match parse_params(&request) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let key = match resolve_session(&request, &params.session_key) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if let Some(response) = deny_unless_visible(&request, &*sessions, &key).await {
        return response;
    }

    match store
        .read_with_limit(&key.to_key_string(), &params.id, IMAGE_PREVIEW_CAP)
        .await
    {
        Ok((record, bytes))
            if can_preview_image(&record)
                && image_dimensions_are_bounded(&record.mime_type, &bytes) =>
        {
            JsonRpcResponse::success(
                request.id,
                json!({
                    "id": record.id,
                    "filename": record.filename,
                    "mime_type": record.mime_type,
                    "size": record.size,
                    "data": STANDARD.encode(bytes),
                }),
            )
        }
        Ok(_) | Err(ArtifactError::TooLarge { .. }) => {
            JsonRpcResponse::error(request.id, INVALID_PARAMS, "Artifact has no raster preview")
        }
        Err(ArtifactError::NotFound(_) | ArtifactError::InvalidId(_)) => {
            JsonRpcResponse::error(request.id, RESOURCE_NOT_FOUND, "Artifact not found")
        }
        Err(error) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to read artifact: {error}"),
        ),
    }
}

/// Read one bounded portion of an artifact on the authenticated connection.
pub async fn handle_read_chunk(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    use crate::artifacts::ArtifactError;
    use aleph_protocol::artifact::{ReadChunkParams, ReadChunkResult, DOWNLOAD_CHUNK_BYTES};

    let params: ReadChunkParams = match parse_params(&request) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let key = match resolve_session(&request, &params.session_key) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if let Some(response) = deny_unless_visible(&request, &*sessions, &key).await {
        return response;
    }

    match store
        .read_chunk(
            &key.to_key_string(),
            &params.id,
            params.offset,
            DOWNLOAD_CHUNK_BYTES,
        )
        .await
    {
        Ok((record, bytes)) => JsonRpcResponse::success(
            request.id,
            json!(ReadChunkResult {
                filename: record.filename,
                size: record.size,
                offset: params.offset,
                data: STANDARD.encode(bytes),
            }),
        ),
        Err(ArtifactError::InvalidOffset) => JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Artifact offset is outside the file",
        ),
        Err(ArtifactError::NotFound(_) | ArtifactError::InvalidId(_)) => {
            JsonRpcResponse::error(request.id, RESOURCE_NOT_FOUND, "Artifact not found")
        }
        Err(error) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to read artifact: {error}"),
        ),
    }
}

/// `artifacts.read_text { session_key, id }` → a bounded UTF-8 preview.
///
/// # Why this exists rather than a `fetch` from the Panel
///
/// The Panel speaks one protocol — JSON-RPC over the authenticated WebSocket —
/// and has no HTTP client at all. Reading the capability URL from WASM would
/// mean introducing one, plus a second authorization story for bytes that
/// already have one. This mirrors `fs.read_file`, which serves the file preview
/// a few pixels lower in the very same pane.
///
/// # Why it refuses non-text
///
/// Handing back `String::from_utf8_lossy` of a PNG is not a preview, it is
/// mojibake with a scroll bar. The predicate is
/// [`aleph_protocol::artifact::is_previewable_text`] — shared with the Panel so
/// the side that *offers* the preview and the side that *serves* it cannot
/// disagree about which rows are readable.
pub async fn handle_read_text(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params: PreviewParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let key = match resolve_session(&request, &params.session_key) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if let Some(resp) = deny_unless_visible(&request, &*sessions, &key).await {
        return resp;
    }
    let session_key = key.to_key_string();

    let (record, bytes) = match store.read(&session_key, &params.id).await {
        Ok(pair) => pair,
        Err(
            e @ (crate::artifacts::ArtifactError::NotFound(_)
            | crate::artifacts::ArtifactError::InvalidId(_)),
        ) => {
            return JsonRpcResponse::error(request.id, RESOURCE_NOT_FOUND, e.to_string());
        }
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to read artifact: {e}"),
            );
        }
    };

    if !aleph_protocol::artifact::is_previewable_text(&record.mime_type) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "artifact {} is {}, which has no text preview",
                record.id, record.mime_type
            ),
        );
    }

    let (content, truncated) = truncate_utf8(&bytes, TEXT_PREVIEW_CAP);

    JsonRpcResponse::success(
        request.id,
        json!({
            "id": record.id,
            "filename": record.filename,
            "mime_type": record.mime_type,
            "size": record.size,
            "content": content,
            "truncated": truncated,
        }),
    )
}

/// Take at most `cap` bytes, cutting on a UTF-8 character boundary.
///
/// Slicing at a fixed offset would split a multi-byte character and hand the
/// reader a U+FFFD at the seam — for CJK text that is every truncation, not an
/// edge case.
fn truncate_utf8(bytes: &[u8], cap: usize) -> (String, bool) {
    if bytes.len() <= cap {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    // A UTF-8 continuation byte matches 0b10xxxxxx; walk back to a leading byte.
    let mut end = cap;
    while end > 0 && (bytes[end] & 0xC0) == 0x80 {
        end -= 1;
    }
    (String::from_utf8_lossy(&bytes[..end]).into_owned(), true)
}

// ─── session.export_html ─────────────────────────────────────────────────────

/// Params for the transcript export, which defaults to the original HTML format.
#[derive(Debug, Deserialize)]
struct ExportSessionParams {
    session_key: String,
    #[serde(default)]
    format: ExportFormat,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ExportFormat {
    #[default]
    Html,
    Markdown,
}

struct SessionExport {
    title: String,
    messages: Vec<crate::export::ExportMessage>,
    artifacts: Vec<crate::export::ExportArtifact>,
}

impl SessionExport {
    fn for_transfer(self, private: bool) -> Self {
        if !private {
            return self;
        }
        Self {
            title: crate::session::projection::PRIVATE_RESEARCH_PLACEHOLDER.into(),
            messages: Vec::new(),
            artifacts: Vec::new(),
        }
    }
}

/// `session.export_html { session_key, format? }` → a session transcript.
///
/// HTML is the default. Both formats use the same visible session and
/// artifact store, capability-addressing and lifetime as other artifacts.
pub async fn handle_export_html(
    request: JsonRpcRequest,
    store: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params: ExportSessionParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let key = match resolve_session(&request, &params.session_key) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if let Some(resp) = deny_unless_visible(&request, &*sessions, &key).await {
        return resp;
    }
    let session_key = key.to_key_string();

    let messages = match sessions.get_history(&key, None).await {
        Ok(m) => m,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to read session history: {e}"),
            );
        }
    };
    let export_messages: Vec<crate::export::ExportMessage> = messages
        .into_iter()
        .map(|m| crate::export::ExportMessage {
            // Timestamp first: `role`/`content` move out of `m`, and the
            // accessor needs `m` whole.
            timestamp: m.rfc3339(),
            role: m.role,
            text: m.content,
        })
        .collect();

    let export_artifacts = if params.format == ExportFormat::Html {
        let records = match store.list(&session_key).await {
            Ok(r) => r,
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("Failed to list artifacts: {e}"),
                );
            }
        };
        let embeddable = embeddable_records(&records);
        crate::export::collect_artifacts(&store, &session_key, &embeddable).await
    } else {
        Vec::new()
    };

    let title = match sessions.get_metadata(&key).await {
        Ok(Some(meta)) => meta
            .label
            .or(meta.derived_title)
            .or(meta.topic)
            .unwrap_or_else(|| session_key.clone()),
        _ => session_key.clone(),
    };

    // Check after all asynchronous reads, before either renderer sees any content.
    let export = SessionExport {
        title,
        messages: export_messages,
        artifacts: export_artifacts,
    }
    .for_transfer(crate::research::is_private_session(&session_key));

    // Refuse before the document is built: the store would reject it anyway,
    // and a session this large deserves an explanation rather than a storage
    // error on a document that was already rendered in full.
    let projected = crate::export::exported_document_bytes(
        export.messages.iter().map(|m| m.text.len() as u64).sum(),
        &export.artifacts,
    );
    if projected > crate::export::MAX_EXPORTED_DOCUMENT_BYTES {
        return JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!(
                "Failed to export the session: the document would be {projected} bytes, over the {} byte limit",
                crate::export::MAX_EXPORTED_DOCUMENT_BYTES
            ),
        );
    }

    let (document, extension, media_type) = match params.format {
        ExportFormat::Html => (
            crate::export::render_session_html(&export.title, &export.messages, &export.artifacts),
            "html",
            "text/html",
        ),
        ExportFormat::Markdown => (
            render_session_markdown(&export.title, &export.messages),
            "md",
            "text/markdown",
        ),
    };

    // The projection counts the transcript text before markup is added.
    if document.len() as u64 > crate::export::MAX_EXPORTED_DOCUMENT_BYTES {
        return JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!(
                "Failed to export the session: the document is {} bytes, over the {} byte limit",
                document.len(),
                crate::export::MAX_EXPORTED_DOCUMENT_BYTES
            ),
        );
    }

    let filename = format!(
        "aleph-session-{}.{extension}",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );

    let record = match store
        .put(
            &session_key,
            None,
            ArtifactOrigin::Export,
            &filename,
            media_type,
            document.as_bytes(),
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to store the exported document: {e}"),
            );
        }
    };

    let cap = ArtifactCapabilities::mint(&session_key);
    JsonRpcResponse::success(
        request.id,
        json!({
            "url": artifact_url(&cap, &record),
            "id": record.id,
            "filename": record.filename,
            "size": record.size,
        }),
    )
}

fn render_session_markdown(title: &str, messages: &[crate::export::ExportMessage]) -> String {
    let title = title.replace(['\r', '\n'], " ");
    let mut document = format!("# {title}\n\n");
    for message in messages {
        let speaker = match message.role.as_str() {
            "user" => "🧑 User",
            "assistant" => "🤖 Aleph",
            _ => continue,
        };
        let body = message.text.trim();
        if !body.is_empty() {
            document.push_str("## ");
            document.push_str(speaker);
            document.push_str("\n\n");
            document.push_str(body);
            document.push_str("\n\n");
        }
    }
    document
}

/// Which of a session's artifacts a transcript export may embed.
///
/// Everything except earlier exports. An export is itself stored as an artifact
/// of the session, so embedding one would make each export carry all of its
/// predecessors — quadratic growth from a self-referential document. Published
/// deliverables are *not* excluded: the transcript is the complete record of
/// the session, and the work product is part of that record.
fn embeddable_records(records: &[ArtifactRecord]) -> Vec<ArtifactRecord> {
    records
        .iter()
        .filter(|r| r.origin != ArtifactOrigin::Export)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::caller_identity::CALLER_USER;
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use tempfile::TempDir;

    fn req(method: &str, params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params: Some(params),
            id: Some(json!(1)),
        }
    }

    /// A `SessionStore` backing the addressed-key visibility check every
    /// handler in this file now applies (P1, defense in depth). Each test
    /// gets its own on-disk store — real production artifacts always belong
    /// to a session `AgentInstance::get_or_create_session` already created,
    /// so fixtures create the session too rather than special-casing an
    /// "artifact with no session row" shape that cannot occur in practice.
    fn session_store(temp: &TempDir) -> Arc<dyn SessionStore> {
        Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().to_path_buf(),
                ..Default::default()
            })
            .expect("file session store"),
        )
    }

    /// Create `session_key`, optionally stamped as owned by `owner` (mirrors
    /// `gateway::visibility`'s own test helpers). `None` leaves it a
    /// legacy/unstamped row, visible to an unrestricted caller and to the
    /// [`crate::gateway::security::store::OWNER_USER_ID`] owner-by-absence.
    async fn create_session(
        sessions: &Arc<dyn SessionStore>,
        session_key: &str,
        owner: Option<&str>,
    ) {
        let key = SessionKey::from_key_string(session_key).expect("valid session_key fixture");
        let attribution = owner.map(crate::scope::ScopeAttribution::personal);
        crate::scope::with_scope(attribution, sessions.get_or_create(&key))
            .await
            .expect("get_or_create");
    }

    async fn store_with_one_artifact(session_key: &str) -> (TempDir, Arc<ArtifactStore>) {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(ArtifactStore::new(tmp.path().to_path_buf()));
        store
            .put(
                session_key,
                Some("run-1"),
                ArtifactOrigin::Outbound,
                "chart one.png",
                "image/png",
                b"not really a png",
            )
            .await
            .expect("put");
        (tmp, store)
    }

    #[tokio::test]
    async fn list_returns_items_with_capability_urls() {
        let session_key = "agent:main:main";
        let (_tmp, store) = store_with_one_artifact(session_key).await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, None).await;

        let resp = handle_list(
            req("artifacts.list", json!({ "session_key": session_key })),
            store,
            sessions,
        )
        .await;

        let result = resp.result.expect("expected success");
        assert_eq!(result["count"], 1);
        let item = &result["items"][0];
        assert_eq!(item["mime_type"], "image/png");
        assert_eq!(item["origin"], "outbound");
        assert_eq!(item["run_id"], "run-1");
        assert_eq!(item["filename"], "chart one.png");

        let url = item["url"].as_str().expect("url");
        let id = item["id"].as_str().expect("id");
        // Space is encoded, the extension is not, and the id is a path segment.
        assert!(url.ends_with(&format!("/{id}/chart%20one.png")), "{url}");
        assert!(url.starts_with("/artifact/"), "{url}");
    }

    #[tokio::test]
    async fn list_url_carries_a_capability_scoped_to_that_session() {
        let session_key = "agent:main:main";
        let (_tmp, store) = store_with_one_artifact(session_key).await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, None).await;

        let resp = handle_list(
            req("artifacts.list", json!({ "session_key": session_key })),
            store,
            sessions,
        )
        .await;
        let url = resp.result.expect("success")["items"][0]["url"]
            .as_str()
            .expect("url")
            .to_string();
        let cap = url.split('/').nth(2).expect("cap segment");

        assert!(ArtifactCapabilities::validate(cap, session_key));
        assert!(!ArtifactCapabilities::validate(cap, "agent:other:main"));
    }

    #[tokio::test]
    async fn list_of_a_session_without_artifacts_is_empty_not_an_error() {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(ArtifactStore::new(tmp.path().to_path_buf()));
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, "agent:main:main", None).await;

        let resp = handle_list(
            req(
                "artifacts.list",
                json!({ "session_key": "agent:main:main" }),
            ),
            store,
            sessions,
        )
        .await;

        let result = resp.result.expect("expected success");
        assert_eq!(result["count"], 0);
        assert!(result["items"].as_array().expect("items").is_empty());
    }

    #[tokio::test]
    async fn list_rejects_a_malformed_session_key() {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(ArtifactStore::new(tmp.path().to_path_buf()));
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);

        let resp = handle_list(
            req("artifacts.list", json!({ "session_key": "not-a-session" })),
            store,
            sessions,
        )
        .await;

        assert_eq!(resp.error.expect("expected error").code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn list_requires_params() {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(ArtifactStore::new(tmp.path().to_path_buf()));
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);

        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "artifacts.list".to_string(),
            params: None,
            id: Some(json!(1)),
        };
        let resp = handle_list(request, store, sessions).await;
        assert_eq!(resp.error.expect("expected error").code, INVALID_PARAMS);
    }

    /// P1: bob cannot `artifacts.list` alice's session, even by naming its
    /// real (existing) key — NOT_FOUND, no oracle distinguishing "denied"
    /// from "never existed".
    #[tokio::test]
    async fn list_denies_a_foreign_owner() {
        let session_key = "agent:main:main";
        let (_tmp, store) = store_with_one_artifact(session_key).await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;

        let resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_list(
                    req("artifacts.list", json!({ "session_key": session_key })),
                    store,
                    sessions,
                )
                .await
            })
            .await;

        assert_eq!(resp.error.expect("expected error").code, RESOURCE_NOT_FOUND);
    }

    #[tokio::test]
    async fn summary_is_scoped_and_does_not_issue_download_credentials() {
        let session_key = "agent:main:main";
        let (_tmp, store) = store_with_one_artifact(session_key).await;
        for (filename, origin) in [
            ("deliverable.html", ArtifactOrigin::Deliverable),
            ("attachment.html", ArtifactOrigin::Inbound),
        ] {
            store
                .put(
                    session_key,
                    None,
                    origin,
                    filename,
                    "text/html",
                    b"<p>Report</p>",
                )
                .await
                .expect("put HTML");
        }
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;
        for caller in ["u-alice", "u-bob"] {
            let response = CALLER_USER
                .scope(
                    Some(caller.to_owned()),
                    handle_summary(
                        req("artifacts.summary", json!({ "session_key": session_key })),
                        store.clone(),
                        sessions.clone(),
                    ),
                )
                .await;
            if caller == "u-alice" {
                let result = response.result.expect("owner can read the summary");
                assert_eq!(result["count"], 3);
                for row in result["items"].as_array().unwrap() {
                    let filename = row["filename"].as_str().unwrap();
                    assert_eq!(row["browser_preview"], filename == "deliverable.html");
                    assert!(row.get("url").is_none());
                    if filename == "chart one.png" {
                        assert_eq!(row["text_preview"], false);
                        assert_eq!(row["image_preview"], true);
                    }
                }
            } else {
                assert_eq!(
                    response.error.expect("foreign owner").code,
                    RESOURCE_NOT_FOUND
                );
            }
        }
    }

    async fn store_with_text(
        session_key: &str,
        name: &str,
        mime: &str,
        body: &[u8],
    ) -> (TempDir, Arc<ArtifactStore>, String) {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(ArtifactStore::new(tmp.path().to_path_buf()));
        let record = store
            .put(session_key, None, ArtifactOrigin::Inbound, name, mime, body)
            .await
            .expect("put");
        (tmp, store, record.id)
    }

    #[tokio::test]
    async fn export_receipt_reads_the_full_visible_markdown_and_keeps_default_html() {
        use crate::gateway::session_store::types::MessageRecord;
        use aleph_protocol::artifact::{ReadChunkResult, READ_CHUNK_METHOD};

        let session_key = "agent:main:main";
        let key = SessionKey::from_key_string(session_key).unwrap();
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(ArtifactStore::new(tmp.path().join("artifacts")));
        let sessions = session_store(&tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;
        for i in 0..=201 {
            let (role, content) = match i {
                0 => ("system", "hidden context".into()),
                201 => ("assistant", "最后一条🧑".into()),
                _ => ("user", format!("turn {i}")),
            };
            sessions
                .append_message(
                    &key,
                    MessageRecord {
                        id: format!("m{i}"),
                        role: role.into(),
                        content,
                        timestamp: i + 1,
                        metadata: None,
                        input_tokens: 0,
                        output_tokens: 0,
                        tool_call_id: None,
                        tool_name: None,
                    },
                )
                .await
                .unwrap();
        }
        let export = |caller: &str, params| {
            CALLER_USER.scope(
                Some(caller.to_owned()),
                handle_export_html(
                    req("session.export_html", params),
                    store.clone(),
                    sessions.clone(),
                ),
            )
        };
        let params = json!({"session_key": session_key, "format": "markdown"});
        let denied = export("u-bob", params.clone()).await;
        assert_eq!(denied.error.unwrap().code, RESOURCE_NOT_FOUND);
        let html = export("u-alice", json!({"session_key": session_key}))
            .await
            .result
            .unwrap();
        assert!(html["filename"].as_str().unwrap().ends_with(".html"));
        assert!(html["url"].is_string() && html["size"].as_u64().unwrap() > 0);

        let receipt = export("u-alice", params).await.result.unwrap();
        assert!(receipt["filename"].as_str().unwrap().ends_with(".md"));
        assert!(receipt["url"].is_string());
        assert!(receipt["id"].is_string());
        let response = CALLER_USER
            .scope(
                Some("u-alice".into()),
                handle_read_chunk(
                    req(
                        READ_CHUNK_METHOD,
                        json!({"session_key": session_key, "id": receipt["id"], "offset": 0}),
                    ),
                    store,
                    sessions,
                ),
            )
            .await;
        let chunk: ReadChunkResult = serde_json::from_value(response.result.unwrap()).unwrap();
        let text = String::from_utf8(STANDARD.decode(chunk.data).unwrap()).unwrap();
        assert_eq!(receipt["filename"], chunk.filename);
        assert_eq!(receipt["size"], text.len());
        assert!(!text.contains("hidden context"));
        assert_eq!(text.matches("## 🧑 User").count(), 200);
        assert!(text.contains("turn 1\n"));
        assert!(text.ends_with("最后一条🧑\n\n"));
    }

    #[tokio::test]
    async fn download_reads_bounded_chunks_after_session_authorization() {
        use aleph_protocol::artifact::{ReadChunkResult, DOWNLOAD_CHUNK_BYTES, READ_CHUNK_METHOD};

        let session_key = "agent:main:main";
        let chunk = DOWNLOAD_CHUNK_BYTES as usize;
        let mut bytes = vec![7; chunk];
        bytes.extend_from_slice(b"tail");
        let (_tmp, store, id) = store_with_text(
            session_key,
            "deliverable.dat",
            "application/octet-stream",
            &bytes,
        )
        .await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;
        let read = |caller: &str, offset: u64| {
            CALLER_USER.scope(
                Some(caller.to_owned()),
                handle_read_chunk(
                    req(
                        READ_CHUNK_METHOD,
                        json!({"session_key": session_key, "id": id, "offset": offset}),
                    ),
                    store.clone(),
                    sessions.clone(),
                ),
            )
        };

        let first = read("u-alice", 0).await.result.unwrap();
        assert!(serde_json::to_vec(&first).unwrap().len() < 1024 * 1024);
        let first: ReadChunkResult = serde_json::from_value(first).unwrap();
        assert_eq!(first.filename, "deliverable.dat");
        assert_eq!(first.size, bytes.len() as u64);
        assert_eq!(first.offset, 0);
        assert_eq!(STANDARD.decode(first.data).unwrap(), bytes[..chunk]);
        let tail = read("u-alice", DOWNLOAD_CHUNK_BYTES).await.result.unwrap();
        let tail: ReadChunkResult = serde_json::from_value(tail).unwrap();
        assert_eq!(tail.offset, DOWNLOAD_CHUNK_BYTES);
        assert_eq!(STANDARD.decode(tail.data).unwrap(), b"tail");
        assert_eq!(
            read("u-bob", DOWNLOAD_CHUNK_BYTES)
                .await
                .error
                .unwrap()
                .code,
            RESOURCE_NOT_FOUND
        );
        assert_eq!(
            read("u-alice", bytes.len() as u64 + 1)
                .await
                .error
                .unwrap()
                .code,
            INVALID_PARAMS
        );
    }

    #[tokio::test]
    async fn image_preview_checks_format_size_and_session() {
        let session_key = "agent:main:main";
        let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQbN0NAAIsAWIjQg4GAAAAAElFTkSuQmCC").unwrap();
        let (_tmp, store, id) = store_with_text(session_key, "shot.png", "image/png", &png).await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;
        let preview = |caller: &str, key: &str, id: &str| {
            CALLER_USER.scope(
                Some(caller.to_owned()),
                handle_read_image(
                    req(
                        "artifacts.read_image",
                        json!({ "session_key": key, "id": id }),
                    ),
                    store.clone(),
                    sessions.clone(),
                ),
            )
        };

        let result = preview("u-alice", session_key, &id).await.result.unwrap();
        assert_eq!(result["id"], id);
        assert_eq!(result["mime_type"], "image/png");
        assert_eq!(
            STANDARD.decode(result["data"].as_str().unwrap()).unwrap(),
            png
        );
        assert!(result.get("url").is_none());
        assert_eq!(
            preview("u-alice", "agent:main:other", &id)
                .await
                .error
                .unwrap()
                .code,
            RESOURCE_NOT_FOUND
        );
        assert_eq!(
            preview("u-bob", session_key, &id).await.error.unwrap().code,
            RESOURCE_NOT_FOUND
        );

        for (mime, bytes) in [
            ("image/svg+xml", b"<svg/>".to_vec()),
            ("image/png", b"not a picture".to_vec()),
            ("image/png", vec![0; IMAGE_PREVIEW_CAP as usize + 1]),
        ] {
            let record = store
                .put(
                    session_key,
                    None,
                    ArtifactOrigin::Inbound,
                    "other",
                    mime,
                    &bytes,
                )
                .await
                .unwrap();
            assert_eq!(
                preview("u-alice", session_key, &record.id)
                    .await
                    .error
                    .unwrap()
                    .code,
                INVALID_PARAMS
            );
        }
    }

    #[tokio::test]
    async fn read_text_returns_the_body() {
        let session_key = "agent:main:main";
        let (_tmp, store, id) =
            store_with_text(session_key, "notes.md", "text/markdown", b"# Title\n\nbody").await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, None).await;

        let resp = handle_read_text(
            req(
                "artifacts.read_text",
                json!({ "session_key": session_key, "id": id }),
            ),
            store,
            sessions,
        )
        .await;

        let result = resp.result.expect("expected success");
        assert_eq!(result["content"], "# Title\n\nbody");
        assert_eq!(result["truncated"], false);
        assert_eq!(result["filename"], "notes.md");
    }

    #[tokio::test]
    async fn read_text_refuses_a_binary_artifact() {
        // Handing back `from_utf8_lossy` of a PNG is not a preview. The Panel
        // asks the same shared predicate before offering the click, so reaching
        // this arm means the two sides disagreed — it must be an error, not a
        // page of replacement characters.
        let session_key = "agent:main:main";
        let (_tmp, store, id) =
            store_with_text(session_key, "shot.png", "image/png", b"\x89PNG\r\n").await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, None).await;

        let resp = handle_read_text(
            req(
                "artifacts.read_text",
                json!({ "session_key": session_key, "id": id }),
            ),
            store,
            sessions,
        )
        .await;

        assert_eq!(resp.error.expect("expected error").code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn read_text_of_an_unknown_id_is_not_found() {
        let session_key = "agent:main:main";
        let (_tmp, store, _) = store_with_text(session_key, "a.txt", "text/plain", b"x").await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, None).await;

        for id in [
            uuid::Uuid::new_v4().to_string(),
            "../../etc/passwd".to_string(),
        ] {
            let resp = handle_read_text(
                req(
                    "artifacts.read_text",
                    json!({ "session_key": session_key, "id": id }),
                ),
                Arc::clone(&store),
                Arc::clone(&sessions),
            )
            .await;
            assert_eq!(
                resp.error.expect("expected error").code,
                RESOURCE_NOT_FOUND,
                "id {id}"
            );
        }
    }

    /// A reader scoped to one session must not be able to name another's bytes,
    /// even holding a valid id — the store looks only under the key it is given.
    /// The session named ("agent:other:main") never existing is itself now
    /// enough to deny (P1 addressed-key check), independent of the
    /// storage-layer isolation this test originally targeted.
    #[tokio::test]
    async fn read_text_cannot_reach_another_sessions_artifact() {
        let (_tmp, store, id) =
            store_with_text("agent:main:main", "secret.txt", "text/plain", b"s").await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, "agent:main:main", None).await;

        let resp = handle_read_text(
            req(
                "artifacts.read_text",
                json!({ "session_key": "agent:other:main", "id": id }),
            ),
            store,
            sessions,
        )
        .await;

        assert_eq!(resp.error.expect("expected error").code, RESOURCE_NOT_FOUND);
    }

    /// P1's own acceptance case (brief step 1): bob cannot `read_text` a real
    /// artifact belonging to alice's session — NOT_FOUND, and the storage row
    /// itself is untouched (alice can still read it after bob's denied call).
    #[tokio::test]
    async fn read_text_denies_a_foreign_owner_storage_row_intact() {
        let session_key = "agent:main:main";
        let (_tmp, store, id) =
            store_with_text(session_key, "secret.txt", "text/plain", b"alice's secret").await;
        let session_tmp = TempDir::new().expect("tempdir");
        let sessions = session_store(&session_tmp);
        create_session(&sessions, session_key, Some("u-alice")).await;

        let bob_resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_read_text(
                    req(
                        "artifacts.read_text",
                        json!({ "session_key": session_key, "id": id }),
                    ),
                    Arc::clone(&store),
                    Arc::clone(&sessions),
                )
                .await
            })
            .await;
        assert_eq!(
            bob_resp.error.expect("expected error").code,
            RESOURCE_NOT_FOUND
        );

        // The row is intact — alice (the owner) can still read it.
        let alice_resp = CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_read_text(
                    req(
                        "artifacts.read_text",
                        json!({ "session_key": session_key, "id": id }),
                    ),
                    store,
                    sessions,
                )
                .await
            })
            .await;
        assert_eq!(
            alice_resp.result.expect("alice's own row is untouched")["content"],
            "alice's secret"
        );
    }

    #[test]
    fn truncation_lands_on_a_character_boundary() {
        // Three-byte characters against a cap that falls mid-character: the
        // result must still be valid text, not a U+FFFD at the seam.
        let text = "中文内容".repeat(4);
        let (out, truncated) = truncate_utf8(text.as_bytes(), 10);
        assert!(truncated);
        assert!(!out.contains('\u{FFFD}'), "split a character: {out:?}");
        assert!(text.starts_with(&out), "{out:?}");
        assert!(out.len() <= 10);

        let (whole, truncated) = truncate_utf8(text.as_bytes(), text.len());
        assert!(!truncated);
        assert_eq!(whole, text);
    }

    #[test]
    fn private_summary_never_leaves_with_session() {
        use crate::export::{ExportArtifact, ExportMessage};
        use crate::session::projection::PRIVATE_RESEARCH_PLACEHOLDER;

        const PRIVATE_SENTINEL: &str = "PRIVATE_SENTINEL";
        for private in [true, false] {
            let export = SessionExport {
                title: format!("{PRIVATE_SENTINEL} derived title"),
                messages: vec![ExportMessage {
                    role: "assistant".into(),
                    timestamp: PRIVATE_SENTINEL.into(),
                    text: format!("{PRIVATE_SENTINEL} [citation](https://private.invalid/)"),
                }],
                artifacts: vec![ExportArtifact {
                    filename: format!("{PRIVATE_SENTINEL}.txt"),
                    mime_type: "text/plain".into(),
                    bytes: Some(b"secret".to_vec()),
                    size: 6,
                }],
            }
            .for_transfer(private);
            let html = crate::export::render_session_html(
                &export.title,
                &export.messages,
                &export.artifacts,
            );
            assert_eq!(html.contains("c2VjcmV0"), !private);
            for document in [
                html,
                render_session_markdown(&export.title, &export.messages),
            ] {
                assert_eq!(document.contains(PRIVATE_SENTINEL), !private);
                assert_eq!(document.contains("private.invalid"), !private);
                assert_eq!(document.contains(PRIVATE_RESEARCH_PLACEHOLDER), private);
            }
        }
    }

    /// Byte-budget behaviour is `export::collect_artifacts`' own business and
    /// is tested there. What belongs here is the transcript's *selection* rule.
    #[tokio::test]
    async fn an_export_never_embeds_an_earlier_export_but_keeps_the_deliverable() {
        let session_key = "agent:main:main";
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());

        let earlier = store
            .put(
                session_key,
                None,
                ArtifactOrigin::Export,
                "aleph-session-20260726-090000.html",
                "text/html",
                b"<p>an earlier export</p>",
            )
            .await
            .expect("put export");
        let deliverable = store
            .put(
                session_key,
                None,
                ArtifactOrigin::Deliverable,
                "q3-review.html",
                "text/html",
                b"<p>the work product</p>",
            )
            .await
            .expect("put deliverable");
        let attachment = store
            .put(
                session_key,
                None,
                ArtifactOrigin::Inbound,
                "notes.txt",
                "text/plain",
                b"kept",
            )
            .await
            .expect("put inbound");

        let kept = embeddable_records(&[earlier, deliverable, attachment]);

        let names: Vec<&str> = kept.iter().map(|r| r.filename.as_str()).collect();
        assert_eq!(
            names,
            vec!["q3-review.html", "notes.txt"],
            "prior exports are dropped; the deliverable is part of the record"
        );
    }
}
