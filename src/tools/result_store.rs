//! `ToolResultStore` — disk persistence for large tool results.
//!
//! When a tool result exceeds the token threshold, it is written to a
//! session-scoped directory on disk. A compact reference marker is injected
//! into the context window so the LLM can identify that the full output
//! exists but was offloaded.
//!
//! # Shared storage, session-scoped handles
//!
//! The physical storage (blob root + FTS5 `index.db`) is process-wide: boot
//! installs exactly one, and both the gateway `ScopedToolService` seam and the
//! orchestrator `HarnessDeps` seam read it back from a `CapabilitySlot`. The *handle*
//! is what carries the session scope — [`ToolResultStore::for_session`] clones
//! the shared inner and stamps a session key onto it, so blobs land in a
//! per-session subdirectory and index rows carry a `session_id` the reads and
//! the purge filter on.
//!
//! This split exists because the alternative — threading a session id through
//! `persist_if_large` — would have to cross `harness/agent/act.rs`, and that
//! tree is over its R10 line budget. Baking the scope into the handle keeps the
//! call sites byte-identical.
//!
//! Without the scope, two live bugs: `ctx_search` in one session retrieved
//! another agent's tool output (violating INV-ISO), and [`purge_all`] — fired
//! by the denial circuit-breaker after three refusals in *one* session — wiped
//! the blobs and index of every concurrent session, leaving their
//! `[Full output persisted: …]` markers pointing at deleted files.
//!
//! [`purge_all`]: ToolResultStore::purge_all

pub use aleph_slot_api::tool::RawRef;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use std::time::{Duration, SystemTime};

use crate::sync_primitives::{Arc, Mutex, MutexGuard};

use crate::context::budget::pressure::estimate_tokens_smart;
use crate::context::retrieval::{ContentIndex, IndexOutcome, SearchHit};

/// Prefix used to identify persisted-result reference lines.
pub(crate) const PERSISTED_REF_PREFIX: &str = "[Full output persisted: ";

/// Default retention window for the periodic sweeper. Mirrors opencode's
/// `Truncate.cleanup` cutoff (7 days). Persisted tool-result files older
/// than this are garbage-collected by [`sweep_stale_tool_result_dirs`].
pub const DEFAULT_TOOL_RESULT_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Default sweep cadence for the background TTL task. Matches opencode's
/// hourly cadence — a directory walk over `tool_results/` is cheap and the
/// task does not need to wake more often than that to bound disk usage.
pub const DEFAULT_TOOL_RESULT_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

// =============================================================================
// Process-wide installer
// =============================================================================
//
// Layer 2 / Layer 3 of the tool-result budget both need access to a shared
// `Arc<ToolResultStore>` so the marker path the LLM sees matches a real file
// on disk. Rather than thread the `Arc` through every constructor that builds
// a `ScopedToolService` (gateway path) or an `AgentHarnessRunner` (orchestrator
// path), we install one at server boot via `set_global_tool_result_store` and
// read it back through `global_tool_result_store`. The same singleton is
// consumed by:
//   * `gateway::execution_engine::tool_service_builder::build_request_tool_service`
//   * `orchestrator::harness_bridge::AgentHarnessRunner` (HarnessDeps wiring)
// Tests or alternative bootstraps that prefer per-instance injection can still
// use `ScopedToolService::with_result_store` / `HarnessDeps.result_store`
// directly; the global slot is `Option`-shaped and a `None` value means
// "fall back to in-line truncation only".
/// `FailsClosed`, and this is the one handle in this batch where the five
/// production readers genuinely agree — checked rather than assumed:
/// `ctx_search` returns an empty hit list, `browser_tools::offload_full_content`
/// returns `None` so its caller says so instead of naming a file that does not
/// exist, `tool_service_builder` and `subagent_spawner` leave the scoped
/// service without a store, and `sandbox/workspace`'s denial circuit-breaker
/// skips a `purge_all` that has nothing to purge. Every one of those is "the
/// offload feature is off, fall back to in-line truncation" — the meaning this
/// module's own comment above already assigns to `None`. Nothing unsafe
/// happens; a capability is simply dead and silent.
///
/// ⚠️ One arm is worth a second look in Task 15 and is NOT what picked this
/// variant: `ctx_search`'s note reads "No offloaded tool output is indexed in
/// this session **yet**", which describes an empty session rather than an
/// absent store. Same disposition, wrong sentence.
static GLOBAL_STORE: CapabilitySlot<Arc<ToolResultStore>> =
    CapabilitySlot::new("tools/result-store", MissingSemantics::FailsClosed);

/// Install the process-wide `ToolResultStore`. Idempotent — subsequent calls
/// are silently ignored so multiple boot paths cannot stomp each other.
///
/// First-call side effect: spawns the periodic TTL sweeper
/// ([`spawn_periodic_sweeper`]) over the store's blob root. The sweeper
/// opportunistically reclaims stale per-session dirs left behind by hard
/// crashes (where `Drop` cleanup never ran) and by previous runs of the
/// process, and clears the removed sessions' index rows. Mirrors opencode's
/// `Truncate` background cleanup loop.
///
/// The sweeper is intentionally fire-and-forget: it has no shutdown handle
/// and is dropped only when the process exits. Test boot paths that want
/// deterministic GC should call [`ToolResultStore::sweep_stale`] directly.
pub fn set_global_tool_result_store(store: Arc<ToolResultStore>) {
    // `install` returns false if a prior install won — in that case we
    // intentionally do nothing (the existing sweeper is fine).
    let installed_now = GLOBAL_STORE.install(store.clone());
    if installed_now {
        // Sweep the blob root itself: per-session dirs are its *children*
        // (`blob_dir()` = `base_dir/<session digest>`). Rooting the sweep
        // one level up (at `tool_results/`) made the live root the sweep's
        // only entry — session dirs were never GC'd individually, and once
        // every file under the root aged past the TTL the sweep deleted the
        // root itself, `index.db` included, out from under the open index.
        spawn_periodic_sweeper(
            store,
            DEFAULT_TOOL_RESULT_RETENTION,
            DEFAULT_TOOL_RESULT_SWEEP_INTERVAL,
        );
    }
}

/// The process-wide store used by tests that must reach it through the global
/// slot (the RPC handlers hold no store handle, so they cannot be handed one).
///
/// A single shared instance rooted in a scratch directory:
/// [`set_global_tool_result_store`] only ever honours the FIRST call, so every
/// test must install the SAME store or the losers would silently read a root
/// they never wrote to. Mirrors
/// [`crate::session::store::install_test_event_store`], for the same reason.
///
/// The root outlives every frame (a `OnceLock` never drops, so `StoreInner`'s
/// `Drop` cleanup never runs) and is therefore registered with
/// [`crate::utils::scratch::keep_until_exit`] rather than leaked.
#[cfg(test)]
pub(crate) fn install_test_tool_result_store() -> Arc<ToolResultStore> {
    static TEST_STORE: OnceLock<Arc<ToolResultStore>> = OnceLock::new();
    let store = TEST_STORE
        .get_or_init(|| {
            let (scratch, base) = crate::utils::scratch::scratch_root();
            std::fs::create_dir_all(&base).expect("test tool_results root");
            let _kept = crate::utils::scratch::keep_until_exit(scratch);
            Arc::new(ToolResultStore::with_dir_for_tests(base))
        })
        .clone();
    set_global_tool_result_store(store.clone());
    // Assert what was actually established rather than what was requested: if
    // some other test installed a store with a different root first, every
    // blob written through the handle below would be invisible to the readers
    // that go through the slot, and each of them would degrade to a plausible
    // "the blob expired" instead of failing.
    assert!(
        global_tool_result_store().is_some_and(|installed| Arc::ptr_eq(&installed, &store)),
        "another store is already installed in the process-wide slot; every \
         test that needs it must go through install_test_tool_result_store"
    );
    store
}

/// Record that boot reached this slot and had nothing to install.
///
/// The `Err(e)` arm of boot's `ToolResultStore::new("global")` match, which
/// today only logs a warning. `because` is quoted verbatim to an operator.
pub fn decline_global_tool_result_store(because: &'static str) {
    GLOBAL_STORE.decline(because);
}

/// Read the process-wide `ToolResultStore`, if installed.
///
/// ⚠️ `None` says nothing about whether boot reached this slot. Ask
/// `global_tool_result_store_slot``().outcome()` for that.
#[inline]
pub fn global_tool_result_store() -> Option<Arc<ToolResultStore>> {
    GLOBAL_STORE.get().cloned()
}

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_tool_result_store_slot() -> &'static dyn SlotStatus {
    &GLOBAL_STORE
}

// =============================================================================
// ToolResultStore
// =============================================================================

/// Filename of the FTS5 retrieval index inside the shared store root. One DB
/// for the whole process; rows are separated by their `session_id` column.
const INDEX_DB_NAME: &str = "index.db";
const PENDING_CACHE_PREFIX: &str = ".pending-cache-";
const RESTORE_CACHE_PREFIX: &str = ".restore-cache-";

/// The physical storage every handle shares: the blob root and the lazily
/// opened FTS5 index that lives inside it. Held behind an `Arc` so a
/// session-scoped handle costs a pointer clone, not a second `index.db`.
struct StoreInner {
    raw_root: Option<PathBuf>,
    base_dir: PathBuf,
    /// Serialize temporary file publication, index updates and sweeping.
    /// A failed reconciliation discards the handle until a clean reopen.
    index: Mutex<Option<ContentIndex>>,
}

impl Drop for StoreInner {
    fn drop(&mut self) {
        // Cleanup hangs off the *inner*, not the handle: a session-scoped
        // handle going out of scope must not delete the root every other live
        // session is still writing into.
        if self.base_dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&self.base_dir) {
                tracing::warn!(
                    dir = %self.base_dir.display(),
                    error = %e,
                    "failed to clean up tool result store"
                );
            }
        }
    }
}

/// Store that offloads large tool outputs to disk, scoped to one session.
///
/// The storage is shared (see the module docs); the *scope* lives on the
/// handle. An empty scope is the legacy unscoped root — reachable only from
/// bootstraps that have no session context (tests, and the boot-time handle
/// itself before [`Self::for_session`] narrows it). It is a scope like any
/// other, not a wildcard: an unscoped handle cannot see or purge a scoped
/// session's output, so "forgot to scope it" degrades to "sees nothing" rather
/// than to a cross-session leak.
///
/// Alongside the raw `.txt` blobs, the store lazily maintains an FTS5
/// [`ContentIndex`] (`index.db`) so the model can BM25-search offloaded
/// output via `ctx_search` instead of re-reading whole files. The index is
/// opened on first use and shares the directory's Drop / TTL-sweep lifecycle.
pub struct ToolResultStore {
    inner: Arc<StoreInner>,
    /// Session key this handle reads, writes and purges under. Empty = the
    /// unscoped root scope (see above). Must be byte-equal to
    /// [`crate::tools::turn_context::current_session_key`] for the read path
    /// (`ctx_search`) to find what the write path stored.
    session: String,
}

impl ToolResultStore {
    /// Create the process-wide store rooted at
    /// `<config_dir>/data/tool_results/{root}/`.
    ///
    /// `root` names the *directory*, not a session: the returned handle is
    /// unscoped. Boot installs it as the shared singleton and the two seams
    /// that own session context ([`crate::gateway::execution_engine`]'s tool
    /// service builder and the orchestrator's harness bridge) narrow it with
    /// [`Self::for_session`].
    ///
    /// The root comes from [`crate::utils::paths::get_data_dir`], which is the
    /// single place `ALEPH_HOME` is honored. Re-deriving it from
    /// `dirs::home_dir()` — as this did until 2026-08-04 — put every offloaded
    /// tool result in the *real* `~/.aleph` no matter which home the operator
    /// selected, so two instances with different `ALEPH_HOME`s shared one
    /// `tool_results/` tree and the isolation knob silently did not cover the
    /// one artifact on this path that outlives the run.
    pub fn new(root: &str) -> std::io::Result<Self> {
        let data = crate::utils::paths::get_data_dir().ok();
        let base_dir = data
            .clone()
            .unwrap_or_else(|| PathBuf::from("/tmp").join(".aleph").join("data"))
            .join("tool_results")
            .join(root);

        create_private_dir(&base_dir)?;
        Ok(Self {
            inner: Arc::new(StoreInner {
                raw_root: data
                    .and_then(|dir| dir.canonicalize().ok())
                    .map(|dir| dir.join("tool_sources")),
                base_dir,
                index: Mutex::new(None),
            }),
            session: String::new(),
        })
    }

