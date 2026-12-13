//! `BrowserBackend` trait — text-first unified contract for browser drivers.

use std::path::Path;

use async_trait::async_trait;

use super::cdp_backend::recording::{RecordStartOptions, RecordingReceipt, RecordingStatus};
use super::cdp_backend::routes::{NewRouteRule, RouteRuleInfo, RouteScope};
use super::engine::Engine;
use super::error::BrowserError;
use super::profile::BrowserDriver;
use super::types::{
    ActionTarget, CookieOp, EmulateOptions, HistoryNav, PresentedSnapshot, ScreenshotOpts,
    ScreenshotOutput, ScrollDirection, SnapshotOutput, TabId, TabLine, WaitCondition,
};

#[async_trait]
pub trait BrowserBackend: Send + Sync {
    async fn open_tab(&self, url: &str) -> Result<TabId, BrowserError>;
    async fn close_tab(&self, tab_id: &str) -> Result<(), BrowserError>;
    async fn list_tabs(&self) -> Result<Vec<TabLine>, BrowserError>;

    /// The concrete backend behind this trait object.
    ///
    /// It exists for the routing tests. [`super::manager::ProfileManager::get_backend`]
    /// returns `Arc<dyn BrowserBackend>`, so without a downcast "the right
    /// driver was chosen" and "**some** driver was chosen" are the same
    /// assertion — and a mis-routed arm produces exactly the second one, which
    /// is what the `driver = "cdp"` arm did before it was wired.
    ///
    /// A **required** method rather than a defaulted one: a defaulted
    /// `as_any` would hand back the default impl's own type and every downcast
    /// against a forgetful backend would answer `None`, i.e. the routing test
    /// would go red for a reason that has nothing to do with routing. Required,
    /// a fifth backend cannot forget it.
    fn as_any(&self) -> &dyn std::any::Any;

    async fn navigate(&self, tab_id: &str, url: &str) -> Result<(), BrowserError>;
    async fn click(&self, tab_id: &str, target: ActionTarget) -> Result<(), BrowserError>;
    async fn type_text(
        &self,
        tab_id: &str,
        target: ActionTarget,
        text: &str,
    ) -> Result<(), BrowserError>;
    async fn fill(
        &self,
        tab_id: &str,
        target: ActionTarget,
        value: &str,
    ) -> Result<(), BrowserError>;
    async fn hover(&self, tab_id: &str, target: ActionTarget) -> Result<(), BrowserError>;
    async fn scroll(
        &self,
        tab_id: &str,
        target: ActionTarget,
        direction: ScrollDirection,
    ) -> Result<(), BrowserError>;
    async fn screenshot(
        &self,
        tab_id: &str,
        opts: ScreenshotOpts,
    ) -> Result<ScreenshotOutput, BrowserError>;
    async fn snapshot(&self, tab_id: &str) -> Result<SnapshotOutput, BrowserError>;

    /// `snapshot` plus a budgeted *presentation* of its text.
    ///
    /// `max_chars` is in CHARS and is already clamped by the caller. The
    /// contract:
    ///
    /// - `truncated == false` ⇒ `text` is the full snapshot text and
    ///   `full_text` is `None`;
    /// - `truncated == true` ⇒ `text` is within `max_chars` and carries the
    ///   omitted high-value-controls section, and `full_text` is `Some` of the
    ///   FULL text so the tool layer can offload it — a truncation the tool
    ///   cannot recover from is data loss, not a budget (FL §3.12 ⑮).
    ///
    /// **The default is the honest asymmetry.** Only a backend that renders
    /// its text from a `PageState` can re-render that text under a budget
    /// with the omitted controls named; the two text drivers pass a driver's
    /// own rendering through and have nothing to re-render from. So the
    /// default presents the full text uncut (`truncated: false`) and the tool
    /// layer's `bound_content` applies the budget exactly as it always has —
    /// those backends lose the controls section, never the offload.
    async fn snapshot_presented(
        &self,
        tab_id: &str,
        _max_chars: usize,
    ) -> Result<PresentedSnapshot, BrowserError> {
        let snap = self.snapshot(tab_id).await?;
        Ok(PresentedSnapshot {
            text: snap.snapshot_text.clone(),
            truncated: false,
            full_text: None,
            snap,
        })
    }
    /// Evaluate `js` in the page and return **the value it produced** — not a
    /// transcript of the call.
    ///
    /// The distinction is load-bearing, not stylistic: `wait_probe` searches
    /// this string for a sentinel that is a literal inside every probe it
    /// builds, so a backend that echoes the script back makes the search true
    /// on the first poll and every `wait_for` on that driver silently reports
    /// "found". The managed driver did exactly that for as long as it existed
    /// (`playwright-cli eval` prints `### Ran Playwright code` under the
    /// result); see `playwright_cli::parse_result_value`.
    ///
    /// A failure the backend cannot express as a value (a thrown script) may be
    /// returned as its diagnostic text, provided that text does not restate the
    /// script.
    async fn evaluate(&self, tab_id: &str, js: &str) -> Result<String, BrowserError>;
    async fn select(
        &self,
        tab_id: &str,
        target: ActionTarget,
        value: &str,
    ) -> Result<(), BrowserError>;

