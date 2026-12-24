//! Filesystem-browse RPCs for the cross-platform directory picker.
//!
//! These exist so every channel (Panel webview — local or remote-Tailnet,
//! future CLI prompt, future Bot) can pick a project directory the same
//! way: by browsing the **server's** filesystem through JSON-RPC, instead
//! of each channel reaching for its own native dialog. That makes:
//!
//! - Local web (`http://127.0.0.1:18790/`) — same flow as Tauri.
//! - Tauri shell webview — same flow as Local web (no more
//!   `alephShell.pickDirectory` cross-origin hole).
//! - Remote Tailnet web — actually correct: the user picks the directory
//!   the agent will run in, not a stray path from their laptop.
//!
//! Safety surface: every traversal/mutation is gated by
//! `ProjectsConfig::allowed_roots`. A path that doesn't canonicalise
//! into one of those roots' subtrees returns `-32600` and never touches
//! `fs::read_dir` / `fs::create_dir`.
//!
//! RPCs:
//! - `fs.allowed_roots`            → `{ roots: [{ label, path }] }`
//! - `fs.home_dir`                 → `{ path }`
//! - `fs.list_dir { path, show_hidden? }` → `{ path, parent?, entries: [{ name, path, is_dir }] }`
//! - `fs.create_dir { parent, name }`     → `{ path }`
//! - `fs.read_file { path }`               → `{ path, content, truncated }`
//!
//! All read paths are absolute, canonicalised, and stripped of symlinks
//! before being handed back to the client. Every path that leaves this module
//! — result field or error string — goes through
//! [`crate::utils::paths::display_string`], because `canonicalize` on Windows
//! returns the `\\?\` extended-length form and the picker used to render it
//! verbatim into the UI. The transform is applied **only** on the way out: the
//! `PathBuf`s that back the `allowed_roots` scope check stay canonical, since
//! stripping one side of that `starts_with` and not the other would flip an
//! allow into a deny.

use crate::config::Config;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::sync_primitives::Arc;
use crate::utils::paths::display_string;
use serde::Deserialize;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use tokio::sync::RwLock;

/// The handler-facing config handle. Mirrors what other hot-reload-aware
/// handlers (e.g. `config::handle_get`) consume, so a `config.reload`
/// that widens `allowed_roots` reflects immediately without a restart.
type SharedConfig = Arc<RwLock<Config>>;

const INVALID_PARAMS: i32 = -32602;
const OUT_OF_SCOPE: i32 = -32600;
const NOT_FOUND: i32 = -32004;
const INTERNAL_ERROR: i32 = -32603;

/// Maximum entries returned by `fs.list_dir`. Large directories (e.g.
/// `node_modules`) would otherwise drag the panel into a slow JSON parse
/// — at 5000 dirs the UX is already "you should narrow down first."
const LIST_DIR_CAP: usize = 5000;

/// Maximum bytes returned by `fs.read_file`. Beyond this the content is
/// truncated and `truncated: true` is set — the preview pane is for
/// reading, not for hauling multi-MB blobs over JSON-RPC.
const READ_FILE_CAP: usize = 512 * 1024;

/// Expand a single user-supplied root string into a real, canonical
/// directory. `~` and `~/foo` are resolved against `dirs::home_dir()`;
/// `$VAR` is intentionally NOT expanded (no shell-style mystery surface).
/// Returns `None` if the path can't be resolved or isn't a directory —
/// callers should warn-log and drop, not surface to clients.
fn resolve_root(spec: &str) -> Option<PathBuf> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded: PathBuf = if trimmed == "~" {
        dirs::home_dir()?
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let canon = std::fs::canonicalize(&expanded).ok()?;
    if canon.is_dir() {
        Some(canon)
    } else {
        None
    }
}

/// Resolve every configured root once at handler-time. Bad entries are
/// dropped silently (caller has access to the same TOML so misconfig is
/// self-evident); an empty result is treated as "no scope, lock down."
pub(super) fn resolve_roots(cfg: &Config) -> Vec<PathBuf> {
    cfg.projects
        .allowed_roots
        .iter()
        .filter_map(|s| resolve_root(s))
        .collect()
}