    /// Narrow a store handle to one session: same storage, session-scoped
    /// reads, writes and purges.
    ///
    /// `session` must be the wire session key (`SessionKey::to_key_string`),
    /// because `ctx_search` resolves its own scope from
    /// [`crate::tools::turn_context::current_session_key`]. A mismatch here is
    /// silent — the writes land under one key and the searches look under
    /// another, returning zero hits forever.
    #[must_use]
    pub fn for_session(store: &Arc<Self>, session: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::clone(&store.inner),
            session: session.into(),
        })
    }

    /// Construct a test store without touching `~/.aleph/`. The raw archive
    /// shares the cache's parent, which must exist even when the cache is gone.
    #[doc(hidden)]
    #[must_use]
    pub fn with_dir_for_tests(base_dir: PathBuf) -> Self {
        let raw_root = base_dir.parent().and_then(|parent| {
            let cache = parent.canonicalize().ok()?.join(base_dir.file_name()?);
            Some(cache.with_extension("tool_sources"))
        });
        Self {
            inner: Arc::new(StoreInner {
                raw_root,
                base_dir,
                index: Mutex::new(None),
            }),
            session: String::new(),
        }
    }

    pub(crate) fn matches_session(&self, session: &str) -> bool {
        !session.is_empty() && self.session == session
    }

    fn raw_dir(&self) -> std::io::Result<PathBuf> {
        use sha2::{Digest, Sha256};
        if self.session.trim().is_empty() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let root = self
            .inner
            .raw_root
            .as_ref()
            .ok_or(std::io::ErrorKind::NotFound)?;
        Ok(root.join(hex::encode(Sha256::digest(self.session.as_bytes()))))
    }

    fn raw_path(&self, source: &RawRef) -> std::io::Result<PathBuf> {
        if source.digest.len() != 64 || !source.digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Ok(self.raw_dir()?.join(&source.digest))
    }

    // The digest binds the exact session (including epoch), call and tool. Never use
    // lossy cache filenames, earlier epochs or the legacy root as raw authority.
    pub(crate) fn raw_digest(&self, call_id: &str, tool: &str, body: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for part in [&self.session[..], call_id, tool, body] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        hex::encode(hash.finalize())
    }

    pub(crate) fn protected_body(body: &str) -> bool {
        const MAX_DEPTH: usize = 64;
        // A file or web response can itself be JSON encoded inside a string.
        // Check decoded fields as well as text fragments and legacy raw bytes.
        fn protected_value(value: &serde_json::Value, depth: usize, remaining: &mut usize) -> bool {
            use serde_json::Value;
            if depth > MAX_DEPTH {
                return true;
            }
            match value {
                Value::String(text) => protected_text(text, depth, remaining),
                Value::Array(items) => items
                    .iter()
                    .any(|item| protected_value(item, depth + 1, remaining)),
                Value::Object(fields) => fields.iter().any(|(key, value)| {
                    protected_field(key, value.as_str())
                        || protected_value(value, depth + 1, remaining)
                }),
                _ => false,
            }
        }
        fn protected_field(key: &str, value: Option<&str>) -> bool {
            private_fields().is_match(&format!("\"{key}\":"))
                || (key.eq_ignore_ascii_case("type")
                    && value.is_some_and(|kind| {
                        private_fields().is_match(&format!("\"type\":\"{kind}\""))
                    }))
        }
        fn private_fields() -> &'static regex::Regex {
            static FIELDS: OnceLock<regex::Regex> = OnceLock::new();
            FIELDS.get_or_init(|| regex::Regex::new(r#"(?ix)
                "(?:token|(?:access|refresh|id|auth)[_-]?token|authorization|cookie|passphrase|password|secret|client[_-]?secret|private[_-]?key|api[_-]?key|reasoning(?:[_-]?(?:content|details|text|replay))?|thinking(?:[_-]?delta)?|redacted[_-]?thinking|thought(?:[_-]?signature)?)"\s*:
                | "type"\s*:\s*"(?:thinking(?:[_-]?delta)?|redacted[_-]?thinking|reasoning(?:[_-]?content)?)"
                | <(?:think|thinking|reasoning)>
            "#).expect("literal privacy pattern"))
        }
        // FileReadOutput renders each line as a padded decimal ordinal, a tab
        // and the source line. Strip only consecutive runs in a private copy,
        // leaving snippets, indentation and line endings intact.
        fn file_read_contents(text: &str) -> Option<String> {
            fn numbered(line: &str) -> Option<(usize, &str)> {
                let (gutter, content) = line.split_once('\t')?;
                let digits = gutter.trim_start_matches(' ');
                if !digits.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    return None;
                }
                let number = digits.parse::<usize>().ok()?;
                (number > 0).then_some((number, content))
            }
            if !text.contains('\t') || !text.contains('\n') {
                return None;
            }
            let mut lines = text.split_inclusive('\n').peekable();
            let mut expected = None;
            let mut copy = String::with_capacity(text.len());
            while let Some(line) = lines.next() {
                let Some((number, content)) = numbered(line) else {
                    expected = None;
                    copy.push_str(line);
                    continue;
                };
                let follows = expected == Some(number);
                expected = number.checked_add(1);
                let starts_run = lines
                    .peek()
                    .and_then(|next| numbered(next))
                    .is_some_and(|(next, _)| expected == Some(next));
                copy.push_str(if follows || starts_run { content } else { line });
            }
            (copy.len() != text.len()).then_some(copy)
        }
        fn protected_text(text: &str, depth: usize, remaining: &mut usize) -> bool {
            inspect(text, depth, remaining)
                || file_read_contents(text).is_some_and(|copy| inspect(&copy, depth, remaining))
        }
        fn inspect(text: &str, depth: usize, remaining: &mut usize) -> bool {
            let Some(left) = remaining.checked_sub(text.len()) else {
                return true;
            };
            *remaining = left;
            if private_fields().is_match(text)
                || crate::diagnostics::redact_secrets(text) != text
                || crate::pii::PiiEngine::global().is_some_and(|engine| {
                    let result = engine
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .filter(text);
                    result.blocked_count != 0 || result.skipped_count != 0
                })
            {
                return true;
            }
            let text = text.trim();
            if text.starts_with(['{', '[', '"']) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
                    return protected_value(&value, depth + 1, remaining);
                }
            }
            // Embedded JSON in line-numbered files, JSONL and fenced tool output
            // need not form a single JSON document. Decode their quoted fragments.
            if !text.contains('\\') {
                return false;
            }
            // A malformed line must not consume the next line's opening quote.
            // Keep the colon and optional discriminator attached to decoded keys.
            static FIELD: OnceLock<regex::Regex> = OnceLock::new();
            let fields = FIELD.get_or_init(|| {
                regex::Regex::new(r#"("(?:[^"\\\r\n]|\\.)*")\s*:\s*("(?:[^"\\\r\n]|\\.)*")?"#)
                    .expect("JSON field pattern")
            });
            if fields.captures_iter(text).any(|field| {
                let Ok(key) = serde_json::from_str::<String>(&field[1]) else {
                    return false;
                };
                let kind = field
                    .get(2)
                    .filter(|_| key.eq_ignore_ascii_case("type"))
                    .and_then(|token| serde_json::from_str::<String>(token.as_str()).ok());
                protected_field(&key, kind.as_deref())
            }) {
                return true;
            }
            static STRING: OnceLock<regex::Regex> = OnceLock::new();
            STRING
                .get_or_init(|| {
                    regex::Regex::new(r#""(?:[^"\\\r\n]|\\.)*""#).expect("JSON string pattern")
                })
                .find_iter(text)
                .filter(|token| token.as_str().contains('\\'))
                .any(|token| {
                    serde_json::from_str::<String>(token.as_str()).is_ok_and(|inner| {
                        depth >= MAX_DEPTH || protected_text(&inner, depth + 1, remaining)
                    })
                })
        }
        // Bound the combined work of both representations even if a decoded
        // string itself contains another numbered file. Exhaustion fails closed.
        let mut remaining = body.len().saturating_mul(2 * (MAX_DEPTH + 1));
        protected_text(body, 0, &mut remaining)
    }

    /// Archive the permitted original independently of cache eviction and StoreInner::drop.
    pub fn archive_raw(&self, call_id: &str, tool: &str, body: &str) -> std::io::Result<RawRef> {
        Self::validate_raw(call_id, tool, body)?;
        self.write_raw(call_id, tool, body)
    }

    /// Validate the complete invocation before publishing any of its objects.
    pub(super) fn archive_result(
        &self,
        call_id: &str,
        tool: &str,
        body: &str,
        linked: &[(String, String)],
    ) -> std::io::Result<(RawRef, Vec<RawRef>)> {
        Self::validate_raw(call_id, tool, body)?;
        for (name, full) in linked {
            Self::validate_raw(call_id, name, full)?;
        }
        let sources = linked
            .iter()
            .map(|(name, full)| self.write_raw(call_id, name, full))
            .collect::<std::io::Result<_>>()?;
        Ok((self.write_raw(call_id, tool, body)?, sources))
    }

    fn validate_raw(call_id: &str, tool: &str, body: &str) -> std::io::Result<()> {
        if [call_id, tool].into_iter().any(|part| {
            part.trim().is_empty() || matches!(part, "." | "..") || part.contains(['/', '\\', '\0'])
        }) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        if Self::protected_body(body) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn write_raw(&self, call_id: &str, tool: &str, body: &str) -> std::io::Result<RawRef> {
        use std::io::Write;
        let dir = self.raw_dir()?;
        for path in [dir.parent().ok_or(std::io::ErrorKind::InvalidInput)?, &dir] {
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            if let Err(err) = builder.create(path) {
                if err.kind() != std::io::ErrorKind::AlreadyExists
                    || !std::fs::symlink_metadata(path)?.is_dir()
                {
                    return Err(err);
                }
            }
        }
        let source = RawRef {
            call_id: call_id.into(),
            tool: tool.into(),
            digest: self.raw_digest(call_id, tool, body),
            bytes: body.len() as u64,
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(body.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.raw_path(&source)?).map_err(|e| e.error)?;
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(source)
    }

    pub(crate) fn raw_present(&self, source: &RawRef) -> bool {
        self.checked_raw_path(source).is_ok()
    }

    fn checked_raw_path(&self, source: &RawRef) -> std::io::Result<PathBuf> {
        if crate::sandbox::exec_approval::denial_ledger::global().is_paused(&self.session) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let path = self.raw_path(source)?;
        let meta = std::fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() != source.bytes || path.canonicalize()? != path {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(path)
    }

    /// Callers must already hold the live session event and its read grant.
    pub fn read_raw(&self, source: &RawRef) -> std::io::Result<String> {
        let body = std::fs::read_to_string(self.checked_raw_path(source)?)?;
        if body.len() as u64 != source.bytes
            || self.raw_digest(&source.call_id, &source.tool, &body) != source.digest
        {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        if Self::protected_body(&body) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(body)
    }

    pub(crate) fn delete_raw(&self, source: &RawRef) -> std::io::Result<()> {
        let path = self.raw_path(source)?;
        if path.try_exists()? {
            if path.canonicalize()? != path {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            std::fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Exact-session deletion only. Cache purges and denial pauses must never erase L0.
    pub fn delete_session_raw(&self) -> std::io::Result<()> {
        let dir = self.raw_dir()?;
        if dir.try_exists()? {
            if dir.canonicalize()? != dir {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    // A closed generation may share its raw directory with a reused key.
    // Preserve all digests with surviving owners, including shared bodies.
    pub(crate) fn delete_session_raw_except(
        &self,
        retained: &HashSet<String>,
    ) -> std::io::Result<()> {
        if retained.is_empty() {
            return self.delete_session_raw();
        }
        let dir = self.raw_dir()?;
        if !dir.try_exists()? {
            return Ok(());
        }
        if dir.canonicalize()? != dir {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(digest) = name.to_str() else {
                continue;
            };
            if digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && !retained.contains(digest)
            {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Directory this handle's blobs live in: the root for the unscoped scope,
    /// a per-session subdirectory otherwise. Keeping each session's blobs in
    /// their own directory is what lets [`Self::purge_all`] wipe one session
    /// without touching another's files.
    fn blob_dir(&self) -> PathBuf {
        self.blob_dir_for(&self.session)
    }

    /// Blob directory for an arbitrary session key under this store's root.
    /// Shared by [`Self::blob_dir`] and [`Self::purge_all`], which must reach
    /// earlier-epoch directories the read scope widens to.
    fn blob_dir_for(&self, key: &str) -> PathBuf {
        if key.is_empty() {
            self.inner.base_dir.clone()
        } else {
            self.inner.base_dir.join(cache_directory_name(key))
        }
    }

    /// Persist the content to disk if it exceeds `threshold_tokens`.
    ///
    /// Returns a reference marker string if the content was persisted, or
    /// `None` if the content is small enough to remain in the context window.
    pub fn persist_if_large(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        content: &str,
        threshold_tokens: usize,
    ) -> Option<String> {
        if estimate_tokens_smart(content) <= threshold_tokens {
            return None;
        }
        self.persist(tool_call_id, tool_name, content)
    }

    /// Persist `content` unconditionally and return its reference marker, or
    /// `None` when the write failed (logged here).
    ///
    /// The ungated half of [`Self::persist_if_large`], for a caller that decides
    /// "is this large" on one string and stores another:
    /// `result_processing::recovery_footer_for` gates on the flattened text the
    /// model would otherwise receive and stores its line-preserving rendering,
    /// whose token estimate is a different number (see `tool_output::render`).
    /// The marker's token count describes what is on disk.
    pub fn persist(&self, tool_call_id: &str, tool_name: &str, content: &str) -> Option<String> {
        let tokens = estimate_tokens_smart(content);

        let cache = self.inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let dir = self.blob_dir();
        if let Err(e) = create_private_dir(&dir) {
            tracing::warn!(
                dir = %dir.display(),
                error = %e,
                "failed to create session blob dir for tool result"
            );
            return None;
        }
        let path = self.blob_path(tool_call_id, tool_name);

        if let Err(e) = write_private_file(&path, content) {
            tracing::warn!(
                tool_call_id = tool_call_id,
                tool_name = tool_name,
                error = %e,
                "failed to persist tool result to disk"
            );
            return None;
        }

        drop(cache);
        let marker = Self::marker(&path, tokens, tool_name);
        crate::tools::result_processing::record_call_blob(
            self,
            tool_call_id,
            tool_name,
            content,
            &marker,
        );
        Some(marker)
    }

    /// The file [`Self::persist`] writes for this call: a sanitized
    /// `{tool_call_id}_{tool_name}.txt` in this handle's blob directory. One
    /// call id, one file — a second persist for the same call replaces it.
    #[must_use]
    pub fn blob_path(&self, tool_call_id: &str, tool_name: &str) -> PathBuf {
        self.blob_dir()
            .join(blob_file_name(tool_call_id, tool_name))
    }

    /// The marker [`Self::persist`] would return for this call and a blob of
    /// `tokens` tokens — the exact string, without writing anything. What a
    /// caller measures to know a spill would not be smaller than its marker.
    #[must_use]
    pub fn marker_for(&self, tool_call_id: &str, tool_name: &str, tokens: usize) -> String {
        Self::marker(&self.blob_path(tool_call_id, tool_name), tokens, tool_name)
    }

    fn marker(path: &Path, tokens: usize, tool_name: &str) -> String {
        format!(
            "{}{} ({} tokens, {})]",
            PERSISTED_REF_PREFIX,
            path.display(),
            tokens,
            tool_name,
        )
    }

    /// Read back the blob this store wrote **for `tool_call_id`**.
    ///
    /// The path always arrives from a `[Full output persisted: …]` marker
    /// inside persisted tool text. That marker is server-written, but it is
    /// still **data** read back out of a log, so a path gets both available
    /// bindings before a single byte is read.
    ///
    /// # One canonicalization, all three gates
    ///
    /// The gates deliberately live in one function because they must bind
    /// the **same** file (判据 §12: the check and the thing it authorises have
    /// to be derived at one point). Splitting them — a name check on the raw
    /// path, a containment check on the resolved one — is a hole, not a style
    /// choice: a symlink at `<root>/<mine>/c-mine_grep.txt` pointing at
    /// `<root>/<victim>/toolu_v_bash.txt` passes a raw-path name check and a
    /// resolved-path containment check simultaneously. Everything below is
    /// checked against `target`, the resolved path.
    ///
    /// * **Containment** — against the store **base** directory, not
    ///   `Self::blob_dir`: blobs live in per-session subdirectories under the
    ///   base, so checking against one handle's `blob_dir()` would reject every
    ///   other session's legitimate blob. Canonicalizing both sides is what
    ///   stops `<root>/../../etc/hosts` from passing the prefix test.
    /// * **Session** — `Self::blob_dir_is_in_read_scope`, because containment
    ///   against the base admits every session's blobs and the call binding
    ///   below is only a name prefix. This is the gate that carries the trust
    ///   boundary this module's readers actually have: `trace.tool_output`
    ///   loads the event log per session key, so a marker it followed must
    ///   resolve inside that session's own blob directory (or an earlier epoch
    ///   of it — `Self::read_scope_keys` owns that definition, and this gate
    ///   reuses it rather than restating it).
    /// * **Ownership** — [`blob_belongs_to_call`], because a session directory
    ///   holds every call of that session. Read that function's doc for
    ///   exactly how strong that binding is; it is a name prefix, not set
    ///   membership, and the session gate above is what stops the prefix hole
    ///   from crossing a trust boundary.
    ///
    /// Fail-closed in every direction, and none of them is allowed to soften
    /// into "here are some bytes" (判据 §8): a path that does not exist makes
    /// `canonicalize()` return `Err`; one outside the root, or one naming
    /// another call's blob, returns `PermissionDenied`.
    ///
    /// # What canonicalization does NOT close: hardlinks
    ///
    /// Resolving the path defeats symlinks and `..`, and it is measured, not
    /// assumed: `a_symlink_is_judged_by_what_it_resolves_to` (a real assertion
    /// wherever the host can create one — Windows without Developer Mode
    /// cannot). A **hardlink** has no target to resolve: both names are equal
    /// directory entries for one inode, so `canonicalize()` returns the name it
    /// was handed and the ownership gate reads the ATTACKER's chosen name while
    /// the bytes are the victim's. Measured on this host and pinned by
    /// `a_hardlink_is_not_closed_by_canonicalization`.
    ///
    /// This is a residue, not an escalation, and no name-based check can close
    /// it: creating that link requires write access inside the store root,
    /// which already implies being able to read the victim's file directly.
    pub fn read_call_blob(&self, path: &Path, tool_call_id: &str) -> std::io::Result<String> {
        let root = self.inner.base_dir.canonicalize()?;
        let target = path.canonicalize()?;
        if !target.starts_with(&root) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "blob path outside the tool_results root",
            ));
        }
        if !self.blob_dir_is_in_read_scope(&root, &target) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "blob belongs to a different session",
            ));
        }
        if !blob_belongs_to_call(&target, tool_call_id) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "blob was written for a different tool call",
            ));
        }
        std::fs::read_to_string(target)
    }

    /// Whether `target` sits **directly in** a blob directory this handle is
    /// allowed to read: its own session's, an earlier epoch of the same base
    /// key ([`Self::read_scope_keys`]), or the unscoped root.
    ///
    /// # Why parent equality, not `starts_with`
    ///
    /// `persist_if_large` writes every blob directly into [`Self::blob_dir`] —
    /// never nested — so parent equality is exact. `starts_with` on the root
    /// would be the same predicate as the containment check that already ran
    /// (判据 §2: a gate that cannot be red is not a gate), and `starts_with` on
    /// a session directory would additionally admit anything a future
    /// subdirectory under it ever holds.
    ///
    /// # Why the unscoped root is in the set
    ///
    /// `blob_dir_for("")` IS the base directory, so an unscoped handle writes
    /// flat. Production has one such writer left:
    /// `browser_tools::offload_full_content` falls back to the unscoped store
    /// when `turn_context::current_session_key()` is `None` (direct
    /// `tools.invoke`, non-gateway paths), and tests construct unscoped stores
    /// throughout. A flat blob was written under no session, so admitting it
    /// cannot serve session B's bytes to session A — there is no B. It is
    /// depth-1 only: `<root>/<other-session>/x.txt` has a different parent and
    /// is refused, which is the whole point.
    ///
    /// Making that browser fallback fail-closed instead would let this arm go
    /// away; it is left because refusing there would silently drop content the
    /// model was told it could recover, which is the more expensive failure.
    fn blob_dir_is_in_read_scope(&self, root: &Path, target: &Path) -> bool {
        let Some(parent) = target.parent() else {
            return false;
        };
        if parent == root {
            return true;
        }
        self.read_scope_keys()
            .iter()
            .filter(|key| !key.is_empty())
            .any(|key| parent == root.join(cache_directory_name(key)))
    }

    fn index(&self) -> MutexGuard<'_, Option<ContentIndex>> {
        let mut guard = self.inner.index.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            self.reconcile_index(&mut guard);
        }
        guard
    }

    fn reconcile_index(&self, index: &mut Option<ContentIndex>) {
        let opened = match index.take() {
            Some(current) => Ok(current),
            None => ContentIndex::open(&self.inner.base_dir.join(INDEX_DB_NAME)),
        };
        let checked = opened.and_then(|idx| {
            idx.reconcile_tool_cache(|session, name, bytes, digest| {
                use sha2::{Digest, Sha256};
                if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
                    || !name.ends_with(".txt")
                {
                    return false;
                }
                let dir = self.blob_dir_for(session);
                let path = dir.join(name);
                if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
                    || !std::fs::symlink_metadata(&path)
                        .is_ok_and(|m| m.is_file() && m.len() == bytes)
                {
                    return false;
                }
                std::fs::read(path).is_ok_and(|body| hex::encode(Sha256::digest(body)) == digest)
            })?;
            Ok(idx)
        });
        match checked {
            Ok(ready) => *index = Some(ready),
            Err(error) => {
                tracing::warn!(%error, "tool-result cache unavailable until reconciliation succeeds")
            }
        }
    }

    /// Index an offloaded tool output into the retrieval store so the model
    /// can BM25-search it via `ctx_search`. Best-effort: returns `None` (and
    /// logs) on any failure, and `Some(outcome)` with the section count on
    /// success. Callers use the outcome to build the model-facing hint.
    pub fn index_output(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        content: &str,
    ) -> Option<IndexOutcome> {
        let index = self.index();
        let idx = index.as_ref()?;
        // Label the rows `{tool_name}:{short_id}` rather than the bare call
        // id: a hit's `source` is surfaced to the model as "the tool call the
        // section came from", and a naked UUID says nothing about which tool
        // produced it. The id suffix keeps the label unique, so re-indexing
        // the same call still replaces its own chunks (the `(source,
        // chunk_no)` identity) instead of colliding with another call of the
        // same tool.
        let source = source_label(tool_name, tool_call_id);
        let name = blob_file_name(tool_call_id, tool_name);
        // A stand-alone index is useful in this turn, but must not acquire
        // a durable binding from a file written later under the same name.
        let backing = self
            .blob_dir()
            .join(&name)
            .is_file()
            .then_some(name.as_str());
        match idx.index_tool_text(&self.session, &source, tool_name, content, backing) {
            Ok(out) => Some(out),
            Err(e) => {
                tracing::warn!(
                    tool_call_id,
                    tool_name,
                    error = %e,
                    "failed to index tool output for retrieval"
                );
                None
            }
        }
    }

    /// Snapshot witnesses once, without retaining the index lock while rendering.
    pub(crate) fn indexed_sources(
        &self,
    ) -> std::result::Result<impl Fn(&str, &str, &str) -> bool, String> {
        let bindings = self
            .index()
            .as_ref()
            .map(|idx| idx.tool_bindings(&self.session))
            .transpose()
            .map_err(|e| format!("tool index unavailable: {e}"))?
            .unwrap_or_default();
        Ok(move |call: &str, tool: &str, text: &str| {
            use sha2::{Digest, Sha256};
            bindings
                .get(&(source_label(tool, call), blob_file_name(call, tool)))
                .is_some_and(|(bytes, digest)| {
                    *bytes == text.len() as u64
                        && digest == &hex::encode(Sha256::digest(text.as_bytes()))
                })
        })
    }

    /// Session keys this handle reads under: its own key plus every earlier
    /// epoch of the same base session key. A compaction-driven session split
    /// (`epoch + 1`) seeds the child with the parent's `[Full output
    /// persisted: …]` markers verbatim while the index rows stay keyed to the
    /// parent epoch — without the widened read scope, `ctx_search` in the
    /// child finds nothing for exactly the content its in-context markers
    /// advertise. Epochs of one base key are one trust domain (same agent,
    /// same conversation), so the widening cannot cross INV-ISO; writes and
    /// purges stay exact-key. Non-epoch and unparseable keys degrade to the
    /// single exact key.
    fn read_scope_keys(&self) -> Vec<String> {
        let mut keys = vec![self.session.clone()];
        if let Some(parsed) = crate::routing::session_key::SessionKey::parse(&self.session) {
            for epoch in 0..parsed.epoch() {
                let key = parsed.with_epoch(epoch).to_key_string();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    /// BM25-search tool output previously offloaded **by this session** —
    /// including earlier epochs of the same base session key (see
    /// `Self::read_scope_keys`). Returns up to `limit` hits, most relevant
    /// first. Empty when nothing is indexed or the index is unavailable —
    /// never errors out to the caller.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let index = self.index();
        let Some(idx) = index.as_ref() else {
            return Vec::new();
        };
        let keys = self.read_scope_keys();
        let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        idx.search_sessions(&key_refs, query, limit)
            .unwrap_or_default()
    }

    /// [`Self::search`] over the sections of one indexed output — the one
    /// indexed under `source` (a `source_label`) — ranked among themselves.
    ///
    /// `None` when the index is unavailable or the query failed: "no section
    /// matched" is an answer only a working index can give, so a failure is
    /// not flattened into an empty list here (unlike [`Self::search`], whose
    /// callers render no hits and a dead index the same way).
    pub fn search_source(&self, source: &str, query: &str, limit: usize) -> Option<Vec<SearchHit>> {
        let index = self.index();
        let idx = index.as_ref()?;
        let keys = self.read_scope_keys();
        let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        match idx.search_source(&key_refs, source, query, limit) {
            Ok(hits) => Some(hits),
            Err(e) => {
                tracing::warn!(source, error = %e, "source-scoped search failed");
                None
            }
        }
    }

    /// Number of indexed sections readable by this handle — its own session
    /// plus earlier epochs of the same base key (see
    /// `Self::read_scope_keys`). `0` when the index is empty or unavailable.
    pub fn indexed_sections(&self) -> usize {
        let index = self.index();
        let Some(idx) = index.as_ref() else {
            return 0;
        };
        let keys = self.read_scope_keys();
        let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        idx.len_sessions(&key_refs).unwrap_or(0)
    }

    /// Remove the shared base directory and all its contents — *every*
    /// session's blobs plus the index. Process-teardown scale; a session that
    /// wants only its own artifacts gone calls [`Self::purge_all`].
    ///
    /// **Session-scoped handles must not call this.** A session-scoped
    /// handle (`for_session(...)`) shares the underlying base directory
    /// with every other live session — calling `cleanup()` from one would
    /// silently delete every other session's offloaded output. A
    /// session-scoped call is therefore refused: it logs the misuse and
    /// falls back to `purge_all_sync()`, which removes only this session's
    /// blobs. The boot-time unscoped root is the only safe caller, and the
    /// deny-breaker's `purge_all` is the per-session counterpart.
    pub fn cleanup(&self) {
        if !self.session.is_empty() {
            tracing::error!(
                session = %self.session,
                "ToolResultStore::cleanup invoked on session-scoped handle; \
                 delegating to purge_all_sync() to preserve other concurrent sessions"
            );
            self.purge_all_sync();
            return;
        }
        if self.inner.base_dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&self.inner.base_dir) {
                tracing::warn!(
                    dir = %self.inner.base_dir.display(),
                    error = %e,
                    "failed to clean up tool result store"
                );
            }
        }
    }

    /// Purge **this session's** offloaded tool results — the `.txt` blobs *and*
    /// the FTS5 index entries — while keeping the store usable for the rest of
    /// the session (the directories and `index.db` survive; only this session's
    /// contents go).
    ///
    /// This is the **anti-reference-bypass** countermeasure (maps `OpenSquilla`'s
    /// `StaleOutputCache.purge`). Offloaded output is otherwise retrievable
    /// indefinitely via `read_file` on the `[Full output persisted: …]` marker
    /// path or via `ctx_search` over the index — neither of which consults the
    /// approval gate. So when a session trips the denial circuit-breaker, the
    /// gate's enforcement could be sidestepped by mining a result that was
    /// cached under an earlier, more permissive moment. Wiping both vectors at
    /// the trip closes that hole. It fires only on the brute-force threshold,
    /// so ordinary large-output workflows are never disturbed.
    ///
    /// The session scope is load-bearing: three refusals in one Panel tab used
    /// to delete every *other* tab's blobs and index rows too, leaving their
    /// in-context `[Full output persisted: …]` markers pointing at files that
    /// no longer existed.
    ///
    /// The purge iterates the FULL read scope ([`Self::read_scope_keys`]) — this
    /// handle's own key **plus every earlier epoch** of the same base session.
    /// A compaction split seeds the child (epoch N+1) with the parent's
    /// `[Full output persisted: …]` markers and lets `ctx_search` / `read_file`
    /// read the parent's (epoch N) blobs and index rows. Purging only the
    /// current epoch would leave exactly that pre-split content minable after
    /// the denial breaker trips — the hole this countermeasure exists to close.
    /// Widening stays inside INV-ISO (epochs of one base key are one trust
    /// domain); it never touches another agent or conversation.
    /// Sync body of [`Self::purge_all`], moved off the async executor.
    ///
    /// `purge_all` is reached at the gate-trip edge (denial circuit breaker)
    /// from two async sites: `confirm_with_memory` in `scoped/dispatch.rs`
    /// and the elevation-gate in `sandbox/workspace`. Both run on the
    /// tool-dispatch path; a synchronous walk of `base_dir` plus FTS5
    /// deletes would hold the runtime thread for as many milliseconds as
    /// there are sessions worth of blobs, and every sibling call in the
    /// harness's parallel batch pays that stall. The public `purge_all`
    /// hands the work to `spawn_blocking`; this private body holds the
    /// actual filesystem + index delete.
    fn purge_all_sync(&self) {
        for key in self.read_scope_keys() {
            if let Err(err) = self.purge_cache_for(&key, &[], &HashSet::new()) {
                tracing::warn!(%err, "tool result cache purge incomplete");
            }
        }
    }

    // An edit invalidates the derived cache only for this exact epoch.
    pub(crate) fn invalidate_session_cache(
        &self,
        newer_sources: &[(uuid::Uuid, RawRef)],
        pending_calls: &HashSet<(uuid::Uuid, String)>,
    ) -> std::io::Result<()> {
        self.purge_cache_for(&self.session, newer_sources, pending_calls)
    }

    // Keep only a digest while the call is unsettled. A filename can select
    // a candidate, but only a committed, verified body can restore its bytes.
    fn pending_cache_marker(name: &str) -> Option<(&str, &str)> {
        let (key, digest) = name.strip_prefix(PENDING_CACHE_PREFIX)?.split_once('-')?;
        [key, digest]
            .iter()
            .all(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some((key, digest))
    }

    fn remember_pending_cache(
        &self,
        path: &Path,
        name: &str,
        pending_calls: &HashSet<(uuid::Uuid, String)>,
    ) -> std::io::Result<()> {
        for (turn, call) in pending_calls {
            if !blob_belongs_to_call(path, call) || !std::fs::symlink_metadata(path)?.is_file() {
                continue;
            }
            let body = self.read_call_blob(path, call)?;
            self.remember_cache_digest(path, name, *turn, call, &body)?;
        }
        Ok(())
    }

    fn remember_cache_digest(
        &self,
        path: &Path,
        name: &str,
        turn: uuid::Uuid,
        call: &str,
        body: &str,
    ) -> std::io::Result<()> {
        let key = self.raw_digest(call, name, &turn.to_string());
        let digest = self.raw_digest(call, name, body);
        let marker = path.with_file_name(format!("{PENDING_CACHE_PREFIX}{key}-{digest}"));
        #[cfg(feature = "test-helpers")]
        if std::env::var_os("ALEPH_TEST_MARKER_FAILURE").is_some() {
            return Err(std::io::Error::other("marker fault"));
        }
        if let Err(e) = std::fs::File::create_new(marker) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
        Ok(())
    }

    fn restore_pending_cache(
        &self,
        dir: &Path,
        index: &ContentIndex,
        pending: &HashMap<String, HashSet<String>>,
        turn: uuid::Uuid,
        source: &RawRef,
    ) -> std::io::Result<()> {
        use std::io::Write;
        let name = blob_file_name(&source.call_id, &source.tool);
        let key = self.raw_digest(&source.call_id, &name, &turn.to_string());
        let Some(digests) = pending.get(&key) else {
            return Ok(());
        };
        let matches = |body: &str| digests.contains(&self.raw_digest(&source.call_id, &name, body));
        let raw = self.read_raw(source)?;
        let rendered = crate::tool_output::render::line_preserving(&raw);
        let body = if matches(&rendered.text) {
            rendered.text.as_ref()
        } else if matches(&raw) {
            &raw
        } else {
            return Ok(());
        };
        let path = dir.join(&name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut tmp = tempfile::Builder::new()
                    .prefix(RESTORE_CACHE_PREFIX)
                    .tempfile_in(dir)?;
                tmp.write_all(body.as_bytes())?;
                #[cfg(feature = "test-helpers")]
                if std::env::var("ALEPH_TEST_INVALIDATION_CUT").as_deref() == Ok("restore_body") {
                    println!("INVALIDATION restore_body");
                    loop {
                        std::thread::park();
                    }
                }
                tmp.persist_noclobber(&path).map_err(|e| e.error)?;
            }
            Err(e) => return Err(e),
            // Retry an interrupted reindex without clobbering a later writer.
            Ok(meta) if meta.is_file() && self.read_call_blob(&path, &source.call_id)? == body => {
                ()
            }
            Ok(_) => return Err(std::io::ErrorKind::AlreadyExists.into()),
        }
        index
            .index_tool_text(
                &self.session,
                &source_label(&source.tool, &source.call_id),
                &source.tool,
                body,
                Some(&name),
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    fn purge_cache_for(
        &self,
        key: &str,
        newer_sources: &[(uuid::Uuid, RawRef)],
        pending_calls: &HashSet<(uuid::Uuid, String)>,
    ) -> std::io::Result<()> {
        use sha2::{Digest, Sha256};
        let mut index = self.index();
        let mut keep = HashSet::new();
        let mut pending = HashMap::<String, HashSet<String>>::new();
        // The journal is in sequence order. Select before checking bytes so an
        // unverifiable latest owner never falls back to a previous turn.
        let mut owners = HashMap::new();
        for (turn, source) in newer_sources {
            let name = blob_file_name(&source.call_id, &source.tool);
            owners.insert(name, (*turn, source));
        }
        let unsettled = |name: &str| {
            pending_calls
                .iter()
                .any(|(_, call)| blob_belongs_to_call(Path::new(name), call))
        };
        // 1. Remove this key's offloaded `.txt` blobs (the
        //    `read_file`-via-marker vector). Scoped by directory: each
        //    (base-key, epoch) wrote into its own `blob_dir_for(key)`.
        let dir = self.blob_dir_for(key);
        let files = (|| -> std::io::Result<()> {
            match std::fs::symlink_metadata(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
                Ok(meta) if !meta.is_dir() => {
                    return Err(std::io::ErrorKind::PermissionDenied.into())
                }
                Ok(_) => (),
            }
            let mut result = Ok(());
            // Call IDs and filenames can repeat. Verify the actual cache bytes
            // against a surviving journal reference, then bind the FTS rows
            // to those same bytes (a file rewrite may precede reindexing).
            let mut files = HashSet::new();
            for (name, (turn, source)) in &owners {
                let path = dir.join(name);
                if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
                    continue;
                }
                let Ok(body) = self.read_call_blob(&path, &source.call_id) else {
                    continue;
                };
                // Layer 2 may have rendered compact JSON into multiple lines.
                // Verify the original first, then use the writer's renderer.
                let exact = body.len() as u64 == source.bytes
                    && self.raw_digest(&source.call_id, &source.tool, &body) == source.digest;
                if exact
                    || self.read_raw(source).is_ok_and(|raw| {
                        crate::tool_output::render::line_preserving(&raw).text == body
                    })
                {
                    if unsettled(name) {
                        // The subsequent request may fail without writing a blob.
                        // Keep proof for the committed owner while hiding its body.
                        if let Err(e) =
                            self.remember_cache_digest(&path, name, *turn, &source.call_id, &body)
                        {
                            result = Err(e);
                        }
                        continue;
                    }
                    keep.insert((
                        name.clone(),
                        source_label(&source.tool, &source.call_id),
                        hex::encode(Sha256::digest(body.as_bytes())),
                    ));
                    files.insert(name.as_str());
                }
            }
            for entry in std::fs::read_dir(&dir)? {
                let path = match entry {
                    Ok(entry) => entry.path(),
                    Err(e) => {
                        result = Err(e);
                        continue;
                    }
                };
                let name = path.file_name().and_then(|n| n.to_str());
                if name.is_some_and(|name| files.contains(name)) {
                    continue;
                }
                if let Some((key, digest)) = name.and_then(Self::pending_cache_marker) {
                    pending
                        .entry(key.to_owned())
                        .or_default()
                        .insert(digest.to_owned());
                    continue;
                }
                let interrupted = name.is_some_and(|n| n.starts_with(RESTORE_CACHE_PREFIX));
                if interrupted || path.extension().and_then(|e| e.to_str()) == Some("txt") {
                    if let Some(name) = name.filter(|_| !interrupted) {
                        // A failed recovery hint must never keep revoked bytes readable.
                        if let Err(e) = self.remember_pending_cache(&path, name, pending_calls) {
                            result = Err(e);
                        }
                    }
                    if let Err(e) = std::fs::remove_file(&path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            result = Err(e);
                        }
                    }
                }
            }
            result
        })();
        // 2. Clear this key's FTS5 rows (the `ctx_search` vector). `index()`
        // opens it lazily, so this also catches an on-disk `index.db` left by
        // an earlier turn that was never reopened this run.
        if let Some(idx) = index.as_ref() {
            if let Err(e) = idx.clear_tool_session(key, &keep) {
                *index = None;
                return Err(std::io::Error::other(e.to_string()));
            }
        } else if self.inner.base_dir.join(INDEX_DB_NAME).try_exists()? {
            return Err(std::io::Error::other("tool result index unavailable"));
        }
        files?;
        if !pending.is_empty() {
            for (name, (turn, source)) in &owners {
                if unsettled(name) {
                    continue;
                }
                let idx = index
                    .as_ref()
                    .ok_or_else(|| std::io::Error::other("tool result index unavailable"))?;
                self.restore_pending_cache(&dir, idx, &pending, *turn, source)?;
            }
            if pending_calls.is_empty() {
                for (key, digests) in pending {
                    for digest in digests {
                        std::fs::remove_file(
                            dir.join(format!("{PENDING_CACHE_PREFIX}{key}-{digest}")),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Async front door — hands the blocking I/O to the runtime's blocking
    /// pool. See `Self::purge_all_sync` for the rationale (sync-blocking-on-
    /// Tokio at the gate-trip edge, which stalls every sibling in the
    /// harness's parallel batch).
    ///
    /// # Why the offload is conditional
    ///
    /// `spawn_blocking` panics when no Tokio runtime is in scope, which made
    /// "does every caller run under a runtime?" a standing obligation — one
    /// answerable only by auditing call sites, and re-openable by the next
    /// path added. Both production call sites (`scoped::dispatch`'s
    /// `confirm_with_memory` and `sandbox::workspace`'s `execute`) do run
    /// under one today, so the audit passes; the point is that it should not
    /// have to be redone. The dependency is removed instead of verified.
    ///
    /// Falling back to inline is not a degraded mode: with no runtime there is
    /// no runtime thread to keep free, so the reason for the offload is
    /// absent too. What must not happen at this call site is either half of
    /// the alternative — skipping the purge (it is a security breaker's trip
    /// edge, the one moment the offloaded-result cache must actually go) or
    /// panicking through the gate that is mid-refusal.
    pub async fn purge_all(&self) {
        let inner = self.inner.clone();
        let session = self.session.clone();
        // `purge_all_sync` only consults `inner`/`session` on `self`, so
        // rebuilding a view here is equivalent to calling the method.
        let run = move || ToolResultStore { inner, session }.purge_all_sync();
        if tokio::runtime::Handle::try_current().is_ok() {
            let _ = tokio::task::spawn_blocking(run).await;
        } else {
            run();
        }
    }

    /// Sweep temporary directories and reconcile both FTS tables even when
    /// an earlier pass removed the files but failed to commit index cleanup.
    /// Unowned legacy directories expire only through the global TTL.
    pub fn sweep_stale(&self, cutoff: Duration) -> usize {
        let mut index = self.inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let removed = sweep_stale_tool_result_dirs(&self.inner.base_dir, cutoff);
        self.reconcile_index(&mut index);
        removed
    }
}

// =============================================================================
// Standalone helpers
// =============================================================================

/// Scan `text` for a `[Full output persisted: ...]` reference line and return
/// the first matching line if found.
#[must_use]
pub fn extract_persisted_ref(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| line.starts_with(PERSISTED_REF_PREFIX))
}

/// The blob path inside the first `[Full output persisted: <path> (<n>
/// tokens, <tool>)]` marker in `text`, or `None` when there is no marker.
///
/// The single derivation of "how do I get from marker text back to a file".
/// It lived in **five** places before 2026-09-06 — `result_processing`'s
/// private `parse_marker_path`, a `marker_path` helper in this file's own
/// tests, two `#[cfg(test)]` splitters in `browser_tools` (`exec.rs`,
/// `snapshot.rs`), and (nearly) a sixth in `gateway::handlers::tool_output` —
/// each re-stating the literal prefix that `PERSISTED_REF_PREFIX` already
/// owns. (The first count taken was "three": 判据 §6 — a miscount always runs
/// short, and the two `#[cfg(test)]` copies are what a grep for the *function
/// name* cannot see.) The marker is written by
/// [`ToolResultStore::persist_if_large`]; the parse belongs beside it, not in
/// each reader (判据 §1).
///
/// Splits on the LAST `" ("`, not the first: the path is arbitrary and
/// `C:\Program Files (x86)\…` is a real Windows path, while the trailing
/// `" (<n> tokens, <tool>)]"` is generated. Neither rule is total — `tool_name`
/// is **not** sanitized into the marker, so an MCP tool whose name contains
/// `" ("` breaks `rfind` exactly as a `Program Files (x86)` path broke `find`.
/// Recorded, not fixed here.

#[must_use]
pub fn extract_persisted_path(text: &str) -> Option<&str> {
    extract_persisted_ref(text).and_then(persisted_path_from_line)
}

pub(crate) fn persisted_paths(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(persisted_path_from_line)
}

fn persisted_path_from_line(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(PERSISTED_REF_PREFIX)?;
    let end = rest.rfind(" (")?;
    rest.get(..end)
}

/// Whether `path`'s file **name begins with** `{sanitize(tool_call_id)}_` —
/// the prefix [`ToolResultStore::persist_if_large`] gives a blob it writes for
/// that call.
///
/// This is a name-prefix test, **not** set membership, and the difference is
/// load-bearing. Read the gap section before relying on it.
///
/// # Why a reader needs this on top of root containment
///
/// [`ToolResultStore::read_call_blob`]'s containment check answers "is this
/// path inside my root", which is the right question for the store and the
/// wrong one for a reader that found the path in a MARKER: the marker lives in
/// tool text, and tool text is whatever the tool printed. A `file_read` of an
/// attacker-authored file, a `bash` that echoed one, a fetched web page — any
/// of them can contain a line starting with `[Full output persisted: `, and
/// [`extract_persisted_path`] scans every line by design (Layer-2 may prepend
/// an error digest above the real marker). Every session's blobs share one
/// root, so containment alone would let a crafted line inside session A's
/// output steer a server-side read at session B's blob — a confused deputy,
/// because the reader is trusted and the path is not.
///
/// Every marker that legitimately reaches a `SessionEvent::ToolResult`'s value
/// names that result's OWN call: `result_processing::apply_result_budget` and
/// `browser_tools::offload_full_content` both pass the current call id, and
/// `harness/agent/act.rs`'s turn spill rewrites `output.value` only on the arm
/// where `spill.call_id == call.id`. So the binding costs nothing legitimate.
///
/// # What it does NOT exclude
///
/// A prefix does not have to end at a name boundary. The blob name is
/// `{sanitize(call)}_{sanitize(tool)}.txt`, so a `tool_call_id` that is itself
/// a **structural prefix of other ids** admits every blob under it: asking with
/// the id `toolu` matches `toolu_01ABC…_bash.txt`, i.e. every Anthropic-shaped
/// call **in the directories the reader may open**. The caller would need a
/// `ToolResult` event of its own carrying that short id, plus a crafted marker
/// naming the victim's path — but with both, this gate does not stop it. Since
/// 2026-09-11 those directories are one session's own (plus earlier epochs of
/// it), so what remains admissible is a sibling call of the same conversation,
/// whose output that model already has.
///
/// **Not reachable through any in-repo id generator.** Every one synthesises a
/// fixed shape ending in a uuid nonce — `json_{name}_{nonce}`
/// (`providers/delta.rs:402`), `{tool}_{i}_{nonce}` (`providers/ollama.rs:363`),
/// `gemini_fc_{i}_{nonce}` (`providers/protocols/gemini/sse.rs:114`) — so a
/// caller cannot shorten its own id. **It IS reachable when an upstream
/// supplies the id verbatim**, which OpenAI-compatible providers do
/// (`providers/protocols/openai_chat/proto_impl.rs:186` carries `tc.id`
/// through unchanged; Gemini does the same at `sse.rs:120` when the payload
/// names one). A hostile or compromised "OpenAI-compatible" endpoint can
/// therefore emit `id: "toolu"` and close the gap itself.
///
/// # What closes it, and why it is not the exact match this doc used to name
///
/// ⚠️ This section replaces a 2026-09-07 note that said an exact match was
/// **blocked** by `browser_tools::offload_full_content` filing a blob "under
/// the calling tool rather than the snapshot tool". That premise was false, and
/// it was written in the form most expensive to be wrong in — an inherited
/// decision, meant to stop the next reader re-deriving it (判据 §1). Measured
/// 2026-09-11: all three production writers pass the name of the tool that owns
/// the call id — `result_processing::apply_result_budget` from the dispatch,
/// `harness/agent/act.rs`'s spill from a record holding both, and the browser
/// offload from `BrowserExecTool::NAME` / `BrowserSnapshotTool::NAME` under
/// `approval::current_tool_call_id()`. The `exec.rs` assertion it cited says
/// `browser_exec` files under **its own** name, which is what an exact match
/// wants, not what breaks it.
///
/// The exact match is still not taken, for a different and smaller reason: it
/// costs the reader a second event-log lookup (`ToolCallRequested.name` for the
/// same call) to bind a name recorded at write time and compared at read time —
/// enumeration-shaped (判据 §5), and a rename or MCP alias drift turns real
/// blobs into false `Expired`.
///
/// What actually closes the reachable half is
/// `ToolResultStore::blob_dir_is_in_read_scope`: the gap only matters across
/// sessions, and that gate is derived from what the reader already holds. A
/// short id still collides inside one session's own directory, where every
/// blob is already in that model's context anyway.
///
/// The file-name shape is `persist_if_large`'s, and
/// `persisted_blob_name_matches_its_call` fails if that shape ever changes —
/// otherwise every real blob would quietly start reading as expired.
#[must_use]
pub fn blob_belongs_to_call(path: &Path, tool_call_id: &str) -> bool {
    let prefix = format!("{}_", sanitize_for_filename(tool_call_id));
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name.starts_with(&prefix))
}

// =============================================================================
// TTL sweeper for stale per-session dirs
// =============================================================================

/// Sweep stale persisted-result directories under `root` and remove any whose
/// most-recent file mtime is older than `cutoff`. Empty directories are
/// removed unconditionally.
///
/// Returns the number of directories removed. Errors on individual entries
/// are logged at WARN and skipped so a single permission denial cannot stall
/// the sweep.
///
/// This is the directory-only convenience wrapper around the sweep core; it
/// does **not** clear index rows (it has no store handle). Production GC goes
/// through [`ToolResultStore::sweep_stale`], which does both. Exposed publicly
/// so test bootstraps and tools (e.g. an admin `aleph` CLI) can trigger a
/// one-shot dir GC pass without owning the background task.
pub fn sweep_stale_tool_result_dirs(root: &Path, cutoff: Duration) -> usize {
    let entries = match std::fs::read_dir(root) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(e) => {
            tracing::warn!(
                root = %root.display(),
                error = %e,
                "tool_result sweep: read_dir failed"
            );
            return 0;
        }
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        // The store layout is one directory per session_id; ignore stray
        // files at the root (`index.db` included) so we never delete
        // user-placed artifacts or the live retrieval index.
        let is_dir = entry.file_type().is_ok_and(|ft| ft.is_dir());
        if !is_dir {
            continue;
        }
        if dir_is_stale(&path, now, cutoff) {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => removed += 1,
                Err(e) => {
                    tracing::warn!(
                        dir = %path.display(),
                        error = %e,
                        "tool_result sweep: remove_dir_all failed"
                    );
                }
            }
        }
    }
    removed
}

/// True iff `dir` has no entries newer than `cutoff` from `now`. An empty
/// directory is always considered stale (it serves no purpose). Errors
/// reading individual files are treated as "fresh" — the sweep prefers
/// false negatives (skip removal) over false positives (kill live state).
fn dir_is_stale(dir: &Path, now: SystemTime, cutoff: Duration) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            // Unreadable entry → assume live, keep dir.
            return false;
        };
        let mtime = meta.modified().unwrap_or(now);
        if now.duration_since(mtime).unwrap_or(Duration::ZERO) < cutoff {
            return false;
        }
    }
    // Either no entries (empty dir → stale) or every entry was older than
    // `cutoff` (we'd have early-returned `false` otherwise).
    true
}