    /// Send a raw key press to the focused element.
    ///
    /// Required method — all three backends have a native key primitive.
    async fn press_key(&self, tab_id: &str, key: &str) -> Result<(), BrowserError>;

    /// Navigate the tab's history: back, forward, or reload the current page.
    ///
    /// Required method — all three backends implement it via a native history
    /// primitive so the command waits for the resulting navigation to complete.
    async fn history(&self, tab_id: &str, nav: HistoryNav) -> Result<(), BrowserError>;

    /// Double-click an element.
    ///
    /// Coordinate double-click is a **per-backend capability**, not a property
    /// of the verb: the CDP backend dispatches two press/release pairs at the
    /// point, while the playwright-cli and Chrome `DevTools` MCP backends have
    /// only a ref-taking native primitive and refuse a coordinate with
    /// [`BrowserError::ActionFailed`] naming the ref requirement. A caller that
    /// needs it on an unnamed element uses a `driver = "cdp"` profile.
    ///
    /// Required method — all three backends have a native double-click.
    async fn dblclick(&self, tab_id: &str, target: ActionTarget) -> Result<(), BrowserError>;

    /// Wait until `condition` holds on the tab, within `timeout_ms`.
    /// Returns `Ok(false)` on timeout — an absent condition is an answer, not
    /// an error. The default impl polls `evaluate` with a JS probe (see
    /// `super::wait_probe`); backends with a native wait primitive override
    /// the arms they support (Chrome `DevTools` MCP overrides `Text`).
    ///
    /// A real shared default, not a capability stub: the managed Playwright
    /// backend has no wait command at all and runs exactly this body.
    async fn wait_for(
        &self,
        tab_id: &str,
        condition: &WaitCondition,
        timeout_ms: u64,
    ) -> Result<bool, BrowserError> {
        super::wait_probe::poll_wait_for(self, tab_id, condition, timeout_ms).await
    }

    /// Console messages captured for the tab.
    ///
    /// Required method — all three backends have a native console listing.
    async fn console_messages(&self, tab_id: &str) -> Result<String, BrowserError>;

    /// Network request log for the tab.
    ///
    /// Required method — all three backends have a native network listing.
    async fn network_log(&self, tab_id: &str) -> Result<String, BrowserError>;

    /// Register a mock route (`browser_network{action:"mock_add"}`). The
    /// backend arms interception for every tab the rule applies to — the one
    /// tab for `RouteScope::Tab`, every live tab of the profile for
    /// `RouteScope::Profile` — and a rule that cannot be armed must roll the
    /// registration back and fail, never sit in the table unserved.
    ///
    /// Not universal: interception is a Fetch-domain handshake only the cdp
    /// backend drives, so the default names that driver (see [`Self::pdf`]
    /// for why the refusal names the door that opens).
    async fn route_add(
        &self,
        tab_id: &str,
        rule: NewRouteRule,
    ) -> Result<RouteRuleInfo, BrowserError> {
        let _ = (tab_id, rule);
        Err(unsupported_by_driver("route_add", BrowserDriver::Cdp))
    }