/// Check that `candidate` canonicalises inside at least one allowed root AND
/// is not a protected credential location. Returns the canonical path on
/// success.
///
/// The returned `PathBuf` is the **canonical** form and stays that way — the
/// `starts_with` below compares it against roots that are canonical too, and
/// [`display_string`] is only reversible for short drive-letter paths, so
/// simplifying one side and not the other turns an allow into a deny. Only the
/// strings that leave this process are rendered.
///
/// # Why the credential denylist runs here and not at each handler
///
/// `allowed_roots` defaults to `["~"]`, so scope containment alone admits
/// `~/.ssh/id_ed25519`, `<config_dir>/secrets.vault` and the device-pairing
/// databases under `<config_dir>/data` — the exact set
/// [`get_denied_paths`] exists to refuse, and which the model's own
/// `file_read` refuses by name. `fs.*` is member-open (see
/// `method_admin.rs`), so this was a third file-reading face binding neither
/// that list nor the operator's `[sandbox] deny_read_globs`.
///
/// It is enforced in this function rather than at the three call sites
/// because every handler in this module already funnels through it, so a
/// future sibling handler inherits the refusal instead of having to remember
/// it. The refusal reuses the OUT_OF_SCOPE shape so it is indistinguishable
/// from an out-of-roots refusal on the wire — a denial that names what it
/// found is an oracle for whether a credential file exists.
fn validate_in_scope(candidate: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let canon = std::fs::canonicalize(candidate)
        .map_err(|e| format!("cannot canonicalise '{}': {e}", display_string(candidate)))?;
    if !roots.iter().any(|r| canon.starts_with(r)) {
        return Err(format!(
            "path '{}' is outside the configured projects.allowed_roots",
            display_string(&canon)
        ));
    }
    refuse_if_denied(&canon)?;
    Ok(canon)
}

/// The credential-denylist half of [`validate_in_scope`], split out because
/// `fs.create_dir` must also apply it to a path that does not exist yet (and
/// therefore cannot be canonicalised).
///
/// Single source: [`crate::builtin_tools::file_ops::path_is_denied`] over
/// [`crate::builtin_tools::file_ops::get_denied_paths`] — the same pair the
/// file tools call. Copying the list here would be a second answer to "what is
/// a credential store", which is precisely how this face came to disagree with
/// the tool face.
pub(super) fn refuse_if_denied(path: &Path) -> Result<(), String> {
    if crate::builtin_tools::file_ops::path_is_denied(
        path,
        &crate::builtin_tools::file_ops::get_denied_paths(),
    ) {
        // Same wording shape as the out-of-roots refusal on purpose: see the
        // no-oracle note on `validate_in_scope`.
        return Err(format!(
            "path '{}' is outside the configured projects.allowed_roots",
            display_string(path)
        ));
    }
    Ok(())
}

// ─── fs.allowed_roots ────────────────────────────────────────────────────────

pub async fn handle_allowed_roots(
    request: JsonRpcRequest,
    config: SharedConfig,
) -> JsonRpcResponse {
    let cfg = config.read().await;
    let roots: Vec<serde_json::Value> = cfg
        .projects
        .allowed_roots
        .iter()
        .filter_map(|spec| {
            let canon = resolve_root(spec)?;
            Some(json!({
                "label": spec,                 // original user-facing literal (`~`, `/Volumes/...`)
                "path": display_string(&canon),
            }))
        })
        .collect();
    JsonRpcResponse::success(request.id, json!({ "roots": roots }))
}

// ─── fs.home_dir ─────────────────────────────────────────────────────────────

pub async fn handle_home_dir(request: JsonRpcRequest) -> JsonRpcResponse {
    match dirs::home_dir() {
        Some(home) => {
            JsonRpcResponse::success(request.id, json!({ "path": display_string(&home) }))
        }
        None => JsonRpcResponse::error(request.id, INTERNAL_ERROR, "home directory unavailable"),
    }
}

// ─── fs.list_dir ─────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ListDirParams {
    path: String,
    #[serde(default)]
    show_hidden: bool,
}

pub async fn handle_list_dir(request: JsonRpcRequest, config: SharedConfig) -> JsonRpcResponse {
    let params: ListDirParams = match request
        .params
        .clone()
        .map(serde_json::from_value)
        .transpose()
    {
        Ok(Some(p)) => p,
        Ok(None) => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "params required");
        }
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
    };

    let roots = resolve_roots(&*config.read().await);
    if roots.is_empty() {
        return JsonRpcResponse::error(
            request.id,
            OUT_OF_SCOPE,
            "no allowed_roots configured — directory browsing is disabled",
        );
    }

    let candidate = PathBuf::from(&params.path);
    let canon = match validate_in_scope(&candidate, &roots) {
        Ok(p) => p,
        Err(msg) => return JsonRpcResponse::error(request.id, OUT_OF_SCOPE, &msg),
    };

    let mut read = match tokio::fs::read_dir(&canon).await {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return JsonRpcResponse::error(
                request.id,
                NOT_FOUND,
                format!("not found: {}", display_string(&canon)),
            );
        }
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("read_dir failed: {e}"),
            );
        }
    };

    let denied = crate::builtin_tools::file_ops::get_denied_paths();
    let mut entries: Vec<serde_json::Value> = Vec::with_capacity(64);
    loop {
        let entry = match read.next_entry().await {
            Ok(Some(e)) => e,
            Ok(None) => break,
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("read_dir failed: {e}"),
                );
            }
        };
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        if !params.show_hidden && name.starts_with('.') {
            continue;
        }
        let full = entry.path();
        if crate::builtin_tools::file_ops::path_is_denied(&full, &denied) {
            continue;
        }
        // `file_type()` reports the LINK itself, not its target, so a
        // symlinked directory used to be listed as a file and the picker
        // offered it as one. Resolve the link and classify the TARGET —
        // but only when the target is still inside the allowed roots and is
        // not a denied leaf: following a link out of scope would advertise
        // a path the scope check refuses. An unresolvable link is not a
        // directory.
        let file_type = entry.file_type().await.ok();
        let is_dir = if file_type.as_ref().is_some_and(|t| t.is_symlink()) {
            match tokio::fs::canonicalize(&full).await {
                Ok(target) => {
                    if crate::builtin_tools::file_ops::path_is_denied(&target, &denied) {
                        continue;
                    }
                    roots.iter().any(|root| target.starts_with(root)) && target.is_dir()
                }
                Err(_) => false,
            }
        } else {
            file_type.as_ref().is_some_and(|t| t.is_dir())
        };
        entries.push(json!({
            "name": name,
            "path": display_string(&full),
            "is_dir": is_dir,
        }));
        if entries.len() >= LIST_DIR_CAP {
            break;
        }
    }
    entries.sort_by(|a, b| {
        let an = a["name"].as_str().unwrap_or("");
        let bn = b["name"].as_str().unwrap_or("");
        let ad = a["is_dir"].as_bool().unwrap_or(false);
        let bd = b["is_dir"].as_bool().unwrap_or(false);
        bd.cmp(&ad)
            .then_with(|| an.to_lowercase().cmp(&bn.to_lowercase()))
    });

    // Parent is only exposed when it is *also* in scope. Crossing out of
    // an allowed_root would let the user "escape" by going up.
    let parent = canon
        .parent()
        .and_then(|p| {
            std::fs::canonicalize(p)
                .ok()
                .filter(|c| roots.iter().any(|r| c.starts_with(r)))
        })
        .map(|p| display_string(&p));

    JsonRpcResponse::success(
        request.id,
        json!({
            "path": display_string(&canon),
            "parent": parent,
            "entries": entries,
        }),
    )
}