/// Spawn a background Tokio task that periodically calls
/// [`ToolResultStore::sweep_stale`] on the store's blob root.
///
/// Fire-and-forget: the task is detached (and keeps the store's shared inner
/// alive). Multiple calls with the same store will spawn multiple sweepers —
/// callers should invoke this once per store (the
/// [`set_global_tool_result_store`] entry point enforces that: its slot
/// installs once, and the sweeper is spawned only on the install that won).
///
/// No-op if there is no running Tokio runtime — log at DEBUG and return so
/// that non-async test bootstraps don't panic.
pub fn spawn_periodic_sweeper(
    store: Arc<ToolResultStore>,
    retention: Duration,
    interval: Duration,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        tracing::debug!(
            root = %store.inner.base_dir.display(),
            "tool_result sweeper not spawned: no Tokio runtime"
        );
        return;
    }
    tokio::spawn(async move {
        // First sweep is delayed by one interval so boot doesn't block on
        // a synchronous fs walk; opencode follows the same pattern.
        let mut ticker = tokio::time::interval(interval);
        // Skip the initial "fire immediately" tick.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let store = Arc::clone(&store);
            // Move the blocking fs walk off the async runtime.
            let removed =
                match tokio::task::spawn_blocking(move || store.sweep_stale(retention)).await {
                    Ok(count) => count,
                    Err(e) => {
                        tracing::warn!(error = %e, "tool_result sweeper task failed");
                        0
                    }
                };
            if removed > 0 {
                tracing::info!(removed, "tool_result sweeper reclaimed stale session dirs");
            }
        }
    });
}