    /// The profile's mock-route table (`browser_network{action:"mock_list"}`).
    /// Not universal — see [`Self::route_add`].
    async fn route_list(&self) -> Result<Vec<RouteRuleInfo>, BrowserError> {
        Err(unsupported_by_driver("route_list", BrowserDriver::Cdp))
    }

    /// Remove one mock route by id, returning its final state (hit count
    /// included — that is the confirmation `mock_remove` reports). An
    /// unknown id is an error, not a quiet Ok. Not universal — see
    /// [`Self::route_add`].
    async fn route_remove(&self, rule_id: &str) -> Result<RouteRuleInfo, BrowserError> {
        let _ = rule_id;
        Err(unsupported_by_driver("route_remove", BrowserDriver::Cdp))
    }

    /// Clear one scope of the profile's mock routes — `Tab` clears the rules
    /// bound to `tab_id`, `Profile` the profile-wide ones — returning how
    /// many went. Not universal — see [`Self::route_add`].
    async fn route_clear(&self, tab_id: &str, scope: RouteScope) -> Result<usize, BrowserError> {
        let _ = (tab_id, scope);
        Err(unsupported_by_driver("route_clear", BrowserDriver::Cdp))
    }

    /// Start recording the tab to a video file (`browser_record{action:"start"}`).
    /// One active recording per tab; the returned status carries the
    /// recording id and the RESOLVED output path.
    ///
    /// Not universal: a screencast pipe (`Page.startScreencast` frames into
    /// an ffmpeg encoder) is something only the cdp backend owns, so the
    /// default names that driver (see [`Self::pdf`] for why the refusal
    /// names the door that opens).
    async fn record_start(
        &self,
        tab_id: &str,
        options: RecordStartOptions,
    ) -> Result<RecordingStatus, BrowserError> {
        let _ = (tab_id, options);
        Err(unsupported_by_driver("record_start", BrowserDriver::Cdp))
    }

    /// Stop a recording and return its verified receipt
    /// (`browser_record{action:"stop"}`). Two entrances: `Some(recording_id)`
    /// stops by id, `None` stops `tab_id`'s recording. A tab with nothing
    /// recording is [`BrowserError::NoActiveRecording`], a plain fact — not a
    /// transport failure. Not universal — see [`Self::record_start`].
    async fn record_stop(
        &self,
        tab_id: &str,
        recording_id: Option<&str>,
    ) -> Result<RecordingReceipt, BrowserError> {
        let _ = (tab_id, recording_id);
        Err(unsupported_by_driver("record_stop", BrowserDriver::Cdp))
    }

    /// The live view of `tab_id`'s recording (`browser_record{action:"status"}`):
    /// `Some` while one runs, `None` when it does not — including when a
    /// finished-but-uncollected receipt exists, because that recording is NOT
    /// in progress. Not universal — see [`Self::record_start`].
    async fn record_status(&self, tab_id: &str) -> Result<Option<RecordingStatus>, BrowserError> {
        let _ = tab_id;
        Err(unsupported_by_driver("record_status", BrowserDriver::Cdp))
    }

    /// Print-to-PDF — writes PDF to `output_path`.
    ///
    /// Not universal: the managed Playwright backend has a `pdf` command and
    /// the CDP backend has `Page.printToPDF`, so this default is served by
    /// exactly one backend — the existing-session one — and therefore names the
    /// driver that does serve it. A bare "pdf not supported" leaves the model
    /// unable to tell whether the action, the profile, or the page is at fault,
    /// while the remedy is always the same.
    async fn pdf(&self, _tab_id: &str, _output_path: &Path) -> Result<(), BrowserError> {
        Err(unsupported_by_driver("pdf", BrowserDriver::Managed))
    }

    /// Bring the given tab to the foreground / make it the active page.
    ///
    /// Required method — Chrome `DevTools` MCP selects natively, the Playwright
    /// CLI via `tab-select`, the CDP backend via `Target.activateTarget`.
    ///
    /// Note for callers: the selection only survives if whoever asks "which tab
    /// is active" next honors the driver's own `[selected]` marker — see
    /// [`super::tab_registry::active_tab`], which takes the rows
    /// [`Self::list_tabs`] returns and is the single source for that question.
    async fn switch_tab(&self, tab_id: &str) -> Result<(), BrowserError>;

