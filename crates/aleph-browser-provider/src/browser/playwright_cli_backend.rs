//! `PlaywrightCliBackend` — implements `BrowserBackend` by shelling out to `playwright-cli`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use super::backend::BrowserBackend;
use super::error::BrowserError;
use super::network_policy::BrowserSsrfGuard;
use super::playwright_cli::{CliOutput, PlaywrightCliDriver};
use super::playwright_launch::{LaunchPolicy, SessionLaunch};
use super::types::{
    ActionTarget, CookieOp, EmulateOptions, HistoryNav, ScreenshotOpts, ScreenshotOutput,
    ScrollDirection, SnapshotOutput, TabId, TabLine,
};

pub struct PlaywrightCliBackend {
    driver: Arc<PlaywrightCliDriver>,
    session_key: String,
    ssrf_guard: Arc<BrowserSsrfGuard>,
    /// How this session's browser is launched, carried because the driver is
    /// shared across sessions and cannot know a session key's profile. Every
    /// call passes it down so the first one can open the browser.
    launch: SessionLaunch,
}

/// Whether a failure is the CLI saying "there is no file chooser open".
///
/// Matched on the CLI's own phrase rather than a loose word: this runs over
/// failure text that can carry page content.
fn needs_file_chooser(e: &BrowserError) -> bool {
    let text = e.to_string().to_lowercase();
    text.contains("the tool \"browser_file_upload\" can only be used when there is related modal state present")
        || text.ends_with("no file chooser visible")
}

impl PlaywrightCliBackend {
    pub fn new(
        driver: Arc<PlaywrightCliDriver>,
        session_key: impl Into<String>,
        ssrf_guard: Arc<BrowserSsrfGuard>,
        launch: SessionLaunch,
    ) -> Self {
        Self {
            driver,
            session_key: session_key.into(),
            ssrf_guard,
            launch,
        }
    }

    fn nav_timeout(&self) -> Duration {
        Duration::from_secs(self.driver.config().nav_timeout_secs)
    }

    fn action_timeout(&self) -> Duration {
        Duration::from_secs(self.driver.config().action_timeout_secs)
    }

    /// Run a subcommand against an already-open session.
    ///
    /// Deliberately [`LaunchPolicy::Refuse`]: 27 of the 28 subcommands act on
    /// a page that must already exist, and letting any of them launch would
    /// make observers (the idle-tab reaper, a health probe) create the browser
    /// they were checking on. Only [`Self::run_launching`] may open one.
    async fn run(&self, args: &[&str], timeout: Duration) -> Result<CliOutput, BrowserError> {
        self.driver
            .run(&self.session_key, LaunchPolicy::Refuse, args, timeout)
            .await
    }