// =============================================================================
// Owner-only spill files
// =============================================================================
//
// Spilled blobs are the one artifact on this path that outlives the run (7-day
// TTL) and they carry whatever `web_fetch` / `browser` / MCP captured, so they
// get the same owner-only treatment the vault, `config.toml` and the node token
// already get (`src/secrets/vault.rs`, `src/config/save.rs`). Windows is a
// no-op, matching those call sites' `cfg(unix)` gate.

/// Create `dir` and its parents, then clamp it to owner-only on Unix.
///
/// The chmod runs even when the directory already existed: `DirBuilder::mode`
/// would only reach directories this call creates, leaving every install made
/// before this hardening on a `0o755` root forever.
///
/// A chmod failure is logged rather than propagated. The blobs themselves are
/// created `0o600` independently of this, so a filesystem without Unix
/// permissions loses a defense-in-depth layer instead of losing every offloaded
/// result (the caller's failure mode is "no spill at all").
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            tracing::warn!(
                dir = %dir.display(),
                error = %e,
                "failed to restrict tool result dir to owner-only"
            );
        }
    }
    Ok(())
}

/// Write `content` to `path`, creating it owner-only on Unix.
///
/// `truncate(true)` restores what the `std::fs::write` this replaced implied:
/// a re-persist under the same call id writing *shorter* content would
/// otherwise leave the previous blob's tail behind, and `read_file` /
/// `ctx_search` would serve those stale bytes as current output.
///
/// `mode` applies only to a file this call creates; a blob left `0o644` by a
/// pre-hardening run keeps that mode until the TTL sweep reclaims it, shielded
/// meanwhile by the `0o700` parent.
fn write_private_file(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(content.as_bytes())
}

/// The file name a persist under (`tool_call_id`, `tool_name`) writes, in
/// whatever directory the store scopes it to. What names a blob as a call's
/// own — the directory differs between the scoped and unscoped handle of one
/// store, the file name does not.
pub(crate) fn blob_file_name(tool_call_id: &str, tool_name: &str) -> String {
    format!(
        "{}_{}.txt",
        sanitize_for_filename(tool_call_id),
        sanitize_for_filename(tool_name)
    )
}

/// Last 8 chars of a tool call id (char-safe). Call-id *prefixes* are constant
/// (`toolu_…`, `call_…`), so the tail is the distinctive part — the head would
/// collide across every call of the run.
/// The `source` label an offloaded output is indexed under:
/// `{tool_name}:{last 8 chars of the call id}`. [`tool_of_source_label`] is its
/// inverse; the two live together so the format has one owner.
pub(crate) fn source_label(tool_name: &str, tool_call_id: &str) -> String {
    format!("{tool_name}:{}", short_call_id(tool_call_id))
}