    /// Respond to a pending native dialog (alert / confirm / prompt / beforeunload).
    /// `action` is "accept" or "dismiss"; `prompt_text` is the text to fill into a
    /// prompt before accepting (ignored for non-prompt dialogs).
    ///
    /// Required method — all three backends have a native dialog primitive.
    async fn handle_dialog(
        &self,
        tab_id: &str,
        action: &str,
        prompt_text: Option<&str>,
    ) -> Result<(), BrowserError>;

    /// Drag-and-drop from one snapshot element onto another.
    /// Both targets must be snapshot refs (coordinates unsupported).
    ///
    /// Required method — all three backends have a native drag.
    async fn drag(
        &self,
        tab_id: &str,
        from: ActionTarget,
        to: ActionTarget,
    ) -> Result<(), BrowserError>;

    /// Attach one or more local files to a file input.
    /// `target` identifies the `<input type=file>` element (required by the
    /// existing-session/MCP backend; ignored by the managed CLI backend, which
    /// targets the page's file chooser directly).
    ///
    /// Required method — all three backends have a native upload.
    async fn upload(
        &self,
        tab_id: &str,
        target: Option<ActionTarget>,
        paths: &[String],
    ) -> Result<(), BrowserError>;

    /// Resize the browser viewport / window to `width` × `height` CSS pixels.
    ///
    /// Required method — all three backends have a native resize.
    async fn resize(&self, tab_id: &str, width: u32, height: u32) -> Result<(), BrowserError>;

    /// Apply environment/device emulation overrides (color scheme, geolocation,
    /// network/CPU throttling, extra HTTP headers, user-agent) to a tab.
    /// Only the fields set in `opts` are applied.
    ///
    /// Required method — all three backends implement it (the managed one accepts
    /// only the subset the Playwright CLI can express, and names the rest).
    async fn emulate(&self, tab_id: &str, opts: &EmulateOptions) -> Result<(), BrowserError>;

    /// Persist the browser's storage state (cookies + localStorage — the
    /// authentication state) to an absolute file path, so a logged-in session
    /// can be reused later.
    ///
    /// Not universal: the managed Playwright backend has a storage-state
    /// primitive and the CDP backend assembles the same `storageState` shape
    /// out of `Network.getAllCookies` plus the active origin's `localStorage`,
    /// so only the existing-session backend takes this default (see
    /// [`Self::pdf`] for why it names the driver it speaks for).
    async fn save_state(&self, _path: &Path) -> Result<(), BrowserError> {
        Err(unsupported_by_driver("save_state", BrowserDriver::Managed))
    }

    /// Restore a previously-saved storage state from an absolute file path,
    /// re-establishing cookies + localStorage.
    ///
    /// Not universal — see [`Self::save_state`].
    async fn load_state(&self, _path: &Path) -> Result<(), BrowserError> {
        Err(unsupported_by_driver("load_state", BrowserDriver::Managed))
    }

    /// Run a cookie-management operation, returning the backend's textual output
    /// (a cookie listing for `List` / `Get`; empty/confirmation for mutations).
    ///
    /// Not universal — see [`Self::save_state`].
    async fn cookies(&self, _op: &CookieOp) -> Result<String, BrowserError> {
        Err(unsupported_by_driver("cookies", BrowserDriver::Managed))
    }

    /// Validate backend-specific batch constraints before the shared fill loop.
    async fn preflight_fill_form(
        &self,
        _tab_id: &str,
        _fields: &[(ActionTarget, String)],
    ) -> Result<(), BrowserError> {
        Ok(())
    }

    /// Fill several fields in one call.
    ///
    /// A real shared default, not a capability stub: the managed Playwright
    /// backend has no batch-fill command and runs exactly this loop; the MCP
    /// backend overrides it with its native `fill_form`.
    async fn fill_form(
        &self,
        tab_id: &str,
        fields: &[(ActionTarget, String)],
    ) -> Result<usize, BrowserError> {
        self.preflight_fill_form(tab_id, fields).await?;
        let mut filled = 0;
        for (target, value) in fields {
            self.fill(tab_id, target.clone(), value).await?;
            filled += 1;
        }
        Ok(filled)
    }