    /// Run a subcommand that is entitled to launch the session's browser —
    /// i.e. the one that means "give me a browser".
    async fn run_launching(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CliOutput, BrowserError> {
        self.driver
            .run(
                &self.session_key,
                LaunchPolicy::OpenIfNeeded(&self.launch),
                args,
                timeout,
            )
            .await
    }
}

fn target_ref(target: &ActionTarget) -> Result<&str, BrowserError> {
    match target {
        ActionTarget::Ref { ref_id } => Ok(ref_id.as_str()),
        ActionTarget::Coordinates { .. } => Err(BrowserError::ActionFailed(
            "this action requires a snapshot ref; coordinates unsupported for this op".into(),
        )),
    }
}

/// Translate a [`CookieOp`] into the `playwright-cli cookie-*` argv.
///
/// Pure so the presence-flag (`--httpOnly`/`--secure`) vs value-flag
/// (`--domain`/`--path`/`--expires`/`--sameSite`) wiring is unit-testable
/// without spawning a browser.
fn cookie_argv(op: &CookieOp) -> Vec<String> {
    match op {
        CookieOp::List { domain, path } => {
            let mut a = vec!["cookie-list".to_string()];
            if let Some(d) = domain {
                a.push("--domain".into());
                a.push(d.clone());
            }
            if let Some(p) = path {
                a.push("--path".into());
                a.push(p.clone());
            }
            a
        }
        CookieOp::Get { name } => vec!["cookie-get".into(), name.clone()],
        CookieOp::Set {
            name,
            value,
            domain,
            path,
            expires,
            http_only,
            secure,
            same_site,
        } => {
            let mut a = vec!["cookie-set".into(), name.clone(), value.clone()];
            if let Some(d) = domain {
                a.push("--domain".into());
                a.push(d.clone());
            }
            if let Some(p) = path {
                a.push("--path".into());
                a.push(p.clone());
            }
            if let Some(e) = expires {
                a.push("--expires".into());
                a.push(e.to_string());
            }
            // httpOnly / secure are presence flags: pass when true, omit otherwise.
            if *http_only == Some(true) {
                a.push("--httpOnly".into());
            }
            if *secure == Some(true) {
                a.push("--secure".into());
            }
            if let Some(ss) = same_site {
                a.push("--sameSite".into());
                a.push(ss.as_cli().to_string());
            }
            a
        }
        CookieOp::Delete { name } => vec!["cookie-delete".into(), name.clone()],
        CookieOp::Clear => vec!["cookie-clear".into()],
    }
}

#[async_trait]
impl BrowserBackend for PlaywrightCliBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn open_tab(&self, url: &str) -> Result<TabId, BrowserError> {
        self.ssrf_guard
            .check_navigation(url)
            .await
            .map_err(|e| BrowserError::NavigationFailed(e.to_string()))?;
        // `--headed` is NOT passed here: it is an option of `open`, and
        // `tab-new` rejects it outright (`Unknown option: --headed`, exit 1),
        // so prepending it made every headed call a hard failure rather than a
        // degraded one. Headedness now rides on the launch, in
        // `engine::chromium::ChromiumLaunchSpec::argv`.
        let _ = self
            .run_launching(&["tab-new", url], self.nav_timeout())
            .await?;
        // Re-list once: the CLI's `tab-new` returns no id, so both the real
        // tab id AND the post-navigation audit come from this single snapshot.
        // A failed listing degrades to an empty snapshot — the audit skips and
        // the id falls back to the "last" sentinel rather than failing a
        // successful open — but the skip is LOGGED: a silently skipped SSRF
        // audit is indistinguishable from one that passed.
        let tabs = match self.list_tabs().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "post-navigation audit skipped after tab-new: tab-list failed (the new tab \
                     keeps its unaudited landing, and its id is unknown)"
                );
                Vec::new()
            }
        };
        // `tab-new` selects the tab it opened, so the CLI's own `[selected]`
        // marker names it; last-listed is the fallback for a listing without a
        // marker.
        let tab_id = super::tab_registry::active_tab_id(&tabs);
        // Post-navigation audit (quarantine included — it lives in `post_nav`):
        // a redirect may have landed the new tab on a blocked origin the
        // navigation-time guard never saw.
        super::post_nav::audit_listing(self, &self.ssrf_guard, &tabs, tab_id.as_deref()).await?;
        Ok(tab_id.unwrap_or_else(|| "last".into()))
    }

    async fn close_tab(&self, tab_id: &str) -> Result<(), BrowserError> {
        let _ = self
            .run(&["tab-close", tab_id], self.action_timeout())
            .await?;
        Ok(())
    }

    async fn list_tabs(&self) -> Result<Vec<TabLine>, BrowserError> {
        let out = self.run(&["tab-list"], self.action_timeout()).await?;
        Ok(super::tab_registry::parse_tab_lines(&out.stdout))
    }

    async fn navigate(&self, tab_id: &str, url: &str) -> Result<(), BrowserError> {
        self.ssrf_guard
            .check_navigation(url)
            .await
            .map_err(|e| BrowserError::NavigationFailed(e.to_string()))?;
        // `goto` drives the CLI session's *selected* tab. Select the requested
        // one first so the tab that is navigated, the tab that is audited and
        // the tab whose content is read afterwards are the same tab — ignoring
        // `tab_id` here is what let the audit vet tab N while the read hit
        // tab M. The `"last"` sentinel (from `open_tab` on an unparseable
        // listing) names no tab, so it keeps the current selection.
        let addressable = !tab_id.is_empty() && tab_id.chars().all(|c| c.is_ascii_digit());
        if addressable {
            self.switch_tab(tab_id).await?;
        }
        let out = self.run(&["goto", url], self.nav_timeout()).await?;
        // Post-navigation audit: a redirect may have landed the tab on a
        // blocked origin. `goto` already reports the landed URL in its page
        // header — that is the authoritative post-redirect answer, so use it
        // instead of re-deriving it from a fresh `tab-list` round trip. Older
        // CLI output without the header falls back to the listing.
        let landed = out.page_meta.map(|m| m.url).filter(|u| !u.is_empty());
        let offender = addressable.then(|| tab_id.to_string());
        match (offender, landed) {
            (Some(id), Some(landed)) => {
                super::post_nav::audit_landed_url(self, &self.ssrf_guard, &landed, Some(&id)).await
            }
            // Either the CLI reported no landed URL, or we have no tab id to
            // quarantine with — the listing path answers both, because it
            // resolves the active tab and so can still close it. Skipping the
            // round trip is a saving, never a reason to lose the close.
            (offender, _) => {
                super::post_nav::audit_landed_tab(self, &self.ssrf_guard, offender.as_deref()).await
            }
        }
    }

    async fn click(&self, _tab_id: &str, target: ActionTarget) -> Result<(), BrowserError> {
        match target {
            ActionTarget::Ref { ref_id } => {
                let _ = self.run(&["click", &ref_id], self.action_timeout()).await?;
                Ok(())
            }
            ActionTarget::Coordinates { x, y } => {
                let xs = x.to_string();
                let ys = y.to_string();
                self.run(&["mousemove", &xs, &ys], self.action_timeout())
                    .await?;
                self.run(&["mousedown"], self.action_timeout()).await?;
                self.run(&["mouseup"], self.action_timeout()).await?;
                Ok(())
            }
        }
    }

    /// Keystroke-level text entry.
    ///
    /// `playwright-cli type` takes **one** positional (`type <text>`) and acts
    /// on whatever is focused — unlike `fill <target> <text>`, which it does
    /// *not* mirror. Passing a ref as an extra positional made the CLI exit 1,
    /// so `browser_type` with a `ref_id` — the tool's documented primary
    /// targeting mode — failed on every call against the managed driver.
    ///
    /// Focus is therefore established first, with `click`. `fill` would be the
    /// shorter fix and the wrong one: it sets the value atomically, which is
    /// exactly the behaviour `browser_fill_form` already provides, and would
    /// erase the reason `browser_type` exists (per-character key events, which
    /// autocomplete and key-handler pages need).
    async fn type_text(
        &self,
        _tab_id: &str,
        target: ActionTarget,
        text: &str,
    ) -> Result<(), BrowserError> {
        match target {
            ActionTarget::Ref { ref_id } => {
                let _ = self.run(&["click", &ref_id], self.action_timeout()).await?;
                let _ = self.run(&["type", text], self.action_timeout()).await?;
            }
            // No element ref — type into whatever currently holds focus.
            ActionTarget::Coordinates { .. } => {
                let _ = self.run(&["type", text], self.action_timeout()).await?;
            }
        }
        Ok(())
    }

    async fn fill(
        &self,
        _tab_id: &str,
        target: ActionTarget,
        value: &str,
    ) -> Result<(), BrowserError> {
        let ref_id = target_ref(&target)?;
        let _ = self
            .run(&["fill", ref_id, value], self.action_timeout())
            .await?;
        Ok(())
    }

    async fn hover(&self, _tab_id: &str, target: ActionTarget) -> Result<(), BrowserError> {
        let ref_id = target_ref(&target)?;
        let _ = self.run(&["hover", ref_id], self.action_timeout()).await?;
        Ok(())
    }

    async fn scroll(
        &self,
        _tab_id: &str,
        _target: ActionTarget,
        direction: ScrollDirection,
    ) -> Result<(), BrowserError> {
        let (dx, dy) = direction.wheel_delta();
        let (dx, dy) = (dx.to_string(), dy.to_string());
        let _ = self
            .run(&["mousewheel", &dx, &dy], self.action_timeout())
            .await?;
        Ok(())
    }

    async fn screenshot(
        &self,
        _tab_id: &str,
        opts: ScreenshotOpts,
    ) -> Result<ScreenshotOutput, BrowserError> {
        // playwright-cli infers the image format from the file extension, so
        // honor `opts.format` by choosing the matching extension.
        let ext = match opts.format.to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => "jpg",
            _ => "png",
        };
        // Use the Aleph data dir for the staging file, not `/tmp`. The
        // previous `std::env::temp_dir()` shape put the staging file
        // outside Aleph's `~/.aleph/data/browser` containment and
        // outside the file_ops gate, so a successful screenshot read
        // but failed cleanup lingered in `/tmp/aleph-ss-*` indefinitely.
        // `browser_state_dir` already routes the other playwright-cli
        // state (output, config) under the data dir.
        let mut path =
            super::playwright_launch::browser_state_dir("cli-screenshots").map_err(|e| {
                BrowserError::Io(std::io::Error::other(format!(
                    "failed to resolve cli-screenshots dir: {e}"
                )))
            })?;
        // Resolving a path creates nothing, and the CLI is the one that writes
        // this file — so on any `$ALEPH_HOME` where the directory is not there
        // yet, the CLI fails ENOENT, `png_bytes` comes back empty and
        // `image_base64` is `null`. That reads like a browser failure and is a
        // missing `mkdir`.
        //
        // It was invisible while the staging point was `std::env::temp_dir()`,
        // which always exists, and became deterministic on every fresh home the
        // day the staging moved under the data dir. `write_launch_config`
        // already does this for the two directories IT owns (`output/<key>` and
        // the config's parent); `cli-screenshots` is the third and was the one
        // nobody created.
        tokio::fs::create_dir_all(&path).await.map_err(|e| {
            BrowserError::Io(std::io::Error::other(format!(
                "cannot create the screenshot staging dir {}: {e}",
                path.display()
            )))
        })?;
        let fname = format!("aleph-ss-{}.{ext}", uuid::Uuid::new_v4());
        path.push(fname);
        let path_str = path.to_string_lossy().to_string();

        let mut args: Vec<String> =
            vec!["screenshot".to_string(), "--filename".to_string(), path_str];
        if opts.full_page {
            args.push("--full-page".to_string());
        }
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let result = self.run(&arg_refs, Duration::from_secs(15)).await;
        let png_bytes = match result {
            Ok(_) => {
                let bytes = tokio::fs::read(&path).await;
                let _ = tokio::fs::remove_file(&path).await;
                bytes.map_err(BrowserError::Io)?
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(e);
            }
        };
        Ok(ScreenshotOutput { png_bytes })
    }

    async fn snapshot(&self, _tab_id: &str) -> Result<SnapshotOutput, BrowserError> {
        let output = self.run(&["snapshot"], Duration::from_secs(15)).await?;
        let meta = output.page_meta.unwrap_or_default();
        let snapshot_text = if let Some(p) = meta.snapshot_file.as_ref() {
            tokio::fs::read_to_string(p)
                .await
                .unwrap_or_else(|_| output.stdout.clone())
        } else {
            output.stdout.clone()
        };
        let ref_count = snapshot_text
            .matches(crate::browser::types::REF_TOKEN)
            .count();
        Ok(SnapshotOutput {
            // An absent page header parses to an empty string; that is "the CLI
            // told us nothing", not "the page has no URL".
            page_url: Some(meta.url).filter(|s| !s.is_empty()),
            page_title: Some(meta.title).filter(|s| !s.is_empty()),
            ref_count,
            state_json: None,
            snapshot_text,
        })
    }

    /// Returns the **value** the script produced, not the CLI's transcript of
    /// the call.
    ///
    /// `playwright-cli eval` prints `### Result` followed by `### Ran Playwright
    /// code` — an echo of the script itself. Handing that back conflates the
    /// answer with the question, and `wait_probe::poll_wait_for` searches this
    /// string for a sentinel that is a literal inside every probe it builds: the
    /// echo alone satisfied the search, so every wait on this driver reported
    /// "found" on its first poll. See [`parse_result_value`].
    ///
    /// A transcript with no `### Result` (i.e. `### Error`) is passed through
    /// unchanged: it carries the failure text the caller needs, and no echoed
    /// source for a token search to trip over.
    async fn evaluate(&self, _tab_id: &str, js: &str) -> Result<String, BrowserError> {
        let output = self.run(&["eval", js], self.action_timeout()).await?;
        Ok(super::playwright_cli::parse_result_value(&output.stdout).unwrap_or(output.stdout))
    }

    async fn select(
        &self,
        _tab_id: &str,
        target: ActionTarget,
        value: &str,
    ) -> Result<(), BrowserError> {
        let ref_id = target_ref(&target)?;
        let _ = self
            .run(&["select", ref_id, value], self.action_timeout())
            .await?;
        Ok(())
    }

    async fn press_key(&self, _tab_id: &str, key: &str) -> Result<(), BrowserError> {
        let _ = self.run(&["press", key], self.action_timeout()).await?;
        Ok(())
    }

    async fn history(&self, _tab_id: &str, nav: HistoryNav) -> Result<(), BrowserError> {
        // Native commands wait for the resulting navigation, unlike the JS-eval
        // default (history.back() returns before the load starts).
        let cmd = match nav {
            HistoryNav::Back => "go-back",
            HistoryNav::Forward => "go-forward",
            HistoryNav::Refresh => "reload",
        };
        let _ = self.run(&[cmd], self.nav_timeout()).await?;
        Ok(())
    }

    async fn dblclick(&self, _tab_id: &str, target: ActionTarget) -> Result<(), BrowserError> {
        let ref_id = target_ref(&target)?;
        let _ = self
            .run(&["dblclick", ref_id], self.action_timeout())
            .await?;
        Ok(())
    }

    // `wait_for` is NOT overridden: playwright-cli has no wait command, so the
    // trait default's evaluate-polling (see `wait_probe`) is exactly right —
    // this backend's `evaluate` runs the probe via `eval`.

    async fn console_messages(&self, _tab_id: &str) -> Result<String, BrowserError> {
        Ok(self.run(&["console"], self.action_timeout()).await?.stdout)
    }

    async fn network_log(&self, _tab_id: &str) -> Result<String, BrowserError> {
        match self.run(&["requests"], self.action_timeout()).await {
            Ok(output) => Ok(output.stdout),
            Err(BrowserError::PlaywrightCliError(detail))
                if detail.ends_with("Unknown command: requests") =>
            {
                Ok(self.run(&["network"], self.action_timeout()).await?.stdout)
            }
            Err(error) => Err(error),
        }
    }

    async fn pdf(&self, _tab_id: &str, output_path: &Path) -> Result<(), BrowserError> {
        let path_str = output_path.to_string_lossy().to_string();
        let _ = self
            .run(&["pdf", "--filename", &path_str], Duration::from_secs(30))
            .await?;
        Ok(())
    }

    async fn drag(
        &self,
        _tab_id: &str,
        from: ActionTarget,
        to: ActionTarget,
    ) -> Result<(), BrowserError> {
        let from_ref = target_ref(&from)?;
        let to_ref = target_ref(&to)?;
        let _ = self
            .run(&["drag", from_ref, to_ref], self.action_timeout())
            .await?;
        Ok(())
    }

    /// Attach files to the page's file chooser, opening it first if it is not
    /// already showing.
    ///
    /// `playwright-cli upload` sets files on a *pending* file chooser and
    /// refuses outright when there is none ("can only be used when there is
    /// related modal state present"). Nothing opened one: the ref was
    /// documented as "only meaningful to the existing-session backend" and
    /// dropped here, so on the managed driver the refusal was the only outcome
    /// — and, being reported in-band with exit 0, it reached the model as
    /// "Uploaded 1 file(s)" with nothing attached.
    ///
    /// The click is issued off the CLI's **own refusal**, not off a guess about
    /// whether a chooser is open, for the same reason the lazy `open` is
    /// (`PlaywrightCliDriver::run`): clicking while a chooser is already showing
    /// is itself refused ("does not handle the modal state"), so a click-first
    /// ordering would break the case where the page opened the chooser.
    async fn upload(
        &self,
        _tab_id: &str,
        target: Option<ActionTarget>,
        paths: &[String],
    ) -> Result<(), BrowserError> {
        if paths.is_empty() {
            return Err(BrowserError::ActionFailed(
                "upload requires at least one file path".into(),
            ));
        }
        let mut args: Vec<&str> = Vec::with_capacity(paths.len() + 1);
        args.push("upload");
        args.extend(paths.iter().map(String::as_str));

        match self.run(&args, self.action_timeout()).await {
            Ok(_) => Ok(()),
            Err(e) if needs_file_chooser(&e) => {
                let ref_id = target.as_ref().and_then(|t| match t {
                    ActionTarget::Ref { ref_id } => Some(ref_id.as_str()),
                    ActionTarget::Coordinates { .. } => None,
                });
                let Some(ref_id) = ref_id else {
                    return Err(BrowserError::ActionFailed(
                        "no file chooser is open and no element ref was given to open one; pass the ref_id of the <input type=file> element"
                            .into(),
                    ));
                };
                self.run(&["click", ref_id], self.action_timeout()).await?;
                // One retry only: a chooser that still is not there after
                // clicking the element is a real failure, not a race.
                let _ = self.run(&args, self.action_timeout()).await?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    async fn resize(&self, _tab_id: &str, width: u32, height: u32) -> Result<(), BrowserError> {
        let w = width.to_string();
        let h = height.to_string();
        let _ = self.run(&["resize", &w, &h], self.action_timeout()).await?;
        Ok(())
    }

    async fn switch_tab(&self, tab_id: &str) -> Result<(), BrowserError> {
        let _ = self
            .run(&["tab-select", tab_id], self.action_timeout())
            .await?;
        Ok(())
    }

    async fn handle_dialog(
        &self,
        _tab_id: &str,
        action: &str,
        prompt_text: Option<&str>,
    ) -> Result<(), BrowserError> {
        match action.to_ascii_lowercase().as_str() {
            "accept" | "ok" | "confirm" => {
                let mut args = vec!["dialog-accept"];
                if let Some(text) = prompt_text {
                    args.push(text);
                }
                let _ = self.run(&args, self.action_timeout()).await?;
                Ok(())
            }
            "dismiss" | "cancel" | "reject" => {
                let _ = self.run(&["dialog-dismiss"], self.action_timeout()).await?;
                Ok(())
            }
            other => Err(BrowserError::ActionFailed(format!(
                "unknown dialog action '{other}' — expected 'accept' or 'dismiss'"
            ))),
        }
    }

    async fn emulate(&self, _tab_id: &str, opts: &EmulateOptions) -> Result<(), BrowserError> {
        opts.validate().map_err(BrowserError::ActionFailed)?;
        // The managed Playwright CLI can only toggle online/offline at runtime;
        // color scheme, geolocation, CPU throttling, HTTP headers and user-agent
        // are context-construction options it does not expose as live commands.
        if opts.color_scheme.is_some()
            || opts.geolocation.is_some()
            || opts.cpu_throttle.is_some()
            || opts.extra_http_headers.is_some()
            || opts.user_agent.is_some()
        {
            return Err(BrowserError::ActionFailed(
                "managed profile only supports network_condition emulation; for color scheme, \
                 geolocation, CPU throttle, HTTP headers or user-agent use an existing-session \
                 profile (e.g. 'user')"
                    .into(),
            ));
        }
        match opts.network_condition {
            Some(cond) => match cond.as_playwright_state() {
                Some(state) => {
                    let _ = self
                        .run(&["network-state-set", state], self.action_timeout())
                        .await?;
                    Ok(())
                }
                None => Err(BrowserError::ActionFailed(format!(
                    "managed profile supports only offline/online network emulation, not {cond:?}; \
                     use an existing-session profile for throttled tiers"
                ))),
            },
            // validate() already guaranteed at least one field is set, and the
            // block above rejected every non-network field, so this is unreachable.
            None => Err(BrowserError::ActionFailed(
                "emulate requires at least one option".into(),
            )),
        }
    }

    async fn save_state(&self, path: &Path) -> Result<(), BrowserError> {
        let p = path.to_string_lossy().to_string();
        self.run(&["state-save", &p], self.action_timeout()).await?;
        Ok(())
    }

    async fn load_state(&self, path: &Path) -> Result<(), BrowserError> {
        let p = path.to_string_lossy().to_string();
        self.run(&["state-load", &p], self.action_timeout()).await?;
        Ok(())
    }

    async fn cookies(&self, op: &CookieOp) -> Result<String, BrowserError> {
        let argv = cookie_argv(op);
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        Ok(self.run(&refs, self.action_timeout()).await?.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::network_policy::{BrowserSsrfGuard, SsrfConfig};
    use crate::browser::profile::PlaywrightCliConfig;

    fn test_backend() -> PlaywrightCliBackend {
        let driver = Arc::new(PlaywrightCliDriver::new(
            PlaywrightCliConfig::default(),
            crate::browser::profile::BrowserRuntimeConfig::default(),
        ));
        let guard = Arc::new(BrowserSsrfGuard::new(SsrfConfig::default()));
        PlaywrightCliBackend::new(driver, "test", guard, SessionLaunch::headless_default())
    }

    /// The four mock-route verbs stay on the trait default for this backend
    /// — a text driver owns no Fetch handshake — and the default arm must
    /// refuse NAMING the driver that does serve them (`unsupported_by_driver`,
    /// the `pdf` precedent): a bare "unsupported" leaves the model unable to
    /// tell whether the action, the profile or the page is at fault.
    ///
    /// This test cannot live in backend.rs: testkit's
    /// `fake_backend_implements_every_backend_method` derives the trait's
    /// verb list by scanning that file for async-fn declarations, and a test
    /// function there would be counted as a verb.
    #[tokio::test]
    async fn the_route_defaults_refuse_naming_the_driver_that_serves_them() {
        use crate::browser::cdp_backend::routes::{NewRouteRule, RouteKind, RouteScope};
        let rule = |scope: RouteScope| NewRouteRule {
            url_contains: "/api/".to_string(),
            method: None,
            kind: RouteKind::Mock {
                status: 200,
                headers: vec![],
                body: b"{}".to_vec(),
            },
            scope,
            note: None,
        };
        let backend = test_backend();
        let err = backend
            .route_add("t1", rule(RouteScope::Tab))
            .await
            .expect_err("the default arm refuses");
        let text = err.to_string();
        assert!(
            text.contains("route_add") && text.contains("driver = \"cdp\""),
            "the refusal names the verb and the door: {text}"
        );

        let err = backend
            .route_list()
            .await
            .expect_err("the default arm refuses");
        assert!(err.to_string().contains("route_list"), "{err}");

        let err = backend
            .route_remove("r1")
            .await
            .expect_err("the default arm refuses");
        assert!(err.to_string().contains("route_remove"), "{err}");

        let err = backend
            .route_clear("t1", RouteScope::Tab)
            .await
            .expect_err("the default arm refuses");
        assert!(err.to_string().contains("route_clear"), "{err}");
    }

    /// The three record verbs stay on the trait default for this backend — a
    /// text driver owns no screencast pipe — and the default arm must refuse
    /// NAMING the driver that serves them (same rule as the route verbs
    /// above; `unsupported_by_driver`, the `pdf` precedent).
    ///
    /// This test cannot live in backend.rs for the reason the route-default
    /// test gives above: the fake-backend census scans that file for
    /// trait-method declarations and would count a test function as a verb.
    #[tokio::test]
    async fn the_record_defaults_refuse_naming_the_driver_that_serves_them() {
        use crate::browser::cdp_backend::recording::RecordStartOptions;
        let backend = test_backend();

        let err = backend
            .record_start("t1", RecordStartOptions::default())
            .await
            .expect_err("the default arm refuses");
        let text = err.to_string();
        assert!(
            text.contains("record_start") && text.contains("driver = \"cdp\""),
            "the refusal names the verb and the door: {text}"
        );

        let err = backend
            .record_stop("t1", None)
            .await
            .expect_err("the default arm refuses");
        assert!(err.to_string().contains("record_stop"), "{err}");

        let err = backend
            .record_status("t1")
            .await
            .expect_err("the default arm refuses");
        assert!(err.to_string().contains("record_status"), "{err}");
    }

    /// The staging directory has to be CREATED, not merely resolved.
    ///
    /// `browser_state_dir` joins path components and nothing else, and the CLI
    /// — not Aleph — is what opens this file for writing. On a fresh
    /// `$ALEPH_HOME` the write therefore failed `ENOENT`, `png_bytes` came back
    /// empty and `image_base64` was `null`, which reads like a browser problem.
    /// `qa/browser_managed/run.sh tools` has been red on exactly this for three
    /// weeks on both of its drivers' runs.
    ///
    /// **The falsifier, stated so it can be run:** delete the `create_dir_all`
    /// in `screenshot` and this test goes red on its FIRST assertion — the fake
    /// CLI's `> "$4"` cannot create a file in a directory that is not there, it
    /// exits non-zero, `classify_failure` returns `PlaywrightCliError`, and the
    /// `expect` below panics. Verified by doing it, not by reasoning about it.
    ///
    /// The assertions are separate on purpose (B11): the first is the EFFECT
    /// (the CLI's bytes came back), the second is the state that made it
    /// possible. A single `assert!(a && b)` could not say which half failed.
    ///
    /// This test resolves `$ALEPH_HOME`, so it holds `AlephHomeEnvGuard`; it
    /// also names `browser_state_dir(` literally, which is what makes it
    /// VISIBLE to `browser::home_guard_census` rather than merely compliant
    /// with it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_screenshot_staging_directory_is_created_before_the_cli_writes_into_it() {
        use std::os::unix::fs::PermissionsExt;

        use crate::utils::paths::AlephHomeEnvGuard;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = tempfile::TempDir::new().expect("home");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let staged = super::super::playwright_launch::browser_state_dir("cli-screenshots")
            .expect("resolve the staging dir");
        assert!(!staged.exists(), "start with a fresh staging directory");

        let driver = Arc::new(super::super::screenshot_test_driver(|| {
            // The subprocess receives `-s=<key> screenshot --filename <path>`.
            let cli = tmp.path().join("fake-playwright-cli");
            std::fs::write(&cli, "#!/bin/sh\nprintf 'PNGDATA' > \"$4\"\n").expect("write fake cli");
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake cli");
            PlaywrightCliDriver::new(
                PlaywrightCliConfig {
                    binary_path: Some(cli.to_string_lossy().into_owned()),
                    ..PlaywrightCliConfig::default()
                },
                crate::browser::profile::BrowserRuntimeConfig::default(),
            )
        }));
        let backend = PlaywrightCliBackend::new(
            driver,
            "aleph-unit-screenshot-staging",
            Arc::new(BrowserSsrfGuard::new(SsrfConfig::default())),
            SessionLaunch::headless_default(),
        );

        let shot = backend
            .screenshot("T1", ScreenshotOpts::default())
            .await
            .expect("the staging directory must exist by the time the CLI writes into it");
        assert_eq!(
            shot.png_bytes, b"PNGDATA",
            "the CLI's bytes must come back, not an empty payload"
        );

        assert!(
            staged.is_dir(),
            "the backend must create the staging directory"
        );
        assert!(
            staged
                .read_dir()
                .expect("read staging directory")
                .next()
                .is_none(),
            "the backend must remove the staged screenshot after reading it"
        );
    }

    #[test]
    fn test_target_ref_rejects_coordinates() {
        let result = target_ref(&ActionTarget::Coordinates { x: 0.0, y: 0.0 });
        assert!(matches!(result, Err(BrowserError::ActionFailed(_))));
    }

    #[test]
    fn test_target_ref_accepts_ref() {
        let target = ActionTarget::Ref {
            ref_id: "e42".into(),
        };
        let result = target_ref(&target);
        assert_eq!(result.unwrap(), "e42");
    }

    #[tokio::test]
    async fn test_navigate_rejects_ssrf_blocked_url() {
        let backend = test_backend();
        let result = backend
            .navigate("last", "http://127.0.0.1:8080/secret")
            .await;
        assert!(matches!(result, Err(BrowserError::NavigationFailed(_))));
    }

    #[tokio::test]
    async fn test_emulate_rejects_mcp_only_fields_before_spawn() {
        use crate::browser::types::{ColorScheme, EmulateOptions};
        // color_scheme is an existing-session-only override; the managed backend
        // must reject it up-front (without spawning the CLI) and point to 'user'.
        let backend = test_backend();
        let opts = EmulateOptions {
            color_scheme: Some(ColorScheme::Dark),
            ..Default::default()
        };
        let err = backend.emulate("last", &opts).await.unwrap_err();
        match err {
            BrowserError::ActionFailed(msg) => {
                assert!(msg.contains("existing-session"), "got: {msg}");
            }
            other => panic!("expected ActionFailed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_emulate_rejects_empty_options() {
        use crate::browser::types::EmulateOptions;
        let backend = test_backend();
        let err = backend
            .emulate("last", &EmulateOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(err, BrowserError::ActionFailed(_)));
    }

    #[test]
    fn test_cookie_argv_list_and_mutations() {
        assert_eq!(
            cookie_argv(&CookieOp::List {
                domain: Some("example.com".into()),
                path: None,
            }),
            vec!["cookie-list", "--domain", "example.com"]
        );
        assert_eq!(
            cookie_argv(&CookieOp::Get { name: "sid".into() }),
            vec!["cookie-get", "sid"]
        );
        assert_eq!(
            cookie_argv(&CookieOp::Delete { name: "sid".into() }),
            vec!["cookie-delete", "sid"]
        );
        assert_eq!(cookie_argv(&CookieOp::Clear), vec!["cookie-clear"]);
    }

    #[test]
    fn test_cookie_argv_set_presence_and_value_flags() {
        use crate::browser::types::SameSite;
        // httpOnly true → flag present; secure false → flag omitted; expires &
        // sameSite are value flags.
        let argv = cookie_argv(&CookieOp::Set {
            name: "token".into(),
            value: "abc".into(),
            domain: Some("example.com".into()),
            path: Some("/".into()),
            expires: Some(1_900_000_000),
            http_only: Some(true),
            secure: Some(false),
            same_site: Some(SameSite::Lax),
        });
        assert_eq!(
            argv,
            vec![
                "cookie-set",
                "token",
                "abc",
                "--domain",
                "example.com",
                "--path",
                "/",
                "--expires",
                "1900000000",
                "--httpOnly",
                "--sameSite",
                "Lax",
            ]
        );
        // Minimal set: no optional attributes, secure omitted when None.
        assert_eq!(
            cookie_argv(&CookieOp::Set {
                name: "k".into(),
                value: "v".into(),
                domain: None,
                path: None,
                expires: None,
                http_only: None,
                secure: None,
                same_site: None,
            }),
            vec!["cookie-set", "k", "v"]
        );
    }
}