/// The tool named in a `source` label written by `source_label`, or `None`
/// when the label names no tool.
///
/// Splits at the FIRST `:`. The call-id half may itself contain one (Kimi-style
/// ids read `functions.bash:0`), the tool half cannot: every dispatched tool
/// name is in the provider function-name alphabet `[A-Za-z0-9_-]` (MCP names
/// are mapped onto it by `tools::handlers::mcp::sanitize_tool_name`), plus the
/// `.` alias `resolve()` accepts. `None` covers rows indexed before labels
/// carried the tool (2026-07-16) — a bare call id with no `:` — and an empty
/// tool half; callers must then say "unknown", not guess.
#[must_use]
pub fn tool_of_source_label(label: &str) -> Option<&str> {
    label
        .split_once(':')
        .map(|(tool, _)| tool)
        .filter(|tool| !tool.is_empty())
}

fn short_call_id(id: &str) -> &str {
    let skip = id.chars().count().saturating_sub(8);
    match id.char_indices().nth(skip) {
        Some((byte_idx, _)) => &id[byte_idx..],
        None => id,
    }
}

// The dot cannot occur in any legacy sanitized directory name. A legacy
// path does not prove ownership and is left for process-wide TTL eviction.
fn cache_directory_name(session: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "session.{}",
        hex::encode(Sha256::digest(session.as_bytes()))
    )
}