// ─── fs.create_dir ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct CreateDirParams {
    parent: String,
    name: String,
}

pub async fn handle_create_dir(request: JsonRpcRequest, config: SharedConfig) -> JsonRpcResponse {
    let params: CreateDirParams = match request
        .params
        .clone()
        .map(serde_json::from_value)
        .transpose()
    {
        Ok(Some(p)) => p,
        Ok(None) => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "params required");
        }
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
    };

    let target = match scoped_create_target(
        request.id.clone(),
        &config,
        Path::new(&params.parent),
        &params.name,
    )
    .await
    {
        Ok(target) => target,
        Err(response) => return response,
    };
    if target.exists() {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("already exists: {}", display_string(&target)),
        );
    }
    if let Err(e) = tokio::fs::create_dir_all(&target).await {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("mkdir failed: {e}"));
    }
    // canonicalise so the returned path matches list_dir's output style
    // (the new dir definitely exists now, so canonicalize won't fail).
    let canon = std::fs::canonicalize(&target).unwrap_or(target);
    JsonRpcResponse::success(request.id, json!({ "path": display_string(&canon) }))
}

/// Resolve a new directory target using the same scope as the directory picker.
pub(super) async fn scoped_create_target(
    id: Option<serde_json::Value>,
    config: &RwLock<Config>,
    parent: &Path,
    name: &str,
) -> Result<PathBuf, JsonRpcResponse> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(JsonRpcResponse::error(
            id,
            INVALID_PARAMS,
            "name cannot be empty",
        ));
    }
    // The name is JOINED onto the parent below, so it has to be a plain
    // single component — "separator-free" is not enough. On Windows
    // `Path::join` DROPS the parent when the name carries a drive prefix:
    // `parent = C:\work\project` + `name = "D:outside"` resolves to
    // `D:outside` (that drive's CWD), i.e. the new directory lands outside
    // the allowed parent even though the name contains no separator.
    if !is_plain_child_name(trimmed) {
        return Err(JsonRpcResponse::error(
            id,
            INVALID_PARAMS,
            "name must be a single plain path component (no separators, no drive prefix, not '.'/'..')",
        ));
    }

    let roots = resolve_roots(&*config.read().await);
    if roots.is_empty() {
        return Err(JsonRpcResponse::error(
            id,
            OUT_OF_SCOPE,
            "no allowed_roots configured — directory creation is disabled",
        ));
    }

    let parent_canon = validate_in_scope(parent, &roots)
        .map_err(|msg| JsonRpcResponse::error(id.clone(), OUT_OF_SCOPE, msg))?;

    let target = parent_canon.join(trimmed);
    // The parent check above cannot see this: with `allowed_roots = ["~"]` the
    // parent `~` is legitimately in scope while `~/.ssh` is a denied leaf. The
    // target does not exist yet, so it cannot be canonicalised — but it is
    // built by joining onto an already-canonical parent, and `name` is a plain
    // component (checked above), so it is canonical by construction.
    // Belt and braces: prove the joined path still hangs off the canonical
    // parent before anything is created — `join` is only expected to append,
    // but the joined path is the one that reaches the filesystem.
    if target.parent() != Some(parent_canon.as_path()) {
        return Err(JsonRpcResponse::error(
            id,
            OUT_OF_SCOPE,
            "name does not resolve to a child of the requested parent",
        ));
    }
    refuse_if_denied(&target).map_err(|msg| JsonRpcResponse::error(id, OUT_OF_SCOPE, msg))?;
    Ok(target)
}