    /// The effect-arrival verdict of the most recent PROBED verb
    /// (click / type / fill) this backend dispatched, when it probes.
    /// `browser_exec` reads it to stamp a step's `effect_verification`.
    ///
    /// The default is a no-op: `None` means "this backend does not say", and
    /// must never be READ as verified — the two text drivers have no probe,
    /// so for them every step honestly reports nothing (判据 §8). The cdp
    /// backend overrides it; its verdict is cleared at the entry of each
    /// probed verb, so a value read right after a verb belongs to THAT verb.
    fn last_effect_verification(&self) -> Option<EffectVerification> {
        None
    }
}

/// The effect-arrival verdict of one probed verb (click / type / fill).
///
/// Canonical definition lives in `aleph_slot_api::browser::effect`; Core
/// re-exports the same type so existing call sites
/// (`crate::browser::backend::EffectVerification`) keep resolving. The
/// engine-aware derivation `for_engine` is provided here as the public Core
/// extension trait `EffectVerificationExt` because the measured capability
/// table it consults is native authority.
pub use aleph_slot_api::browser::effect::EffectVerification;

/// Engine-aware derivation for the canonical [`EffectVerification`] verdict.
///
/// `for_engine` consults Core's measured capability table, which does NOT
/// move into the API crate — the table is the runtime authority for what the
/// engine's effect probe actually does. A bare associated call
/// (`EffectVerification::for_engine(...)`) therefore needs this trait in
/// scope (an explicit, user-approved compatibility cost — see
/// `task-8-main-decisions.md`); the API enum intentionally does not own this
/// method.
pub trait EffectVerificationExt {
    /// The verdict a verb reports WITHOUT running the probe: `Some(Skipped)`
    /// when the engine's capability row holds the probe off, `None` when the
    /// probe will run and the read-back decides. Never `Some(Verified)` — a
    /// verification is earned by observing the event, never by looking up a
    /// table (判据 §8: 「外部引擎可以把编造的值当作成功应答」).
    #[must_use]
    fn for_engine(engine: Engine) -> Option<EffectVerification>;
}

impl EffectVerificationExt for EffectVerification {
    fn for_engine(engine: Engine) -> Option<Self> {
        match super::engine::capabilities(engine).effect_probe {
            super::engine::Cap::Supported => None,
            // `Partial` is not `Supported`: a caveat row does not run a probe.
            _ => Some(Self::Skipped(engine)),
        }
    }
}

/// Error returned by the trait's one-sided defaults.
///
/// Every default left in this trait that is not a shared implementation
/// (`wait_for`, `fill_form`) is served by some backends and not others. The
/// message therefore names the DRIVER that serves it, spelled the way a config
/// file spells it, rather than describing one particular backend's internals:
/// the old text said "the Chrome DevTools MCP server exposes no {op}
/// primitive", which was true when there were two drivers and became a lie
/// about the third the day it existed — and it was a lie in the expensive
/// direction, telling a `cdp` profile's reader to go configure Chrome MCP.
pub(crate) fn unsupported_by_driver(op: &'static str, supported_by: BrowserDriver) -> BrowserError {
    let driver = supported_by.as_wire();
    BrowserError::ActionFailed(format!(
        "{op} is not available on this profile's driver — a {driver} profile \
         (driver = \"{driver}\") serves it. Change the profile's driver, or use one that already \
         has it (the default profile is a good starting point)."
    ))
}

// ⚠️ No `mod tests` here, ever: testkit's
// `fake_backend_implements_every_backend_method` derives the trait's method
// list by scanning THIS file for async-fn declarations, and a test function
// would be counted as a trait verb. The route default-arm test lives in
// `playwright_cli_backend.rs`'s tests, which construct the real text-driver
// backend that leaves these four verbs defaulted.

pub(crate) async fn get_active_tab(backend: &dyn BrowserBackend) -> Result<String, BrowserError> {
    let tabs = backend.list_tabs().await?;
    super::tab_registry::active_tab_id(&tabs)
        .ok_or_else(|| BrowserError::ActionFailed("No tabs open. Use browser_open first.".into()))
}