/// Replace characters unsafe for filenames with underscores.
fn sanitize_for_filename(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // ========================================================================
    // The process-global handle, as a capability slot
    // ========================================================================

    /// See `session::service::tests::the_accessor_exposes_this_handle_to_the_roster`
    /// for why this asserts through the accessor rather than the static.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = global_tool_result_store_slot();
        assert_eq!(slot.id(), "tools/result-store");
        assert!(matches!(slot.missing(), MissingSemantics::FailsClosed));
    }

    #[test]
    fn spill_suffix_collision_keeps_distinct_file_identity() {
        let (_dir, store, _) = test_store("suffix");
        let (a, b) = ("left12345678", "right12345678");
        let tool = "scratchpad";
        let label = source_label(tool, a);
        assert_eq!(label, source_label(tool, b));
        assert_ne!(blob_file_name(a, tool), blob_file_name(b, tool));
        for (id, text) in [(a, "earlierword"), (b, "latestword")] {
            store.persist(id, tool, text).unwrap();
            store.index_output(id, tool, text).unwrap();
        }
        for (id, text) in [(a, "earlierword"), (b, "latestword")] {
            assert_eq!(
                std::fs::read_to_string(store.blob_path(id, tool)).unwrap(),
                text
            );
        }
        // Both calls address the same index source. Only the last is searchable.
        assert!(store
            .search_source(&label, "earlierword", 1)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.search_source(&label, "latestword", 1).unwrap().len(),
            1
        );
    }

    #[test]
    fn spill_source_scope_before_rank() {
        use crate::routing::session_key::SessionKey;
        let (_dir, store, _) = test_store("scope");
        let root = Arc::new(store);
        let key = SessionKey::Main {
            agent_id: "agent-a".into(),
            main_key: "main".into(),
            epoch: 0,
        };
        let parent = ToolResultStore::for_session(&root, key.to_key_string());
        let child = ToolResultStore::for_session(&root, key.with_next_epoch().to_key_string());
        let other = ToolResultStore::for_session(&root, "agent:b:main");
        let tool = "scratchpad";
        let id = "parent12345678";
        let expected = source_label(tool, id);
        let body = "needle 中文。\nrepeated title #99";
        for _ in 0..2 {
            parent.index_output(id, tool, body).unwrap();
        }
        parent
            .index_output("alternate", tool, "needle needle needle")
            .unwrap();
        other
            .index_output(id, tool, "needle unrelatedword")
            .unwrap();
        for store in [&parent, &child] {
            let hits = store.search_source(&expected, "needle", 1).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].source, expected);
            assert_eq!(hits[0].body, body);
            assert!(store
                .search_source("wrong", "needle", 1)
                .unwrap()
                .is_empty());
            assert!(store.search("unrelatedword", 1).is_empty());
        }
        child.index_output(id, tool, "descendantword").unwrap();
        assert!(parent.search("descendantword", 1).is_empty());
        child.purge_all_sync();
        for store in [&parent, &child] {
            assert!(store.search("needle", 1).is_empty());
            assert!(store.search("descendantword", 1).is_empty());
        }
        assert_eq!(other.search("unrelatedword", 1).len(), 1);
    }

    #[test]
    fn spill_recovery_tools_limit_hints_and_storage() {
        use crate::tools::result_processing::{apply_result_budget, RecoveryTools};
        let (_dir, store, _) = test_store("permissions");
        let body = "alphabet payload data\n".repeat(4000);
        let apply = |id, file_read| {
            apply_result_budget(
                id,
                "scratchpad",
                &body,
                Some(&store),
                Some(1024),
                None,
                RecoveryTools {
                    ctx_search: false,
                    file_read,
                },
            )
        };
        let cut = apply("denied", false);
        assert!(cut.persisted_path.is_none());
        assert!(!store.blob_path("denied", "scratchpad").exists());
        assert!(cut.text.contains("no tool recovery route"));
        assert!(!cut.text.contains("file_read") && !cut.text.contains("ctx_search"));
        assert_eq!(store.indexed_sections(), 0);

        let saved = apply("fileonly", true);
        assert!(!saved.text.contains("ctx_search"));
        let path = saved.persisted_path.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        let readable = crate::builtin_tools::FileReadTool::can_read_saved_text(&path, &body);
        assert_eq!(saved.text.contains("file_read"), readable);
        assert_eq!(saved.text.contains("no tool recovery route"), !readable);
        // Hiding the search tool does not disable the synchronous index.
        assert_eq!(store.indexed_sections(), 200);
    }

    #[test]
    fn spill_recovery_hints_follow_available_storage() {
        use crate::tools::result_processing::{apply_result_budget, RecoveryTools};
        let (_dir, store, base) = test_store("unavailable");
        let body = "alphabet payload data\n".repeat(4000);
        let apply = |id| {
            apply_result_budget(
                id,
                "scratchpad",
                &body,
                Some(&store),
                Some(1024),
                None,
                RecoveryTools::ALL,
            )
        };
        let db = base.join(INDEX_DB_NAME);
        std::fs::create_dir(&db).unwrap();
        assert!(store.index().is_none());
        // Keep SQLite unavailable through both failure cases.
        let saved = apply("diskonly");
        assert!(store.index().is_none());
        assert!(!saved.text.contains("ctx_search"));
        let path = saved.persisted_path.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        let readable = crate::builtin_tools::FileReadTool::can_read_saved_text(&path, &body);
        assert!(saved.text.contains(if readable {
            "file_read"
        } else {
            "no tool recovery route"
        }));
        std::fs::create_dir(store.blob_path("failed", "scratchpad")).unwrap();
        let failed = apply("failed");
        assert!(failed.persisted_path.is_none());
        assert!(!failed.text.is_empty() && failed.text.len() < body.len());
        assert!(!failed.text.contains("file_read") && !failed.text.contains("ctx_search"));

        std::fs::remove_dir(&db).unwrap();
        assert!(store.index().is_some());
        let recovered = apply("recovered");
        assert_eq!(
            std::fs::read_to_string(recovered.persisted_path.unwrap()).unwrap(),
            body
        );
        assert!(recovered.text.contains("ctx_search"));
        assert!(!store.search("alphabet", 1).is_empty());
    }

    /// Build a test store rooted in a scratch directory instead of ~/.aleph/.
    ///
    /// The guard comes back with it: it owns the tree, so it must be bound in
    /// the caller's frame. See [`crate::utils::scratch::scratch_root`].
    fn test_store(_name: &str) -> (tempfile::TempDir, ToolResultStore, PathBuf) {
        let (scratch, base) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&base).unwrap();
        let store = ToolResultStore::with_dir_for_tests(base.clone());
        (scratch, store, base)
    }

    #[cfg(unix)]
    #[test]
    fn raw_archive_roundtrip_through_aliased_cache_parent() {
        let (_guard, base) = crate::utils::scratch::scratch_root();
        std::fs::create_dir(&base).unwrap();
        let alias = base.with_file_name("alias");
        std::os::unix::fs::symlink(&base, &alias).unwrap();
        let root = Arc::new(ToolResultStore::with_dir_for_tests(alias.join("cache")));
        let store = ToolResultStore::for_session(&root, "agent:main:a");
        let source = store
            .archive_raw("new", "file_read", "currentneedle")
            .unwrap();
        assert!(store.raw_present(&source));
        assert_eq!(store.read_raw(&source).unwrap(), "currentneedle");
    }

    #[test]
    fn raw_archive_roundtrip() {
        let (_guard, store, cache) = test_store("raw");
        let root = Arc::new(store);
        let a = ToolResultStore::for_session(&root, "agent:main:a");
        let b = ToolResultStore::for_session(&root, "agent_main_a");
        let original = "原文🙂 café\n".repeat(8000);
        let source = a.archive_raw("same", "file_read", &original).unwrap();
        let other = b.archive_raw("same", "file_read", &original).unwrap();
        assert_eq!(source.bytes, original.len() as u64);
        assert_ne!(source.digest, other.digest);
        let foreign_read = b.read_raw(&source);
        assert!(foreign_read.is_err());
        assert!(root.read_raw(&source).is_err());
        assert!(a
            .read_call_blob(&a.raw_path(&source).unwrap(), "same")
            .is_err());
        assert!(a.search("café", 10).is_empty());
        a.index_output("same", "file_read", "searchable cache")
            .unwrap();
        assert!(a.indexed_sections() > 0);
        a.purge_all_sync();
        assert_eq!(a.indexed_sections(), 0);
        drop((root, a, b));
        let root = Arc::new(ToolResultStore::with_dir_for_tests(cache));
        let a = ToolResultStore::for_session(&root, "agent:main:a");
        let read_back = a.read_raw(&source).unwrap();
        assert_eq!(read_back, original);
        for bad in ["", ".", "..", "../other", "a\\b", "a\0b"] {
            assert!(a.archive_raw(bad, "file_read", &original).is_err());
            assert!(a.archive_raw("same", bad, &original).is_err());
            assert!(a
                .read_raw(&RawRef {
                    digest: bad.into(),
                    ..source.clone()
                })
                .is_err());
        }
        assert!(a
            .read_raw(&RawRef {
                bytes: 7,
                ..source.clone()
            })
            .is_err());
        assert!(a
            .read_raw(&RawRef {
                tool: "other".into(),
                ..source.clone()
            })
            .is_err());
        let path = a.raw_path(&source).unwrap();
        let interrupted = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        std::fs::write(interrupted.path(), "partial").unwrap();
        assert_eq!(a.read_raw(&source).unwrap(), original);
        assert!(a
            .archive_raw("redacted", "bash", "password=never-persist")
            .is_err());
        for hidden in [
            r#"{"token":"private"}"#,
            r#"{"type":"thinking","text":"private"}"#,
        ] {
            assert!(a.archive_raw("redacted", "bash", hidden).is_err());
        }
        std::fs::write(path, vec![b'x'; original.len()]).unwrap();
        let tampered_read = a.read_raw(&source);
        assert!(tampered_read.is_err());
        drop(interrupted);
        a.delete_session_raw().unwrap();
        assert!(!a.raw_path(&source).unwrap().exists());
        let b = ToolResultStore::for_session(&root, "agent_main_a");
        assert_eq!(b.read_raw(&other).unwrap(), original);
    }

    #[test]
    fn raw_archive_roundtrip_denied_file_scope_and_pause() {
        use crate::builtin_tools::file_ops::{get_denied_paths, path_is_denied};
        use crate::sandbox::exec_approval::denial_ledger::{global, DenialReason};
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let session = format!("agent:main:{}", uuid::Uuid::new_v4());
        let root = Arc::new(ToolResultStore::new("global").unwrap());
        let handle = ToolResultStore::for_session(&root, &session);
        let source = handle.archive_raw("call", "bash", "controlled").unwrap();
        let path = handle.raw_path(&source).unwrap().canonicalize().unwrap();
        assert!(path_is_denied(&path, &get_denied_paths()));
        for intent in ["one", "two", "three"] {
            global().record_denial(&session, intent, DenialReason::UserRejected);
        }
        assert!(handle.read_raw(&source).is_err());
        global().record_approval(&session);
        assert_eq!(handle.read_raw(&source).unwrap(), "controlled");
    }

    #[tokio::test]
    async fn raw_archive_roundtrip_rejects_nested_secrets_and_thoughts_before_publication() {
        use crate::session::events::{ToolOutput, ToolResultSource, ToolSourceGap};
        use crate::tools::result_processing::{capture_scoped_source, with_result_source};
        let (_guard, store, _) = test_store("nested");
        let store = ToolResultStore::for_session(&Arc::new(store), "session");
        for value in [
            serde_json::json!({"content":"1\t{\"\\u0074oken\":\"private\"}\n"}),
            serde_json::json!({"content":" 8\t普通行🙂\n 9\t{\"reasoning_\\u0063ontent\" : \"hidden\"\n"}),
            serde_json::json!({"content":"1\t{\"\\u0074ype\":\"th\\u0069nking\",\"text\":\"hidden\"}\n"}),
            serde_json::json!({"content":"1\tbad \\q \"unterminated\n2\t{\"api_\\u006bey\":\"hidden\"}\n"}),
            serde_json::json!({"reasoning_content":"private"}),
            serde_json::json!({"parts":[{"thought":true, "text":"hidden"}]}),
            serde_json::json!({"content":r#"prefix {"content":"{\"token\":\"private\"}"} suffix"#}),
            serde_json::json!({"content":r#"{"\u0074oken":"private"}"#}),
            serde_json::json!({"content":r#"{"token":"private"}"#}),
            serde_json::json!({"content":[{"text": "1\t{\"access_token\":\"hidden\"}\n"}]}),
            serde_json::json!({"output": [ {"type":"redacted_thinking","data":"hidden"} ]}),
            serde_json::json!({"content":serde_json::json!({"content":r#"{"api_key":"opaque"}"#}).to_string()}),
        ] {
            assert!(store
                .archive_raw("call", "file_read", &value.to_string())
                .is_err());
            let (result, _) =
                with_result_source(Some(store.clone()), "session", "call", "file_read", async {
                    capture_scoped_source("call", "file_read", &value);
                    (
                        Ok(ToolOutput {
                            value: "safe preview".into(),
                            metadata: Default::default(),
                        }),
                        None,
                    )
                })
                .await;
            let metadata = result.unwrap().metadata;
            assert_eq!(
                metadata.source,
                Some(ToolResultSource::Gap(ToolSourceGap::Protected))
            );
            assert!(metadata.linked_sources.is_empty());
        }
        assert!(!store.raw_dir().unwrap().exists());
    }

    #[tokio::test]
    async fn raw_archive_roundtrip_rejects_numbered_multiline_fields_before_publication() {
        use crate::session::events::{ToolOutput, ToolResultSource, ToolSourceGap};
        use crate::tools::result_processing::with_result_source;
        let (_guard, store, _) = test_store("numbered-private");
        let store = ToolResultStore::for_session(&Arc::new(store), "session");
        let nested = serde_json::json!({"message":r#"{"\u0074oken":"private"}"#});
        for content in [
            "1\t{\"\\u0074oken\"\n2\t: \"private\"}\n".to_owned(),
            " 98\t{\"token\"\r\n 99\t :\r\n100\t \"private\"}\r\n".to_owned(),
            "51\t{\"\\u0074ype\"\n52\t:\n53\t\"th\\u0069nking\",\n54\t\"text\":\"hidden\"}\n"
                .to_owned(),
            "snippet:\n 7\t\"type\"\n 8\t:\n 9\t\"redacted_thinking\",\nend".to_owned(),
            " 25\t\"reasoning_\\u0063ontent\"\n 26\t\n 27\t: \"private\",".to_owned(),
            format!("41\t{{\"nested\":\n42\t{nested}}}\n"),
            serde_json::json!({"nested":" 1\t\"\\u0074oken\"\n 2\t:\n 3\t\"private\""}).to_string(),
            "40\t\"ordinary\"\n41\t: 12\n...\n91\t\"api_key\"\n92\t: \"private\"".to_owned(),
        ] {
            let value = serde_json::json!({"content":content});
            let (result, _) =
                with_result_source(Some(store.clone()), "session", "call", "file_read", async {
                    (
                        Ok(ToolOutput {
                            value: value.clone(),
                            metadata: Default::default(),
                        }),
                        None,
                    )
                })
                .await;
            let output = result.unwrap();
            assert_eq!(output.value, value);
            assert_eq!(
                output.metadata.source,
                Some(ToolResultSource::Gap(ToolSourceGap::Protected))
            );
            assert!(output.metadata.linked_sources.is_empty());
            assert!(!store.raw_dir().unwrap().exists());
        }
    }

    #[test]
    fn raw_archive_roundtrip_preserves_ordinary_numbered_unicode_and_malformed_text() {
        let (_guard, store, _) = test_store("numbered-public");
        let store = ToolResultStore::for_session(&Arc::new(store), "session");
        for content in [
            " 98\t{\"title\"\r\n 99\t:\r\n100\t\"中文🙂\"}\r\n",
            "snippet\n 8\t\"name\"\n 9\t:\n10\t\"\\u0074oken\",\nend",
            "7\tordinary text\n9\twith gaps\n10\t\tand tabs\r\n",
            " 1\t你好，世界🙂\n 2\t{\"\\u540d称\":\"张三\"}\n",
            " 1\t{\"label\":\"\\u0074oken\", \"type\":\"text\"}\n",
            " 1\tunfinished {\"ordinary\":\"\\u12Z\"\n 2\t\\\"partial",
        ] {
            for body in [
                content.to_owned(),
                serde_json::json!({"content":content}).to_string(),
            ] {
                let source = store.archive_raw("call", "file_read", &body).unwrap();
                assert_eq!(store.read_raw(&source).unwrap().as_bytes(), body.as_bytes());
            }
        }
    }

    #[test]
    fn raw_archive_roundtrip_rechecks_legacy_bodies_on_read() {
        let (_guard, store, _) = test_store("legacy-private");
        let store = ToolResultStore::for_session(&Arc::new(store), "session");
        for body in [
            r#"{"content":"1\t{\"\\u0074oken\"\n2\t: \"private\"}\n"}"#,
            " 8\t\"type\"\r\n 9\t:\r\n10\t\"thinking\"",
            r#"{"content":"{\"reasoning_content\":\"private\"}"}"#,
            r#"{"content":"1\t{\"\\u0074oken\":\"private\"}\n"}"#,
        ] {
            let legacy = store.write_raw("call", "file_read", body).unwrap();
            assert_eq!(
                store.read_raw(&legacy).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
    }

    #[tokio::test]
    async fn raw_archive_roundtrip_verifies_every_browser_step_and_preserves_outer_result() {
        use crate::builtin_tools::browser_tools::exec::{BrowserExecOutput, StepResult};
        use crate::session::events::{ToolOutput, ToolResultSource, ToolSourceGap};
        use crate::tools::result_processing::{capture_scoped_source, with_result_source};
        for fault in [
            "none",
            "missing",
            "unwitnessed",
            "tampered",
            "protected",
            "duplicate",
            "foreign",
            "wrong_step",
            "swapped",
            "wrong_call",
            "protected_outer",
        ] {
            let (_guard, store, _) = test_store("steps");
            let root = Arc::new(store);
            let store = ToolResultStore::for_session(&root, "session");
            let foreign = ToolResultStore::for_session(&root, "other");
            let mut original = serde_json::Value::Null;
            let (result, _) = with_result_source(
                Some(store.clone()),
                "session",
                "call",
                "browser_exec",
                async {
                    let tenth = store
                        .persist("call", "browser_exec-step-10", "tenth 树")
                        .unwrap();
                    let step = if fault == "wrong_step" {
                        "browser_exec-step-02"
                    } else {
                        "browser_exec-step-2"
                    };
                    let second = match fault {
                        "unwitnessed" => store.marker_for("call", step, 30),
                        "protected" => store
                            .persist("call", step, r#"{"reasoning_content":"private"}"#)
                            .unwrap(),
                        "wrong_call" => store.persist("other", step, "unrelated").unwrap(),
                        "foreign" => foreign.persist("call", step, "foreign").unwrap(),
                        _ => store.persist("call", step, "second 树").unwrap(),
                    };
                    match fault {
                        "missing" => std::fs::remove_file(store.blob_path("call", step)).unwrap(),
                        "tampered" => {
                            std::fs::write(store.blob_path("call", step), "altered").unwrap()
                        }
                        "duplicate" => {
                            store.persist("call", step, "second 树").unwrap();
                        }
                        _ => {}
                    }
                    let (second, tenth) = if fault == "swapped" {
                        (tenth, second)
                    } else {
                        (second, tenth)
                    };
                    let snapshot = |step, marker| StepResult {
                        step,
                        action: "snapshot".into(),
                        status: "ok",
                        output: Some(format!("preview\n{marker}")),
                        image_base64: None,
                        format: None,
                        effect_verification: None,
                        steps: vec![],
                    };
                    original = serde_json::to_value(BrowserExecOutput {
                        success: true,
                        total: 2,
                        completed: 2,
                        failed_at: None,
                        results: vec![snapshot(2, second), snapshot(10, tenth)],
                        message: None,
                    })
                    .unwrap();
                    if fault == "protected_outer" {
                        original["reasoning_content"] = "private".into();
                    }
                    capture_scoped_source("call", "browser_exec", &original);
                    (
                        Ok(ToolOutput {
                            value: "excerpt".into(),
                            metadata: Default::default(),
                        }),
                        None,
                    )
                },
            )
            .await;
            let metadata = result.unwrap().metadata;
            if fault != "none" {
                assert!(
                    matches!(metadata.source, Some(ToolResultSource::Gap(_))),
                    "{fault}"
                );
                if matches!(fault, "protected" | "protected_outer") {
                    assert_eq!(
                        metadata.source,
                        Some(ToolResultSource::Gap(ToolSourceGap::Protected))
                    );
                }
                assert!(metadata.linked_sources.is_empty(), "{fault}");
                assert!(!store.raw_dir().unwrap().exists(), "{fault}");
                continue;
            }
            let Some(ToolResultSource::Archived(source)) = metadata.source else {
                panic!("missing outer result")
            };
            store.purge_all_sync();
            assert_eq!(store.read_raw(&source).unwrap(), original.to_string());
            assert_eq!(metadata.linked_sources.len(), 2);
            for (reference, (step, body)) in metadata
                .linked_sources
                .iter()
                .zip([(2, "second 树"), (10, "tenth 树")])
            {
                assert_eq!(reference.call_id, source.call_id);
                assert_eq!(reference.tool, format!("browser_exec-step-{step}"));
                assert_eq!(store.read_raw(reference).unwrap(), body);
                assert!(foreign.read_raw(reference).is_err());
            }
        }
    }

    #[tokio::test]
    async fn raw_archive_roundtrip_only_trusts_blobs_written_by_this_invocation() {
        use crate::builtin_tools::{Extractor, WebFetchResult};
        use crate::session::events::{ToolOutput, ToolResultSource};
        use crate::tools::result_processing::{carry_result_capture, with_result_source};
        let (_guard, store, _) = test_store("preoffloaded");
        let store = ToolResultStore::for_session(&Arc::new(store), "session");
        let writer = store.clone();
        let (first, _) =
            with_result_source(Some(store.clone()), "session", "call", "web_fetch", async {
                let marker = tokio::spawn(carry_result_capture(async move {
                    writer
                        .persist("call", "web_fetch", "permitted page 原文")
                        .unwrap()
                }))
                .await
                .unwrap();
                (
                    Ok(ToolOutput {
                        value: serde_json::to_value(WebFetchResult {
                            url: "https://example.org".into(),
                            title: Some("测试".into()),
                            content: format!("preview\n{marker}"),
                            extractor: Extractor::Readability,
                        })
                        .unwrap(),
                        metadata: Default::default(),
                    }),
                    None,
                )
            })
            .await;
        let first = first.unwrap();
        let Some(ToolResultSource::Archived(source)) = &first.metadata.source else {
            panic!("missing page")
        };
        store.purge_all_sync();
        assert_eq!(store.read_raw(source).unwrap(), first.value.to_string());
        assert_eq!(first.metadata.linked_sources.len(), 1);
        assert_eq!(
            store.read_raw(&first.metadata.linked_sources[0]).unwrap(),
            "permitted page 原文"
        );
        let (stale, _) =
            with_result_source(Some(store.clone()), "session", "call", "web_fetch", async {
                (Ok(first.clone()), None)
            })
            .await;
        assert!(matches!(
            stale.unwrap().metadata.source,
            Some(ToolResultSource::Gap(_))
        ));
        let (changed, _) =
            with_result_source(Some(store.clone()), "session", "call", "web_fetch", async {
                store.persist("call", "web_fetch", "new page").unwrap();
                std::fs::write(store.blob_path("call", "web_fetch"), "other").unwrap();
                (Ok(first), None)
            })
            .await;
        assert!(matches!(
            changed.unwrap().metadata.source,
            Some(ToolResultSource::Gap(_))
        ));
    }

    #[tokio::test]
    async fn raw_archive_roundtrip_pre_admission_and_failed_receipt() {
        use crate::session::events::{ToolOutput, ToolResultSource};
        use crate::tools::result_processing::{capture_scoped_source, with_result_source};
        let (_guard, store, _) = test_store("receipts");
        let handle = ToolResultStore::for_session(&Arc::new(store), "session");
        let forged = handle.archive_raw("different", "bash", "forged").unwrap();
        let mut output: ToolOutput =
            serde_json::from_value(serde_json::json!({"value":"excerpt"})).unwrap();
        assert!(serde_json::to_value(&output).unwrap()["metadata"]
            .get("source")
            .is_none());
        assert!(serde_json::to_value(&output).unwrap()["metadata"]
            .get("linked_sources")
            .is_none());
        output.metadata.linked_sources.push(forged.clone());
        output.metadata.source = Some(ToolResultSource::Archived(forged));
        let original = serde_json::json!({"output":"原文🙂", "attachment":"asset-42"});
        let (result, _) =
            with_result_source(Some(handle.clone()), "session", "call", "bash", async {
                capture_scoped_source("call", "bash", &original);
                (Ok(output.clone()), None)
            })
            .await;
        let result = result.unwrap();
        assert_eq!(result.value, "excerpt");
        assert!(result.metadata.linked_sources.is_empty());
        let Some(ToolResultSource::Archived(source)) = result.metadata.source else {
            panic!("missing raw source")
        };
        assert_eq!(handle.read_raw(&source).unwrap(), original.to_string());
        let (direct, _) =
            with_result_source(Some(handle.clone()), "session", "direct", "bash", async {
                (Ok(output.clone()), None)
            })
            .await;
        let direct = direct.unwrap();
        assert!(direct.metadata.linked_sources.is_empty());
        let Some(ToolResultSource::Archived(direct)) = direct.metadata.source else {
            panic!("missing direct result")
        };
        assert_eq!(direct.call_id, "direct");
        assert_eq!(handle.read_raw(&direct).unwrap(), "excerpt");
        let (replaced, _) =
            with_result_source(Some(handle.clone()), "session", "private", "bash", async {
                capture_scoped_source("private", "bash", &original);
                crate::tools::result_processing::discard_replaced_source();
                (Ok(output.clone()), None)
            })
            .await;
        assert!(matches!(
            replaced.unwrap().metadata.source,
            Some(ToolResultSource::Gap(
                crate::session::events::ToolSourceGap::Protected
            ))
        ));
        let (unbound, _) =
            with_result_source(Some(handle.clone()), "other", "other", "bash", async {
                (Ok(output.clone()), None)
            })
            .await;
        assert!(matches!(
            unbound.unwrap().metadata.source,
            Some(ToolResultSource::Gap(
                crate::session::events::ToolSourceGap::Unbound
            ))
        ));
        assert_eq!(
            std::fs::read_dir(handle.raw_dir().unwrap())
                .unwrap()
                .count(),
            3
        );
        handle.delete_session_raw().unwrap();
        std::fs::write(handle.raw_dir().unwrap(), "blocked").unwrap();
        let mut effect_calls = 0;
        let (receipt, _) = with_result_source(Some(handle), "session", "failure", "bash", async {
            effect_calls += 1;
            capture_scoped_source("failure", "bash", &original);
            (Ok(output), None)
        })
        .await;
        let receipt = receipt.unwrap();
        assert_eq!(effect_calls, 1);
        assert_eq!(receipt.value, "excerpt");
        assert!(receipt.metadata.linked_sources.is_empty());
        assert!(matches!(
            receipt.metadata.source,
            Some(ToolResultSource::Gap(_))
        ));
    }

    /// Drive an async front door to completion on a REAL Tokio runtime.
    ///
    /// [`ToolResultStore::purge_all`] hands its blocking I/O to
    /// `tokio::task::spawn_blocking`, which panics outside a runtime —
    /// and `futures::executor::block_on` is not one. These tests used it
    /// (correct while `purge_all` was a sync body in an async wrapper) and
    /// began panicking with "there is no reactor running" the moment the
    /// offload landed.
    ///
    /// A runtime rather than a call to `purge_all_sync`: production reaches
    /// this through the async door (`scoped::dispatch`, `sandbox::workspace`),
    /// so that is the door the test should knock on. `spawn_blocking` is served
    /// by the blocking pool, which a current-thread runtime has too.
    fn block_on(fut: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test tokio runtime")
            .block_on(fut);
    }

    /// Two session-scoped handles over one shared store — the production shape
    /// (boot installs one store; each run narrows it with `for_session`).
    fn shared_pair(name: &str) -> (Arc<ToolResultStore>, Arc<ToolResultStore>, PathBuf) {
        let (_scratch, root, base) = test_store(name);
        let root = Arc::new(root);
        let a = ToolResultStore::for_session(&root, "agent:main:sess-a");
        let b = ToolResultStore::for_session(&root, "agent:main:sess-b");
        (a, b, base)
    }

    #[test]
    fn small_result_not_persisted() {
        let (_scratch, store, _base) = test_store("small_result_not_persisted");
        // threshold = 10_000 tokens; short content is well under
        let result = store.persist_if_large("call_1", "read_file", "hello world", 10_000);
        assert!(result.is_none(), "short content should not be persisted");
    }

    #[test]
    fn large_result_persisted_and_recoverable() {
        let (_scratch, store, base) = test_store("large_result_persisted");
        // Generate content that is definitely > 1 token (threshold = 1)
        let content = "a".repeat(1000);
        let result = store.persist_if_large("call_abc", "bash", &content, 1);
        assert!(result.is_some(), "large content should be persisted");
        let marker = result.unwrap();
        assert!(
            marker.starts_with(PERSISTED_REF_PREFIX),
            "marker must start with prefix: {marker}"
        );
        // Verify a .txt file was created and its content matches
        let files: Vec<_> = std::fs::read_dir(&base)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(files.len(), 1, "exactly one file should be written");
        let written = std::fs::read_to_string(files[0].path()).unwrap();
        assert_eq!(written, content, "written content must match original");
    }

    #[test]
    fn cleanup_removes_directory() {
        let (_scratch, base) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&base).unwrap();
        let store = ToolResultStore::with_dir_for_tests(base.clone());
        assert!(base.exists());
        store.cleanup();
        assert!(!base.exists(), "cleanup should remove the base directory");
    }

    #[test]
    fn cleanup_on_session_scoped_handle_keeps_the_shared_base_directory() {
        let (_scratch, base) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&base).unwrap();
        let root = Arc::new(ToolResultStore::with_dir_for_tests(base.clone()));
        let scoped = ToolResultStore::for_session(&root, "agent:main:sess-x");
        let other = ToolResultStore::for_session(&root, "agent:main:sess-y");
        let own_blob = marker_path(
            &scoped
                .persist_if_large("own-call", "bash", &"x".repeat(1000), 1)
                .expect("persist own result"),
        );
        let other_blob = marker_path(
            &other
                .persist_if_large("other-call", "bash", &"y".repeat(1000), 1)
                .expect("persist other result"),
        );
        scoped.cleanup();
        assert!(
            !own_blob.exists(),
            "cleanup must purge this session's blobs"
        );
        assert_eq!(
            std::fs::read_to_string(other_blob).unwrap(),
            "y".repeat(1000)
        );
        // A session-scoped handle shares the base directory with every other
        // live session, so `cleanup()` must NOT remove it — it purges this
        // session's blobs instead of the shared tree.
        assert!(
            base.exists(),
            "a session-scoped cleanup must not remove the shared base directory"
        );
    }

    #[test]
    fn extract_persisted_ref_finds_marker() {
        let text =
            "some output\n[Full output persisted: /tmp/foo.txt (1234 tokens, bash)]\nmore text";
        let found = extract_persisted_ref(text);
        assert!(found.is_some(), "should find marker line");
        assert!(found.unwrap().contains("Full output persisted"));
    }

    /// The marker is not always at byte 0 (Layer-2 may prepend an error
    /// digest), and the path may legitimately contain `" ("` — a Windows
    /// `Program Files (x86)` install is the everyday case. Splitting on the
    /// FIRST `" ("` truncated such a path and pointed the reader at a file
    /// that does not exist, which reads downstream as "the blob expired".
    #[test]
    fn extract_persisted_path_takes_the_whole_path_including_parens() {
        let text = "digest line\n[Full output persisted: C:\\Program Files (x86)\\a b.txt (9 tokens, grep)]";
        assert_eq!(
            extract_persisted_path(text),
            Some("C:\\Program Files (x86)\\a b.txt")
        );
        assert_eq!(extract_persisted_path("no marker at all"), None);
    }

    /// The binding `blob_belongs_to_call` asserts, taken off a REAL persist
    /// rather than restated: if `persist_if_large`'s file-name shape ever
    /// changes, this goes red instead of every legitimate blob quietly reading
    /// as expired.
    #[test]
    fn persisted_blob_name_matches_its_call() {
        let (_scratch, store, _base) = test_store("blob_name_matches_call");
        let marker = store
            .persist_if_large("call/with:odd chars", "grep", &"q".repeat(2000), 1)
            .expect("persisted");
        let blob = marker_path(&marker);
        assert!(blob_belongs_to_call(&blob, "call/with:odd chars"));
        assert!(
            !blob_belongs_to_call(&blob, "some-other-call"),
            "a blob written for one call must not read back as another's"
        );
    }

    /// `read_call_blob` is the read-back half of `persist_if_large`, and the
    /// path it is handed comes out of a log. Every answer, because the refusals
    /// are DIFFERENT branches and a missing file exercises only one of them
    /// (判据 §8: "we could not read it" never becomes "here are bytes").
    ///
    /// The out-of-root decoy is named `call_r_bash.txt` on purpose — the name
    /// this call's own blob has — so it clears the ownership gate and the
    /// CONTAINMENT gate is provably what refuses it. A differently-named decoy
    /// would be refused a step later and this would pass without exercising the
    /// check it is named for.
    #[test]
    fn read_call_blob_reads_inside_the_root_and_refuses_everything_else() {
        let (_scratch, store, base) = test_store("read_blob_containment");
        let marker = store
            .persist_if_large("call_r", "bash", &"z".repeat(2000), 1)
            .expect("persisted");
        let blob = marker_path(&marker);

        assert_eq!(
            store
                .read_call_blob(&blob, "call_r")
                .expect("blob reads back"),
            "z".repeat(2000)
        );

        // Right file, wrong call — the gate root containment cannot supply,
        // because every session's blobs share one root.
        let err = store
            .read_call_blob(&blob, "some-other-call")
            .expect_err("another call's blob must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("different tool call"), "{err}");

        let missing = base.join("call_r_bash.txt.gone");
        assert!(
            store.read_call_blob(&missing, "call_r").is_err(),
            "a path that does not exist must be an Err, not empty content"
        );

        // A real, readable file OUTSIDE the root — the branch a missing path
        // cannot reach, and the one that matters: the caller must not be able
        // to turn a log line into an arbitrary file read.
        let (_outside_guard, outside_root) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&outside_root).unwrap();
        let outside = outside_root.join("call_r_bash.txt");
        std::fs::write(&outside, "OUTSIDE-THE-ROOT").unwrap();
        let err = store
            .read_call_blob(&outside, "call_r")
            .expect_err("a path outside the root must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("outside"), "{err}");

        // ...and so must a traversal that only *resolves* outside it, which is
        // why both sides are canonicalized before the prefix test. Both scratch
        // trees come from `tempfile::tempdir()` in this same process, so they
        // share a temp root two levels above `base`.
        let temp_root = base
            .parent()
            .and_then(Path::parent)
            .expect("scratch base sits two levels under the temp root");
        let relative = outside
            .strip_prefix(temp_root)
            .expect("both scratch trees share the temp root");
        let traversal = base.join("..").join("..").join(relative);
        let err = store
            .read_call_blob(&traversal, "call_r")
            .expect_err("a traversal resolving outside the root must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    /// The reason both gates live in one function: they must bind the same
    /// file. A symlink whose NAME matches this call, pointing at another
    /// call's blob, passes a name check on the raw path — so the name check has
    /// to run on the path `canonicalize()` resolved to, which is what
    /// `read_call_blob` does.
    ///
    /// # Why this is `ignore`d on Windows rather than only probed
    ///
    /// Symlink creation needs `SeCreateSymbolicLinkPrivilege` — elevation, or
    /// Developer Mode — and this host has neither (measured: "Administrator
    /// privilege required for this operation"). The runtime probe below is
    /// honest but **invisible**: libtest captures stderr and prints it only for
    /// failing tests, and nothing in this repo's `justfile` passes
    /// `--nocapture` to the `alephcore` suite. So on such a host the assertion
    /// would silently never run while the summary said `ok`.
    ///
    /// `cfg_attr(windows, ignore)` puts it in the summary as `1 ignored`
    /// instead. A test that cannot fail and cannot be seen not running is worse
    /// than either. Deliberately NOT a bare `#[ignore]`: that would also
    /// disable it on Linux and macOS, which are where it is the actual
    /// evidence. The probe stays as belt and braces for a Windows runner that
    /// DOES have the privilege and runs with `--ignored`.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "needs SeCreateSymbolicLinkPrivilege / Developer Mode"
    )]
    fn a_symlink_is_judged_by_what_it_resolves_to() {
        let (_scratch, store, base) = test_store("read_blob_symlink");
        let victim = base.join("toolu_v_bash.txt");
        std::fs::write(&victim, "VICTIM-BYTES").unwrap();
        let link = base.join("c-mine_grep.txt");

        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&victim, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&victim, &link);

        if let Err(e) = made {
            eprintln!(
                "SKIPPED a_symlink_is_judged_by_what_it_resolves_to: this host \
                 cannot create a symlink ({e}). The branch is unproven here."
            );
            return;
        }

        let err = store
            .read_call_blob(&link, "c-mine")
            .expect_err("the resolved name is the victim's, so this must refuse");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("different tool call"), "{err}");
    }

    /// The residue canonicalization CANNOT close, pinned so nobody reads the
    /// symlink test above as proof that a name check is a membership proof.
    ///
    /// A hardlink has no target to resolve — both names are equal directory
    /// entries for one inode — so `canonicalize()` hands back the name it was
    /// given. Measured, not reasoned: on Windows the canonical path of a
    /// hardlink keeps the linking name and reads the linked content, and
    /// POSIX `realpath` behaves the same way.
    ///
    /// It is not an escalation: creating the link needs write access inside the
    /// store root, which already implies being able to read the victim file
    /// directly. If a future change DOES close this, delete the test and the
    /// paragraph in [`ToolResultStore::read_call_blob`] together.
    #[test]
    fn a_hardlink_is_not_closed_by_canonicalization() {
        let (_scratch, store, base) = test_store("read_blob_hardlink");
        let victim = base.join("toolu_v_bash.txt");
        std::fs::write(&victim, "VICTIM-BYTES").unwrap();
        let link = base.join("c-mine_grep.txt");
        if let Err(e) = std::fs::hard_link(&victim, &link) {
            eprintln!(
                "SKIPPED a_hardlink_is_not_closed_by_canonicalization: this host \
                 cannot create a hardlink ({e})."
            );
            return;
        }
        assert_eq!(
            store.read_call_blob(&link, "c-mine").ok().as_deref(),
            Some("VICTIM-BYTES"),
            "if this now refuses, the gap is closed — update read_call_blob's doc"
        );
    }

    #[test]
    fn extract_persisted_ref_returns_none_when_absent() {
        let text = "no marker here\njust regular output";
        let found = extract_persisted_ref(text);
        assert!(found.is_none(), "should return None when no marker present");
    }

    #[test]
    fn purge_all_removes_blobs_and_clears_index() {
        let (_scratch, store, base) = test_store("purge_all_removes_blobs");
        // Clean any residue from a prior run so the count assertions are exact.
        if let Ok(entries) = std::fs::read_dir(&base) {
            for e in entries.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let content = "secret-token-abcdef ".repeat(200);
        // Offload a large result (writes a `.txt` blob) and index it (so
        // ctx_search could later mine it — the reference-bypass vector).
        assert!(store
            .persist_if_large("call_x", "bash", &content, 1)
            .is_some());
        let _ = store.index_output("call_x", "bash", &content);
        assert!(store.indexed_sections() > 0, "content should be indexed");

        let txt_count = |base: &std::path::Path| {
            std::fs::read_dir(base)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("txt"))
                .count()
        };
        assert_eq!(
            txt_count(&base),
            1,
            "one offloaded blob present before purge"
        );

        block_on(store.purge_all());

        assert_eq!(
            txt_count(&base),
            0,
            "offloaded blobs must be gone after purge"
        );
        assert_eq!(
            store.indexed_sections(),
            0,
            "index must be empty after purge"
        );
        assert!(
            store.search("secret-token-abcdef", 5).is_empty(),
            "ctx_search must find nothing after purge"
        );
    }

    /// The twin of [`block_on`]: that helper knocks on the production door
    /// (runtime present, `spawn_blocking` serves the purge), this one proves
    /// the other branch. Deliberately behavioural rather than a source-level
    /// scan for `spawn_blocking` — the property is "the purge happens", and a
    /// text rule would only pin today's spelling of it.
    ///
    /// The future is driven by hand because there is nothing else to drive it
    /// with: the crate has no second async runtime by policy, so "no runtime
    /// in scope" cannot be staged by borrowing another executor. A no-op waker
    /// suffices — a correct `purge_all` never parks on this path, and if it
    /// starts to, `Pending` is the failure, not a hang.
    #[test]
    fn purge_all_still_purges_with_no_runtime_in_scope() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let (_scratch, store, base) = test_store("purge_all_no_runtime");
        if let Ok(entries) = std::fs::read_dir(&base) {
            for e in entries.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let content = "secret-token-nort ".repeat(200);
        assert!(store
            .persist_if_large("call_nort", "bash", &content, 1)
            .is_some());
        let _ = store.index_output("call_nort", "bash", &content);
        assert!(store.indexed_sections() > 0, "content should be indexed");

        // No `#[tokio::test]`, no runtime builder: an unconditional
        // `spawn_blocking` panics with "there is no reactor running" right here.
        let mut fut = std::pin::pin!(store.purge_all());
        assert_eq!(
            fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(()),
            "purge_all parked with no runtime available to wake it"
        );

        let txt_left = std::fs::read_dir(&base)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("txt"))
            .count();
        assert_eq!(txt_left, 0, "offloaded blobs must be gone after purge");
        assert_eq!(
            store.indexed_sections(),
            0,
            "index must be empty after purge"
        );
    }

    // -------------------------------------------------------------------
    // Session scoping (INV-ISO) — B2
    // -------------------------------------------------------------------

    #[test]
    fn ctx_search_cannot_reach_another_sessions_offloaded_output() {
        // Panel multi-session is the norm: two runs share the one store boot
        // installed. Session A's `ctx_search` must not surface B's tool output.
        let (a, b, _base) = shared_pair("scope_search_isolation");
        let a_text = format!("{}{}", "alpha ".repeat(50), "secretalpha ".repeat(200));
        let b_text = format!("{}{}", "beta ".repeat(50), "secretbeta ".repeat(200));

        assert!(a.persist_if_large("call_a", "bash", &a_text, 1).is_some());
        let _ = a.index_output("call_a", "bash", &a_text);
        assert!(b.persist_if_large("call_b", "bash", &b_text, 1).is_some());
        let _ = b.index_output("call_b", "bash", &b_text);

        assert!(
            a.search("secretbeta", 5).is_empty(),
            "session A must not retrieve session B's offloaded output"
        );
        assert!(
            b.search("secretalpha", 5).is_empty(),
            "session B must not retrieve session A's offloaded output"
        );
        // ...and each still finds its own (the scope must not break retrieval).
        assert!(!a.search("secretalpha", 5).is_empty());
        assert!(!b.search("secretbeta", 5).is_empty());
    }

    #[test]
    fn purge_all_in_one_session_leaves_other_sessions_intact() {
        // The denial circuit-breaker fires `purge_all` after 3 refusals in ONE
        // session. It used to wipe every concurrent session's blobs and index,
        // leaving their `[Full output persisted: …]` markers dangling.
        let (a, b, _base) = shared_pair("scope_purge_isolation");
        let a_text = "alpha payload ".repeat(300);
        let b_text = "beta payload ".repeat(300);

        let a_marker = a.persist_if_large("call_a", "bash", &a_text, 1).unwrap();
        let _ = a.index_output("call_a", "bash", &a_text);
        let b_marker = b.persist_if_large("call_b", "bash", &b_text, 1).unwrap();
        let _ = b.index_output("call_b", "bash", &b_text);
        let b_blob = marker_path(&b_marker);
        assert!(b_blob.exists());
        assert!(marker_path(&a_marker).exists());

        block_on(a.purge_all());

        assert!(
            !marker_path(&a_marker).exists(),
            "the purging session's own blob must be gone"
        );
        assert_eq!(a.indexed_sections(), 0, "A's index rows must be gone");
        assert!(
            b_blob.exists(),
            "a bystander session's blob must survive another session's purge"
        );
        assert!(b.indexed_sections() > 0, "B's index rows must survive");
        assert!(
            !b.search("beta payload", 5).is_empty(),
            "B's ctx_search must still work after A's purge"
        );
    }

    /// The blob path inside a marker, through the one production parse — these
    /// tests used to re-implement it, which is how a helper drifts away from
    /// the thing it is supposed to be checking.
    fn marker_path(marker: &str) -> PathBuf {
        PathBuf::from(extract_persisted_path(marker).expect("marker carries a path"))
    }

    // -------------------------------------------------------------------
    // TTL sweeper
    // -------------------------------------------------------------------

    use std::time::Duration;

    fn sweeper_root(_name: &str) -> (tempfile::TempDir, PathBuf) {
        let (scratch, base) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&base).unwrap();
        (scratch, base)
    }

    /// Set mtime backwards by `secs` via `filetime` so the dir looks stale.
    /// We use the `filetime` crate which is already a transitive dep; if
    /// not available, fall back to creating the dir and immediately
    /// claiming it's old enough by passing `cutoff = Duration::ZERO`.
    fn touch_old(path: &Path, secs: u64) {
        let when = SystemTime::now() - Duration::from_secs(secs);
        let ft = filetime::FileTime::from_system_time(when);
        // Set mtime on the dir and every file inside it.
        let _ = filetime::set_file_mtime(path, ft);
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let _ = filetime::set_file_mtime(entry.path(), ft);
            }
        }
    }

    #[test]
    fn sweep_removes_stale_dir() {
        let (_scratch, root) = sweeper_root("removes_stale_dir");
        let stale = root.join("session_old");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("call_1_bash.txt"), "old data").unwrap();
        // 14 days old, retention 7 days → stale.
        touch_old(&stale, 14 * 24 * 60 * 60);

        let removed = sweep_stale_tool_result_dirs(&root, DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 1, "should remove the one stale dir");
        assert!(!stale.exists(), "stale dir should be gone");
    }

    #[test]
    fn sweep_preserves_fresh_dir() {
        let (_scratch, root) = sweeper_root("preserves_fresh_dir");
        let fresh = root.join("session_live");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("call_1_bash.txt"), "fresh data").unwrap();

        let removed = sweep_stale_tool_result_dirs(&root, DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 0, "fresh dir must not be touched");
        assert!(fresh.exists(), "fresh dir should survive sweep");
    }

    #[test]
    fn sweep_removes_empty_dir() {
        let (_scratch, root) = sweeper_root("removes_empty_dir");
        let empty = root.join("session_empty");
        std::fs::create_dir_all(&empty).unwrap();
        // No files inside — empty session dir is always stale.
        let removed = sweep_stale_tool_result_dirs(&root, DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 1);
        assert!(!empty.exists());
    }

    #[test]
    fn sweep_ignores_stray_files_at_root() {
        // We never delete root-level files — only sub-directories — so a
        // user-placed README at the root survives an aggressive cutoff.
        let (_scratch, root) = sweeper_root("ignores_stray_files");
        let stray = root.join("README.txt");
        std::fs::write(&stray, "do not delete").unwrap();

        let removed = sweep_stale_tool_result_dirs(&root, Duration::ZERO);
        assert_eq!(removed, 0);
        assert!(stray.exists(), "stray top-level file must survive sweep");
    }

    #[test]
    fn sweep_on_missing_root_is_noop() {
        let missing = std::env::temp_dir()
            .join("aleph_test_tool_result_sweeper")
            .join("definitely_missing_xyz");
        let _ = std::fs::remove_dir_all(&missing);
        assert!(!missing.exists());
        let removed = sweep_stale_tool_result_dirs(&missing, DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 0);
    }

    #[test]
    fn sweep_at_store_root_removes_stale_sessions_but_keeps_root_and_index() {
        // The sweeper used to root at the *parent* of the blob root, so its
        // only entry was the live root itself: once every file under it aged
        // past the TTL, `remove_dir_all` deleted the root INCLUDING index.db
        // out from under the open index connection. Rooted correctly, an
        // all-stale sweep removes the per-session dirs and nothing else.
        let (_scratch, root_store, base) = test_store("sweep_correct_root");
        let root = Arc::new(root_store);
        let a = ToolResultStore::for_session(&root, "agent:main:sess-a");
        let text = "stale payload ".repeat(200);
        assert!(a.persist_if_large("call_a", "bash", &text, 1).is_some());
        let _ = a.index_output("call_a", "bash", &text);

        let sess_dir = base.join(cache_directory_name("agent:main:sess-a"));
        assert!(sess_dir.exists());
        // 14 days old, retention 7 days → stale.
        touch_old(&sess_dir, 14 * 24 * 60 * 60);

        let removed = root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 1, "the stale session dir should be removed");
        assert!(!sess_dir.exists());
        assert!(
            base.exists(),
            "the live blob root must survive an all-stale sweep"
        );
        assert!(
            base.join(INDEX_DB_NAME).exists(),
            "index.db must survive the sweep"
        );
        // The index connection is still usable after the sweep.
        let fresh = ToolResultStore::for_session(&root, "agent:main:sess-fresh");
        let fresh_text = "freshterm payload ".repeat(200);
        let _ = fresh.index_output("call_f", "bash", &fresh_text);
        assert!(
            !fresh.search("freshterm", 5).is_empty(),
            "store must remain functional after the sweep"
        );
    }

    #[test]
    fn sweep_clears_index_rows_of_removed_sessions_only() {
        // Index rows used to be keyed forever: sweeping a session's blobs left
        // its rows behind, so ctx_search returned hits whose backing blobs
        // were gone and the index grew without bound.
        let (_scratch, root_store, base) = test_store("sweep_index_gc");
        let root = Arc::new(root_store);
        let a = ToolResultStore::for_session(&root, "agent:main:sess-a");
        let b = ToolResultStore::for_session(&root, "agent:main:sess-b");
        let a_text = "alphaonly payload ".repeat(200);
        let b_text = "betaonly payload ".repeat(200);
        assert!(a.persist_if_large("call_a", "bash", &a_text, 1).is_some());
        let _ = a.index_output("call_a", "bash", &a_text);
        assert!(b.persist_if_large("call_b", "bash", &b_text, 1).is_some());
        let _ = b.index_output("call_b", "bash", &b_text);
        assert!(a.indexed_sections() > 0);

        // Only A's dir goes stale; B stays fresh.
        touch_old(
            &base.join(cache_directory_name("agent:main:sess-a")),
            14 * 24 * 60 * 60,
        );

        let removed = root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION);
        assert_eq!(removed, 1);
        assert_eq!(
            a.indexed_sections(),
            0,
            "the removed session's index rows must be GC'd with its blobs"
        );
        assert!(
            a.search("alphaonly", 5).is_empty(),
            "ctx_search must not surface hits whose backing blobs are gone"
        );
        assert!(
            b.indexed_sections() > 0,
            "a live session's rows must survive"
        );
        assert!(!b.search("betaonly", 5).is_empty());
    }

    // -------------------------------------------------------------------
    // Epoch-aware retrieval (session split) + hit source labeling
    // -------------------------------------------------------------------

    #[test]
    fn raw_view_cache_expires_legacy_and_fileless_sources_across_reopen() {
        let (_scratch, store, base) = test_store("raw_view_cache_expiry");
        let root = Arc::new(store);
        let left = "agent:a:cron:b_cron_c";
        let right = "agent:a_cron_b:cron:c";
        let a = ToolResultStore::for_session(&root, left);
        let b = ToolResultStore::for_session(&root, right);
        let old = base.join(sanitize_for_filename(left));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("same_bash.txt"), "legacyquartz").unwrap();
        let source = source_label("bash", "same");
        let check = |handle: &ToolResultStore, word: &str, present: bool| {
            assert_eq!(!handle.search(word, 3).is_empty(), present);
            assert_eq!(
                !handle.search_source(&source, word, 3).unwrap().is_empty(),
                present
            );
        };
        // The pre-metadata schema can contain a matching name with an unrelated body.
        b.persist("same", "bash", "currentquartz").unwrap();
        {
            let old_index = ContentIndex::open(&base.join(INDEX_DB_NAME)).unwrap();
            old_index
                .index_text(right, &source, "bash", "stalequartz")
                .unwrap();
            old_index
                .index_text(left, &source, "bash", "legacyquartz")
                .unwrap();
        }
        check(&b, "stalequartz", false);
        check(&a, "legacyquartz", false);
        a.index_output("same", "bash", "legacyquartz").unwrap();
        assert!(!a.blob_dir().exists());
        check(&a, "legacyquartz", true);
        b.index_output("same", "bash", "currentquartz").unwrap();
        check(&b, "currentquartz", true);
        b.index_output("other", "bash", "unbackedquartz").unwrap();
        assert!(!b.search("unbackedquartz", 3).is_empty());
        touch_old(&old, 14 * 24 * 60 * 60);
        assert_eq!(root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION), 1);
        assert!(!old.exists());
        assert!(b.search("unbackedquartz", 3).is_empty());
        check(&a, "legacyquartz", false);
        check(&b, "currentquartz", true);
        a.index_output("same", "bash", "transientquartz").unwrap();
        check(&a, "transientquartz", true);
        // Reopen the durable DB without triggering StoreInner's teardown cleanup.
        drop(root.inner.index.lock().unwrap().take());
        check(&a, "transientquartz", false);
        check(&b, "currentquartz", true);
        b.persist("same", "bash", "changedquartz").unwrap();
        assert_eq!(root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION), 0);
        check(&b, "currentquartz", false);
        b.index_output("same", "bash", "changedquartz").unwrap();
        drop(root.inner.index.lock().unwrap().take());
        check(&b, "changedquartz", true);
        assert_eq!(b.indexed_sections(), 1);
        // Failure between removing old chunks and inserting the new binding
        // must leave the previous chunks and their binding in sync.
        let db = rusqlite::Connection::open(base.join(INDEX_DB_NAME)).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_replace BEFORE INSERT ON tool_cache_sources_v1
            BEGIN SELECT RAISE(ABORT,'injected replacement failure'); END;",
        )
        .unwrap();
        assert!(b.index_output("same", "bash", "discardedquartz").is_none());
        db.execute_batch("DROP TRIGGER fail_replace").unwrap();
        drop(root.inner.index.lock().unwrap().take());
        check(&b, "changedquartz", true);
        check(&b, "discardedquartz", false);
        b.invalidate_session_cache(&[], &HashSet::new()).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM tool_cache_sources_v1", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
    }

    #[test]
    fn raw_view_cache_retries_failed_gc_without_new_directory_removal() {
        let (_scratch, store, base) = test_store("raw_view_cache_retry");
        let root = Arc::new(store);
        let a = ToolResultStore::for_session(&root, "agent:a:main");
        a.persist("one", "bash", "expiredquartz").unwrap();
        a.index_output("one", "bash", "expiredquartz").unwrap();
        touch_old(&a.blob_dir(), 14 * 24 * 60 * 60);
        let db = rusqlite::Connection::open(base.join(INDEX_DB_NAME)).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_gc BEFORE DELETE ON tool_cache_sources_v1
            BEGIN SELECT RAISE(ABORT,'injected GC failure'); END;",
        )
        .unwrap();
        assert_eq!(root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION), 1);
        assert!(a.search("expiredquartz", 3).is_empty());
        assert!(a
            .search_source(&source_label("bash", "one"), "expiredquartz", 3)
            .is_none());
        assert_eq!(
            db.query_row("SELECT count(*) FROM chunks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        db.execute_batch("DROP TRIGGER fail_gc").unwrap();
        assert_eq!(root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION), 0);
        assert_eq!(a.indexed_sections(), 0);
        assert!(a
            .search_source(&source_label("bash", "one"), "expiredquartz", 3)
            .unwrap()
            .is_empty());
        for table in ["chunks", "chunks_tri", "tool_cache_sources_v1"] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn raw_view_cache_isolates_colliding_keys_and_unowned_legacy_directories() {
        let (_scratch, root, base) = test_store("raw_view_cache");
        let root = Arc::new(root);
        let left = "agent:a:cron:b_cron_c";
        let right = "agent:a_cron_b:cron:c";
        assert_eq!(sanitize_for_filename(left), sanitize_for_filename(right));
        let legacy = base.join(sanitize_for_filename(left));
        std::fs::create_dir_all(&legacy).unwrap();
        let old = legacy.join("same_bash.txt");
        std::fs::write(&old, "unowned").unwrap();
        let a = ToolResultStore::for_session(&root, left);
        let b = ToolResultStore::for_session(&root, right);
        for handle in [&a, &b] {
            assert!(handle.read_call_blob(&old, "same").is_err());
        }
        a.persist("same", "bash", "left").unwrap();
        b.persist("same", "bash", "right").unwrap();
        let a_path = a.blob_path("same", "bash");
        let b_path = b.blob_path("same", "bash");
        assert_ne!(a_path, b_path);
        assert!(a.read_call_blob(&b_path, "same").is_err());
        a.invalidate_session_cache(&[], &HashSet::new()).unwrap();
        assert!(!a_path.exists());
        assert_eq!(b.read_call_blob(&b_path, "same").unwrap(), "right");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "unowned");
        b.index_output("same", "bash", "right").unwrap();
        touch_old(&legacy, 14 * 24 * 60 * 60);
        let _ = root.sweep_stale(DEFAULT_TOOL_RESULT_RETENTION);
        assert!(!old.exists());
        assert!(!b.search("right", 5).is_empty());
        assert_eq!(b.read_call_blob(&b_path, "same").unwrap(), "right");
        let key = crate::routing::session_key::SessionKey::main("cache");
        let parent = ToolResultStore::for_session(&root, key.to_key_string());
        let child = ToolResultStore::for_session(&root, key.with_epoch(1).to_key_string());
        parent.persist("same", "bash", "parent").unwrap();
        child.persist("same", "bash", "child").unwrap();
        let parent_path = parent.blob_path("same", "bash");
        assert_eq!(
            child.read_call_blob(&parent_path, "same").unwrap(),
            "parent"
        );
        child
            .invalidate_session_cache(&[], &HashSet::new())
            .unwrap();
        assert!(!child.blob_path("same", "bash").exists());
        assert_eq!(
            parent.read_call_blob(&parent_path, "same").unwrap(),
            "parent"
        );
        child.purge_all_sync();
        assert!(!parent_path.exists());
    }

    #[test]
    fn child_epoch_search_finds_parent_epoch_rows() {
        // A compaction-driven session split moves the run to epoch+1 but seeds
        // the child with the parent's `[Full output persisted: …]` markers
        // verbatim. The child's read scope must therefore cover earlier epochs
        // of the same base key, or ctx_search finds nothing for exactly the
        // content the inherited markers advertise.
        let (_scratch, root, _base) = test_store("epoch_aware_search");
        let root = Arc::new(root);
        let parent_key = crate::routing::session_key::SessionKey::Main {
            agent_id: "agent-a".to_string(),
            main_key: "main".to_string(),
            epoch: 0,
        };
        let child_key = parent_key.with_next_epoch();
        let parent = ToolResultStore::for_session(&root, parent_key.to_key_string());
        let child = ToolResultStore::for_session(&root, child_key.to_key_string());

        let text = "epochblob payload ".repeat(200);
        assert!(parent
            .persist_if_large("call_p", "bash", &text, 1)
            .is_some());
        let _ = parent.index_output("call_p", "bash", &text);

        assert!(
            !child.search("epochblob", 5).is_empty(),
            "child epoch must retrieve rows indexed under the parent epoch"
        );
        assert!(
            child.indexed_sections() > 0,
            "inherited rows must count as indexed for the child"
        );
        // A different base key still sees nothing (INV-ISO across agents).
        let other = ToolResultStore::for_session(&root, "agent:other:main:s1");
        assert!(other.search("epochblob", 5).is_empty());
    }

    #[test]
    fn purge_all_from_child_epoch_wipes_parent_epoch_content() {
        // Anti-reference-bypass: after the denial breaker trips in a child epoch
        // (post-compaction split), the parent epoch's offloaded blobs AND index
        // rows — which the child can read via the widened scope — must ALSO be
        // purged, or a paused session can still mine pre-split content.
        let (_scratch, root, _base) = test_store("epoch_aware_purge");
        let root = Arc::new(root);
        let parent_key = crate::routing::session_key::SessionKey::Main {
            agent_id: "agent-a".to_string(),
            main_key: "main".to_string(),
            epoch: 0,
        };
        let child_key = parent_key.with_next_epoch();
        let parent = ToolResultStore::for_session(&root, parent_key.to_key_string());
        let child = ToolResultStore::for_session(&root, child_key.to_key_string());

        let text = "epochsecret payload ".repeat(200);
        let marker = parent
            .persist_if_large("call_p", "bash", &text, 1)
            .expect("parent blob persisted");
        let _ = parent.index_output("call_p", "bash", &text);
        let parent_blob = marker_path(&marker);
        assert!(parent_blob.exists());
        assert!(
            !child.search("epochsecret", 5).is_empty(),
            "precondition: child can read the parent-epoch content"
        );

        // The breaker fires on the CHILD handle.
        block_on(child.purge_all());

        assert!(
            !parent_blob.exists(),
            "parent-epoch blob must be purged when the child trips the breaker"
        );
        assert!(
            child.search("epochsecret", 5).is_empty(),
            "parent-epoch index rows must be unreachable after the child's purge"
        );
        assert_eq!(child.indexed_sections(), 0);
    }

    #[test]
    fn search_hit_source_names_the_originating_tool() {
        // The hit `source` is surfaced to the model as "the tool call the
        // section came from" — a bare call-id UUID says nothing. It must lead
        // with the tool name and keep an id suffix for reindex identity.
        let (_scratch, store, _base) = test_store("source_label");
        let text = "labelcheck payload ".repeat(200);
        let _ = store.index_output("toolu_01ABCDEFGH", "web_fetch", &text);
        let hits = store.search("labelcheck", 3);
        assert!(!hits.is_empty());
        assert!(
            hits[0].source.starts_with("web_fetch:"),
            "hit source must lead with the tool name, got {}",
            hits[0].source
        );
        assert!(
            hits[0].source.ends_with("ABCDEFGH"),
            "hit source must keep an id suffix for uniqueness, got {}",
            hits[0].source
        );
        // Re-indexing the same call replaces its chunks (same composed source).
        let before = store.indexed_sections();
        let _ = store.index_output("toolu_01ABCDEFGH", "web_fetch", &text);
        assert_eq!(
            store.indexed_sections(),
            before,
            "re-indexing the same call must replace, not append"
        );
    }

    /// `ctx_search` fences each returned section with the name of the tool
    /// that produced it, read back from the label — so the inverse must return
    /// exactly the tool the writer was given, including when the call id
    /// itself carries a `:`, and nothing at all for a label with no tool.
    #[test]
    fn the_tool_read_back_from_a_source_label_is_the_one_written() {
        for (tool, call_id) in [
            ("web_fetch", "toolu_01ABCDEFGH"),
            ("bash", "functions.bash:0"),
            ("chrome_devtools__take_snapshot", "c:a:l:l"),
        ] {
            let label = source_label(tool, call_id);
            assert_eq!(tool_of_source_label(&label), Some(tool), "{label}");
        }
        // Rows indexed before labels carried the tool: a bare call id.
        assert_eq!(tool_of_source_label("toolu_01ABCDEFGH"), None);
        assert_eq!(tool_of_source_label(":abc"), None);
    }

    // -------------------------------------------------------------------
    // Owner-only spill files
    // -------------------------------------------------------------------

    #[cfg(unix)]
    #[test]
    fn spilled_blob_and_its_session_dir_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let (_scratch, root, base) = test_store("owner_only_spill");
        let root = Arc::new(root);
        let key = "agent:main:sess-perm";
        let store = ToolResultStore::for_session(&root, key);

        // Pre-create the session dir world-readable: the chmod has to reach a
        // directory it did not create, which is the only half that protects
        // installs that predate this hardening.
        let dir = base.join(cache_directory_name(key));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let marker = store
            .persist_if_large("call_perm", "web_fetch", &"secret ".repeat(500), 1)
            .expect("large content is persisted");
        let blob = marker_path(&marker);

        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "session blob dir must be owner-only"
        );
        assert_eq!(
            std::fs::metadata(&blob).unwrap().permissions().mode() & 0o777,
            0o600,
            "spilled blob must be owner-only"
        );
    }

    #[cfg(unix)]
    #[test]
    fn create_private_dir_tightens_a_pre_existing_root() {
        use std::os::unix::fs::PermissionsExt;

        // `ToolResultStore::new` resolves its root through `get_data_dir`, which
        // reads a process-global env var, so the boot root is asserted at the
        // helper both call sites now share.
        let (_scratch, root) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

        create_private_dir(&root).unwrap();

        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700,
            "an existing store root must be clamped, not left as created"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn re_persisting_shorter_content_leaves_no_stale_tail() {
        // Same call id → same path. Dropping `std::fs::write`'s implicit
        // truncate would leave the longer blob's tail for `read_file` /
        // `ctx_search` to serve as current output.
        let (_scratch, store, _base) = test_store("respill_truncates");
        let long = "L".repeat(4000);
        let short = "S".repeat(400);

        let first = store
            .persist_if_large("call_same", "bash", &long, 1)
            .expect("first spill persisted");
        let second = store
            .persist_if_large("call_same", "bash", &short, 1)
            .expect("second spill persisted");
        assert_eq!(
            marker_path(&first),
            marker_path(&second),
            "precondition: the re-persist targets the same path"
        );

        let on_disk = std::fs::read_to_string(marker_path(&second)).unwrap();
        assert_eq!(on_disk, short, "re-persist must not leave a stale tail");
    }
}