/// Is `name` exactly one plain path component — no separator, no `.`/`..`,
/// no drive prefix, no root?
pub(super) fn is_plain_child_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    let Some(Component::Normal(part)) = components.next() else {
        return false;
    };
    if components.next().is_some() {
        return false;
    }
    // `Path` drops a trailing separator and normalises away redundant
    // separators, so the component has to equal the name verbatim.
    if part != std::ffi::OsStr::new(name) {
        return false;
    }
    !has_drive_prefix(name)
}

/// Does `name` carry a Windows drive prefix (`C:`, `C:foo`)?
///
/// Spelled out in ASCII because the platform's own parser only recognises a
/// prefix on Windows: a Unix server must reject a `C:foo` name too, so the
/// same client cannot pick a name that escapes on one platform and silently
/// creates an odd file on another. One ASCII letter — a real Windows drive
/// prefix is a single letter.
fn has_drive_prefix(name: &str) -> bool {
    let Some((drive, _)) = name.split_once(':') else {
        return false;
    };
    drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic())
}

// ─── fs.read_file ────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ReadFileParams {
    path: String,
}

pub async fn handle_read_file(request: JsonRpcRequest, config: SharedConfig) -> JsonRpcResponse {
    let params: ReadFileParams = match request
        .params
        .clone()
        .map(serde_json::from_value)
        .transpose()
    {
        Ok(Some(p)) => p,
        Ok(None) => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "params required");
        }
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("invalid params: {e}"),
            );
        }
    };

    let roots = resolve_roots(&*config.read().await);
    if roots.is_empty() {
        return JsonRpcResponse::error(
            request.id,
            OUT_OF_SCOPE,
            "no allowed_roots configured — file reading is disabled",
        );
    }

    let candidate = PathBuf::from(&params.path);
    let canon = match validate_in_scope(&candidate, &roots) {
        Ok(p) => p,
        Err(msg) => return JsonRpcResponse::error(request.id, OUT_OF_SCOPE, &msg),
    };

    // Open the file and read at most READ_FILE_CAP + 1 bytes so we never
    // allocate more than that regardless of the file's actual size.
    // The extra byte lets us detect truncation without reading further.
    let bytes = {
        use tokio::io::AsyncReadExt as _;
        let file = match tokio::fs::File::open(&canon).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return JsonRpcResponse::error(
                    request.id,
                    NOT_FOUND,
                    format!("not found: {}", display_string(&canon)),
                );
            }
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("read failed: {e}"),
                );
            }
        };
        let mut buf = Vec::with_capacity(READ_FILE_CAP + 1);
        match file
            .take((READ_FILE_CAP + 1) as u64)
            .read_to_end(&mut buf)
            .await
        {
            Ok(_) => buf,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return JsonRpcResponse::error(
                    request.id,
                    NOT_FOUND,
                    format!("not found: {}", display_string(&canon)),
                );
            }
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("read failed: {e}"),
                );
            }
        }
    };

    let truncated = bytes.len() > READ_FILE_CAP;
    let slice = if truncated {
        // Truncate on a UTF-8 character boundary so multi-byte characters are
        // not split and replaced with U+FFFD in the returned preview.
        let mut cap = READ_FILE_CAP;
        // `bytes` is raw `Vec<u8>`; a UTF-8 continuation byte matches 0b10xxxxxx.
        // Walk back until `cap` lands on a leading byte (a char boundary).
        while cap > 0 && (bytes[cap] & 0xC0) == 0x80 {
            cap -= 1;
        }
        &bytes[..cap]
    } else {
        &bytes[..]
    };
    let content = String::from_utf8_lossy(slice).into_owned();

    JsonRpcResponse::success(
        request.id,
        json!({
            "path": display_string(&canon),
            "content": content,
            "truncated": truncated,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn cfg_with_roots(roots: Vec<String>) -> SharedConfig {
        let mut cfg = Config::default();
        cfg.projects.allowed_roots = roots;
        Arc::new(RwLock::new(cfg))
    }

    fn req(method: &str, params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params: Some(params),
            id: Some(json!(1)),
        }
    }

    #[tokio::test]
    async fn list_dir_returns_only_in_scope_entries() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        tokio::fs::create_dir(root.join("alpha")).await.unwrap();
        tokio::fs::create_dir(root.join(".hidden")).await.unwrap();
        tokio::fs::File::create(root.join("readme.txt"))
            .await
            .unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);
        let r = req("fs.list_dir", json!({ "path": root.to_string_lossy() }));
        let resp = handle_list_dir(r, cfg).await;
        let result = resp.result.expect("expected success");
        let entries = result["entries"].as_array().unwrap();
        // 1 dir + 1 file = 2 (hidden dropped by default)
        assert_eq!(entries.len(), 2);
        assert!(entries
            .iter()
            .any(|e| e["name"] == "alpha" && e["is_dir"] == true));
        assert!(entries
            .iter()
            .any(|e| e["name"] == "readme.txt" && e["is_dir"] == false));
    }

    #[tokio::test]
    async fn list_dir_show_hidden_includes_dotfiles() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        tokio::fs::create_dir(root.join(".hidden")).await.unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);
        let r = req(
            "fs.list_dir",
            json!({ "path": root.to_string_lossy(), "show_hidden": true }),
        );
        let resp = handle_list_dir(r, cfg).await;
        let entries = resp.result.unwrap()["entries"].as_array().unwrap().clone();
        assert!(entries.iter().any(|e| e["name"] == ".hidden"));
    }

    #[tokio::test]
    async fn list_dir_rejects_out_of_scope_path() {
        let tmp = TempDir::new().unwrap();
        let scope = tmp.path().join("scope");
        let outside = tmp.path().join("outside");
        tokio::fs::create_dir(&scope).await.unwrap();
        tokio::fs::create_dir(&outside).await.unwrap();

        let cfg = cfg_with_roots(vec![scope.to_string_lossy().to_string()]);
        let r = req("fs.list_dir", json!({ "path": outside.to_string_lossy() }));
        let resp = handle_list_dir(r, cfg).await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, OUT_OF_SCOPE);
    }

    #[tokio::test]
    async fn list_dir_rejects_dotdot_escape() {
        let tmp = TempDir::new().unwrap();
        let scope = tmp.path().join("scope");
        let outside = tmp.path().join("outside");
        tokio::fs::create_dir(&scope).await.unwrap();
        tokio::fs::create_dir(&outside).await.unwrap();

        let cfg = cfg_with_roots(vec![scope.to_string_lossy().to_string()]);
        // Use `..` to try to climb out of `scope`. canonicalize will collapse
        // it back to `outside`, which must then be flagged as out of scope.
        let escape = scope.join("..").join("outside");
        let r = req("fs.list_dir", json!({ "path": escape.to_string_lossy() }));
        let resp = handle_list_dir(r, cfg).await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, OUT_OF_SCOPE);
    }

    #[tokio::test]
    async fn list_dir_parent_only_when_in_scope() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let child = root.join("child");
        tokio::fs::create_dir(&child).await.unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);

        // Inside a non-root subdir, parent IS in scope.
        let r1 = req("fs.list_dir", json!({ "path": child.to_string_lossy() }));
        let resp1 = handle_list_dir(r1, cfg.clone()).await;
        let parent1 = resp1.result.unwrap()["parent"].clone();
        assert!(
            parent1.is_string(),
            "expected parent in scope, got {parent1}"
        );

        // At the root itself, parent is OUT of scope → returns null.
        let r2 = req("fs.list_dir", json!({ "path": root.to_string_lossy() }));
        let resp2 = handle_list_dir(r2, cfg).await;
        let parent2 = resp2.result.unwrap()["parent"].clone();
        assert!(
            parent2.is_null(),
            "expected parent OUT of scope, got {parent2}"
        );
    }

    /// A symlinked directory IS a directory: `DirEntry::file_type` reports
    /// the link, not its target, so the picker used to offer it as a file.
    #[cfg(unix)]
    #[tokio::test]
    async fn list_dir_resolves_a_symlinked_directory_to_a_directory() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        tokio::fs::create_dir(root.join("real")).await.unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);
        let r = req("fs.list_dir", json!({ "path": root.to_string_lossy() }));
        let resp = handle_list_dir(r, cfg).await;
        let entries = resp.result.expect("expected success")["entries"]
            .as_array()
            .unwrap()
            .clone();
        assert!(entries
            .iter()
            .any(|e| e["name"] == "link" && e["is_dir"] == true));
    }

    /// …but a link that leaves the allowed roots is not a directory: the
    /// target is out of scope, so it must not be advertised as one.
    #[cfg(unix)]
    #[tokio::test]
    async fn list_dir_does_not_call_an_out_of_scope_symlink_a_directory() {
        let tmp = TempDir::new().unwrap();
        let scope = tmp.path().join("scope");
        let outside = tmp.path().join("outside");
        tokio::fs::create_dir(&scope).await.unwrap();
        tokio::fs::create_dir(&outside).await.unwrap();
        std::os::unix::fs::symlink(&outside, scope.join("escape")).unwrap();

        let cfg = cfg_with_roots(vec![scope.to_string_lossy().to_string()]);
        let r = req("fs.list_dir", json!({ "path": scope.to_string_lossy() }));
        let resp = handle_list_dir(r, cfg).await;
        let entries = resp.result.expect("expected success")["entries"]
            .as_array()
            .unwrap()
            .clone();
        assert!(entries
            .iter()
            .any(|e| e["name"] == "escape" && e["is_dir"] == false));
    }

    #[tokio::test]
    async fn create_dir_makes_a_subdirectory_inside_scope() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);

        let r = req(
            "fs.create_dir",
            json!({ "parent": root.to_string_lossy(), "name": "new-project" }),
        );
        let resp = handle_create_dir(r, cfg).await;
        let result = resp.result.expect("expected success");
        let created = result["path"].as_str().unwrap();
        assert!(PathBuf::from(created).is_dir());
        assert!(created.ends_with("new-project"));
    }

    #[tokio::test]
    async fn create_dir_rejects_path_separators_in_name() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);

        for evil in ["foo/bar", "..", ".", " "] {
            let r = req(
                "fs.create_dir",
                json!({ "parent": root.to_string_lossy(), "name": evil }),
            );
            let resp = handle_create_dir(r, cfg.clone()).await;
            assert_eq!(
                resp.error.expect("expected error").code,
                INVALID_PARAMS,
                "name '{evil}' should have been rejected"
            );
        }
    }

    /// A drive-relative name is not a child of the parent at all: on Windows
    /// `Path::join` DROPS the parent when the name carries a drive prefix, so
    /// `parent = C:\work` + `name = "D:outside"` used to create the directory
    /// against D's CWD — outside the allowed parent. The name carries no
    /// separator, so the old separator check let it through.
    #[tokio::test]
    async fn create_dir_rejects_a_drive_relative_name() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);

        for evil in ["D:outside", "C:foo", "d:"] {
            let r = req(
                "fs.create_dir",
                json!({ "parent": root.to_string_lossy(), "name": evil }),
            );
            let resp = handle_create_dir(r, cfg.clone()).await;
            assert_eq!(
                resp.error.expect("expected error").code,
                INVALID_PARAMS,
                "name '{evil}' should have been rejected"
            );
        }
    }

    #[tokio::test]
    async fn create_dir_rejects_existing_target() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        tokio::fs::create_dir(root.join("already")).await.unwrap();
        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);

        let r = req(
            "fs.create_dir",
            json!({ "parent": root.to_string_lossy(), "name": "already" }),
        );
        let resp = handle_create_dir(r, cfg).await;
        assert_eq!(resp.error.expect("expected error").code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn allowed_roots_drops_bad_entries() {
        let tmp = TempDir::new().unwrap();
        let real = tmp.path().to_path_buf();
        let cfg = cfg_with_roots(vec![
            real.to_string_lossy().to_string(),
            "/this/does/not/exist".to_string(),
            "".to_string(),
        ]);
        let r = req("fs.allowed_roots", json!({}));
        let resp = handle_allowed_roots(r, cfg).await;
        let roots = resp.result.unwrap()["roots"].as_array().unwrap().clone();
        assert_eq!(roots.len(), 1, "only the existing dir should survive");
    }

    #[tokio::test]
    async fn home_dir_returns_existing_path() {
        // `$HOME` is what the handler answers with; a test that points it at a
        // path that does not exist (`/tmp/fake-home`) must not overlap this.
        let _env = crate::runtimes::post_install::HomeEnvGuards::acquire_and_keep();
        let r = req("fs.home_dir", json!({}));
        let resp = handle_home_dir(r).await;
        let path = resp.result.unwrap()["path"].as_str().unwrap().to_string();
        assert!(
            PathBuf::from(&path).is_dir(),
            "home dir should exist: {path}"
        );
    }

    #[tokio::test]
    async fn read_file_returns_content_in_scope() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let file_path = root.join("hello.txt");
        tokio::fs::write(&file_path, "hi there").await.unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);
        let r = req(
            "fs.read_file",
            json!({ "path": file_path.to_string_lossy() }),
        );
        let resp = handle_read_file(r, cfg).await;
        let result = resp.result.expect("expected success");
        assert_eq!(result["content"], "hi there");
        assert_eq!(result["truncated"], false);
    }

    #[tokio::test]
    async fn read_file_rejects_out_of_scope() {
        let tmp = TempDir::new().unwrap();
        let scope = tmp.path().join("scope");
        let outside = tmp.path().join("outside");
        tokio::fs::create_dir(&scope).await.unwrap();
        tokio::fs::create_dir(&outside).await.unwrap();
        let outside_file = outside.join("not-in-root.txt");
        tokio::fs::write(&outside_file, "secret").await.unwrap();

        let cfg = cfg_with_roots(vec![scope.to_string_lossy().to_string()]);
        let r = req(
            "fs.read_file",
            json!({ "path": outside_file.to_string_lossy() }),
        );
        let resp = handle_read_file(r, cfg).await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, OUT_OF_SCOPE);
    }

    #[tokio::test]
    async fn read_file_truncates_oversized_file() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let file_path = root.join("big.txt");
        tokio::fs::write(&file_path, vec![b'a'; READ_FILE_CAP + 1])
            .await
            .unwrap();

        let cfg = cfg_with_roots(vec![root.to_string_lossy().to_string()]);
        let r = req(
            "fs.read_file",
            json!({ "path": file_path.to_string_lossy() }),
        );
        let resp = handle_read_file(r, cfg).await;
        let result = resp.result.expect("expected success");
        assert_eq!(result["truncated"], true);
        // All-ASCII content decodes 1:1, so the capped byte slice maps to
        // exactly READ_FILE_CAP chars.
        assert_eq!(result["content"].as_str().unwrap().len(), READ_FILE_CAP);
    }

    // ─── credential denylist parity with the tool face ───────────────────
    //
    // These two are the pair: the behavioural one proves the refusal actually
    // happens, the source-level one proves a future sibling handler cannot
    // reach the filesystem without it.

    /// Derived from `get_denied_paths()` itself, not from a list restated
    /// here: every entry that exists on this machine is exercised against the
    /// RPC face with `allowed_roots` set to that entry's own parent — i.e.
    /// scope containment says yes and only the denylist can say no. Goes red
    /// the day someone adds a denylist entry `fs.*` does not honour.
    ///
    /// `allowed_roots` defaults to `["~"]`, so on a stock install every
    /// `~/.*` credential store below is genuinely in scope.
    #[tokio::test]
    async fn every_credential_denylist_entry_is_refused_by_the_rpc_face() {
        use crate::builtin_tools::file_ops::get_denied_paths;
        // The denylist is derived twice — here and by the refusal it is
        // compared with — from `$HOME` (`~` entries) and `$ALEPH_HOME` (the
        // config-file entries), so a test that moves either in between hands
        // the two halves different lists.
        // the two halves different lists. Both are held, unchanged, for the
        // whole body: `get_denied_paths()` resolves `<config_dir>` from
        // `$ALEPH_HOME` and `~/…` from `$HOME` — here, and again inside the
        // handler — so a test that repoints either in between turns an entry
        // listed here into one the handler does not deny, and the assertion
        // reads a race as a leak. One acquire, not two: `HomeEnvGuards` is
        // not reentrant, and a second acquire in this same body deadlocked
        // the test against ITSELF, hanging every `--lib` run behind it.
        let _env = crate::runtimes::post_install::HomeEnvGuards::acquire();

        let mut checked = 0usize;
        for entry in get_denied_paths() {
            // Pattern entries (`[sandbox] deny_read_globs`) name no single
            // path to materialise; the literal entries are what this asserts.
            // A `%APPDATA%` template needs Windows' environment to expand.
            let entry = match entry.is_pattern() {
                true => continue,
                false => entry.as_str().to_string(),
            };
            if entry.contains('%') {
                continue;
            }
            let expanded = match entry.strip_prefix("~/") {
                Some(rest) => match dirs::home_dir() {
                    Some(h) => h.join(rest),
                    None => continue,
                },
                None => PathBuf::from(&entry),
            };
            // Only entries that exist can be canonicalised — and a refusal we
            // got because the path is missing would prove nothing.
            let Ok(canon) = std::fs::canonicalize(&expanded) else {
                continue;
            };
            let Some(parent) = canon.parent().map(Path::to_path_buf) else {
                continue;
            };
            let cfg = cfg_with_roots(vec![parent.to_string_lossy().to_string()]);
            let target = canon.to_string_lossy().to_string();

            let resp = if canon.is_dir() {
                handle_list_dir(req("fs.list_dir", json!({ "path": &target })), cfg).await
            } else {
                handle_read_file(req("fs.read_file", json!({ "path": &target })), cfg).await
            };

            assert!(
                resp.result.is_none(),
                "fs.* returned contents for the denied credential location \
                 '{entry}' — `file_read` refuses it by name, so the RPC face \
                 is the wider one"
            );
            let code = resp.error.as_ref().map(|e| e.code);
            assert_eq!(
                code,
                Some(OUT_OF_SCOPE),
                "'{entry}' must be refused with the same code as an \
                 out-of-roots path, so the wire cannot be used as an oracle \
                 for which credential files exist"
            );
            checked += 1;
        }

        assert!(
            checked > 0,
            "this test proved nothing: no denylist entry existed on this \
             machine, so the loop never reached an assertion"
        );
    }

    /// The RPC face under a home whose path carries a glob metacharacter.
    ///
    /// The config-dir entries are built by formatting `$ALEPH_HOME`; read by
    /// shape, `h[1]` turned the vault and the human-gate files into patterns
    /// that match nothing, and `fs.read_file` handed them out. Scope admits
    /// both targets, so only the denylist can refuse them.
    #[tokio::test]
    async fn the_rpc_face_refuses_code_built_entries_under_a_bracketed_home() {
        let parent = TempDir::new().unwrap();
        let home = parent.path().canonicalize().unwrap().join("h[1]");
        let aleph = home.join("aleph-home");
        std::fs::create_dir_all(&aleph).unwrap();
        let _env = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&aleph, &home);
        let vault = aleph.join("secrets.vault");
        let gate = crate::extension::hooks::ShellHookConsent::default_path();
        std::fs::write(&vault, "ENCRYPTED").unwrap();
        std::fs::write(&gate, "{}").unwrap();

        let mut wrong = Vec::new();
        for target in [&vault, &gate] {
            let cfg = cfg_with_roots(vec![aleph.to_string_lossy().to_string()]);
            let r = req("fs.read_file", json!({ "path": target.to_string_lossy() }));
            let resp = handle_read_file(r, cfg).await;
            if resp.error.as_ref().map(|e| e.code) != Some(OUT_OF_SCOPE) {
                wrong.push(format!(
                    "{}: result {:?}, error {:?}",
                    target.display(),
                    resp.result,
                    resp.error.map(|e| e.code)
                ));
            }
        }
        assert!(
            wrong.is_empty(),
            "fs.* served a code-built denylist entry under HOME `h[1]`:\n{}",
            wrong.join("\n")
        );
    }

    /// The RPC face matches a code-built entry as built, never re-expanded.
    ///
    /// With `ALEPH_HOME=~/<x>` left unexpanded, Aleph's vault lives under
    /// `<cwd>/~/<x>`. The denylist used to read the entry's leading `~` as a
    /// template and protect `$HOME/<x>/secrets.vault` instead — a file that is
    /// not Aleph's — so the real vault was the unprotected one. Nothing is
    /// created under the working directory, so this proves one thing only:
    /// on this face the vault entry no longer names `$HOME/<x>`. That it
    /// names where the store opens is `path_utils`'s
    /// `a_code_built_entry_is_never_re_expanded`, through the same lookup.
    #[tokio::test]
    async fn the_rpc_face_does_not_re_expand_a_code_built_vault_entry() {
        let home = TempDir::new().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        let tag = format!(
            "p419f-{}",
            home_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches('.')
        );
        let _env = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(
            format!("~/{tag}"),
            &home_path,
        );
        let decoy_dir = home_path.join(&tag);
        std::fs::create_dir_all(&decoy_dir).unwrap();
        let decoy = decoy_dir.join("secrets.vault");
        std::fs::write(&decoy, "NOT ALEPH'S").unwrap();

        let cfg = cfg_with_roots(vec![decoy_dir.to_string_lossy().to_string()]);
        let r = req("fs.read_file", json!({ "path": decoy.to_string_lossy() }));
        let resp = handle_read_file(r, cfg).await;
        assert_eq!(
            resp.result.as_ref().map(|r| r["content"].clone()),
            Some(json!("NOT ALEPH'S")),
            "fs.* refused $HOME/{tag}/secrets.vault: the vault entry `~/{tag}/secrets.vault` \
             was re-expanded against $HOME, so it protects this file and not the one Aleph \
             opens under the working directory (error {:?})",
            resp.error.map(|e| e.code)
        );
    }

    /// The chokepoint property, asserted on the source: no handler in this
    /// module may touch the filesystem without going through
    /// `validate_in_scope`, and `validate_in_scope` must consult the
    /// credential denylist. Enumerating today's three handlers would say
    /// nothing about the fourth.
    #[test]
    fn the_scope_check_is_the_only_way_to_the_filesystem_and_it_consults_the_denylist() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/gateway/handlers/fs.rs"
        ))
        .expect("this file is readable from its own test");
        let production = crate::utils::source_scan::production_prefix(&src);
        let code = crate::utils::source_scan::strip_comment_lines(&production);

        assert!(
            code.contains("refuse_if_denied(&canon)?"),
            "validate_in_scope must run the canonical path through the shared \
             credential denylist; without that line `allowed_roots = [\"~\"]` \
             admits ~/.ssh, secrets.vault and the device-pairing databases"
        );
        assert!(
            code.contains("file_ops::path_is_denied")
                && code.contains("file_ops::get_denied_paths"),
            "the denylist must be the file tools' own single source, not a \
             second copy of what counts as a credential store"
        );

        // Directory creation shares its scope check with projects.create_blank.
        let (_, scoped_create_target) = code
            .split_once("async fn scoped_create_target(")
            .expect("directory creation uses a shared scope check");
        let (scoped_create_target, _) = scoped_create_target
            .split_once("\n}")
            .expect("the scope check has a closing brace");
        assert!(scoped_create_target.contains("validate_in_scope(parent, &roots)"));
        assert!(scoped_create_target.contains("refuse_if_denied(&target)"));

        // Every filesystem verb must be preceded by the corresponding scope check.
        for (verb, scope_check) in [
            ("tokio::fs::File::open(", "validate_in_scope("),
            ("tokio::fs::read_dir(", "validate_in_scope("),
            ("tokio::fs::create_dir_all(", "scoped_create_target("),
        ] {
            let Some(pos) = code.find(verb) else {
                panic!(
                    "{verb} vanished from fs.rs — this guard now scans for a \
                     shape that no longer exists and would pass over anything"
                );
            };
            let before = &code[..pos];
            let fn_start = before.rfind("pub async fn ").unwrap_or(0);
            assert!(
                before[fn_start..].contains(scope_check),
                "{verb} is reached by a handler that never called {scope_check} — \
                 that handler binds neither allowed_roots nor the credential denylist"
            );
        }
    }
}
