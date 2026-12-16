// TUI module: full-screen terminal UI for interactive chat.
//
// Provides the main event loop that integrates terminal events (keyboard, resize),
// gateway events (streaming responses, tool updates), and a 50ms tick for spinner
// animation. Terminal-event routing lives in `keys.rs`, local slash-command
// execution in `commands.rs`, and all rendering in `render.rs`, which splits the
// layout into chat area, input area, status bar, and overlays.

mod app;
mod appearance;
mod appearance_scope;
mod approval;
mod btw_overlay;
mod clipboard;
mod command_tree;
mod commands;
mod config_picker;
mod console_font;
mod directory;
mod event;
mod gateway_error;
mod highlight;
mod interaction;
mod keys;
mod markdown;
mod regions;
mod render;
mod rpc_jobs;
mod shortcuts;
mod slash;
pub mod terminal_font;
mod text_selection;
pub mod theme;
mod tool_output;
mod widgets;

use std::future::Future;
use std::io;
#[cfg(windows)]
use std::io::Write;
use std::pin::Pin;
use std::time::Duration;

use crossterm::{
    event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, DisableLineWrap, EnableLineWrap, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use ratatui::{backend::CrosstermBackend, Terminal};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tui_textarea::TextArea;

use aleph_protocol::browser_live::{
    CLOSED_TOPIC as BROWSER_LIVE_CLOSED_TOPIC, RESOURCE_TOPIC as BROWSER_LIVE_RESOURCE_TOPIC,
};
use aleph_protocol::providers::ProviderListResult;
use aleph_protocol::subagent_tree::TOPIC as SUBAGENT_TREE_TOPIC;
use aleph_protocol::{ClarificationActionResponse, PendingListResponse, StreamEvent};

use aleph_client::{AlephClient, CliConfig, CliError, CliResult};

use app::{Action, AppState, Focus};
use commands::{
    btw_abort_or_close, confirm_provider_pick, dispatch_gateway_text, execute_local_command,
    fetch_gateway_commands, fetch_my_user_id, open_agent_detail, refresh_picker_provider,
    shadowed_gateway_commands, submit_message, AttachMode,
};
use slash::ParsedInput;

/// The status bar's launch model caption, plus what to say in the transcript
/// when that caption is not a model name.
struct ModelCaption {
    caption: String,
    note: Option<String>,
}

/// Resolve the launch caption from a `providers.list` reply.
///
/// Three outcomes, and they used to be one word. `Err(_) => "unknown"` folded
/// "the gateway refused to tell me" into "the gateway has nothing to tell" —
/// and `providers.*` is operator-only, so a member connection takes the refusal
/// branch every single launch and reads a claim about their install that the
/// server never made. Only the `Ok` arm may say anything about what is
/// configured; the other two say what happened to us instead.
fn model_caption(reply: Result<Value, CliError>) -> ModelCaption {
    match reply {
        Ok(result) => default_provider_model(&result).map_or_else(
            || ModelCaption {
                caption: "none".to_string(),
                note: Some(
                    "The gateway reports no default provider model; name one with /providers."
                        .to_string(),
                ),
            },
            |model| ModelCaption {
                caption: model,
                note: None,
            },
        ),
        Err(e) => ModelCaption {
            caption: gateway_error::classify(&e).caption().to_string(),
            note: Some(gateway_error::explain(&e, "the gateway's default model")),
        },
    }
}

/// The default provider's model, read through the shared [`ProviderInfo`].
///
/// The keys used to be poked out of the JSON by hand here (`is_default`,
/// `model`) — the same shape that shipped `aleph providers list` rendering two
/// columns the server has never emitted. Deserialising the contract type makes
/// a rename a compile error on both sides at once.
fn default_provider_model(result: &Value) -> Option<String> {
    let providers = serde_json::from_value::<ProviderListResult>(result.clone())
        .ok()?
        .providers;
    providers
        .iter()
        .find(|p| p.is_default)
        .or_else(|| providers.first())
        .map(|p| p.model.clone())
        .filter(|model| !model.is_empty())
}

/// The first explicit filter replaces the Gateway's receive-all default.
/// Keep every topic this TUI consumes in its startup and reconnect filter.
fn tui_event_subscribe_params() -> Value {
    json!({ "topics": [
        "stream.*",
        aleph_protocol::plan::PLAN_CHANGED_TOPIC,
        directory::TOPIC,
        SUBAGENT_TREE_TOPIC,
        BROWSER_LIVE_RESOURCE_TOPIC,
        BROWSER_LIVE_CLOSED_TOPIC,
    ] })
}

/// Subscribe after connecting. Keep the response payload out of the warning.
async fn subscribe_tui_events(client: &AlephClient) -> CliResult<()> {
    let result = client
        .call::<_, Value>("events.subscribe", Some(tui_event_subscribe_params()))
        .await;
    if result.is_err() {
        tracing::warn!("events.subscribe for TUI topics failed");
    }
    result.map(|_| ())
}

/// Entry point: run the TUI application.
///
/// Sets up the terminal, spawns the event collector, and runs the main loop
/// until the user quits. Terminal is always restored on exit (including panics).
///
/// # Errors
///
/// Returns an error if terminal setup, the gateway handshake, or the main loop fails.
pub async fn run(
    client: AlephClient,
    mut gateway_events: mpsc::Receiver<StreamEvent>,
    config: &CliConfig,
    session_key: Option<String>,
    verbose: bool,
) -> CliResult<()> {
    // 1. Setup terminal
    let mut stdout = io::stdout();
    // Mouse capture must be enabled before raw mode. On Windows, crossterm
    // saves the console-mode snapshot when capture is enabled. Capture is
    // optional: a refused capture only removes
    // mouse affordances, whose keyboard equivalents remain available.
    let mouse = match execute!(stdout, EnableMouseCapture) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("Terminal mouse capture unavailable: {error}");
            false
        }
    };
    enable_raw_mode().inspect_err(|_| {
        let _ = execute!(stdout, DisableMouseCapture);
    })?;
    // Bracketed paste lets the terminal deliver a multi-line paste as one
    // `Event::Paste` instead of a stream of key events (each newline a bare
    // Enter), which would otherwise auto-send the first pasted line. Unix/macOS
    // only — crossterm's Windows console source does not emit paste events, so
    // this is inert (but harmless) there.
    if let Err(error) = execute!(stdout, EnterAlternateScreen) {
        let _ = execute!(stdout, DisableMouseCapture);
        let _ = disable_raw_mode();
        return Err(error.into());
    }
    // Full-width drawing must not wrap at the bottom-right cell and scroll
    // the physical screen. Change output mode only after entering alternate
    // screen: Windows' native fallback then targets its separate buffer.
    // ANSI hosts may share wrap state across buffers; this restores enabled
    // wrap on exit, not an arbitrary pre-existing disabled-wrap setting.
    let terminal_setup = (|| {
        execute!(stdout, DisableLineWrap, EnableBracketedPaste)?;
        let _ = execute!(stdout, crossterm::event::EnableFocusChange);
        #[cfg(windows)]
        {
            // ConPTY translates SGR mouse reports to MouseRecords.
            stdout.write_all(b"\x1b[?1006h")?;
            stdout.flush()?;
        }
        let backend = CrosstermBackend::new(stdout);
        Terminal::new(backend)
    })();
    let mut terminal = terminal_setup.inspect_err(|_| {
        let _ = execute!(io::stdout(), crossterm::event::DisableFocusChange);
        // Attempt each restoration even if a preceding output command fails.
        #[cfg(windows)]
        {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(b"\x1b[?1006l");
            let _ = stdout.flush();
        }
        let _ = execute!(io::stdout(), EnableLineWrap);
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableBracketedPaste);
        let _ = execute!(io::stdout(), DisableMouseCapture);
        let _ = disable_raw_mode();
    })?;

    // 2. Set panic hook to restore terminal on panic
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Disable capture while crossterm's pre-raw console-mode snapshot is
        // still valid; disabling raw mode first can restore the wrong mode on
        // Windows. Disabling capture that was never enabled is harmless.
        let _ = execute!(io::stdout(), DisableMouseCapture);
        let _ = disable_raw_mode();
        #[cfg(windows)]
        {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(b"\x1b[?1006l");
            let _ = stdout.flush();
        }
        let _ = execute!(io::stdout(), EnableLineWrap);
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableBracketedPaste);
        let _ = execute!(io::stdout(), crossterm::cursor::Show);
        original_hook(info);
    }));

    // 3. Fetch model name from gateway, then create AppState and TextArea
    let ModelCaption {
        caption: model_name,
        note: model_caption_note,
    } = model_caption(client.call::<_, Value>("providers.list", None::<()>).await);

    // 3b. Fetch the command palette and inherited mode together.
    let (gateway_commands, catalog) = tokio::join!(
        fetch_gateway_commands(&client),
        commands::fetch_mode_catalog(&client),
    );

    // 3b-ii. This client's own principal id. One call, at startup, because the
    // answer cannot change for the life of a connection — the role and the
    // principal are both fixed by the `connect` handshake. It exists to answer
    // one question: on a shared room session, did somebody ELSE type the
    // message the server just echoed. `None` (older gateway, transport error,
    // or a caller with no principal record) turns the echo off rather than
    // guessing, which is the behaviour this screen had before it existed.
    let my_user_id = fetch_my_user_id(&client).await;

    // An empty key means "not routed yet": the first `agent.run` omits
    // `session_key` entirely and adopts whatever canonical key the gateway
    // reports back. Inventing a key here is what used to strand every keyed RPC
    // this client made.
    let mut state = AppState::new(session_key.clone().unwrap_or_default(), model_name);
    crate::tui::theme::initialize();
    for warning in crate::tui::theme::take_boot_warnings() {
        state.add_system_message(format!("Theme: {warning}"));
    }
    // Before the first draw, and never again: the rendered-line cache bakes
    // the hint wording in (see `AppState::mouse`).
    state.mouse = mouse;
    // Honor the CLI `--verbose` flag from launch, not only the /verbose command.
    state.verbose = verbose;
    // A one-word caption cannot explain itself. When it is not a model name,
    // say once why — the status bar goes on showing the short form.
    if let Some(note) = model_caption_note {
        state.add_system_message(note);
    }
    state.gateway_commands = gateway_commands;
    state.default_mode = catalog.ok().map(|c| c.mode);
    state.my_user_id = my_user_id;
    // `/browser` can only open a viewer when the user opted in explicitly
    // (ALEPH_VIEWER_ENABLED=1 plus trusted origins). A malformed opt-in stays
    // disabled and says so once; the message never echoes the offending value.
    match crate::viewer_launcher::config_from_env() {
        Ok(cfg) => state.viewer_launcher_config = cfg,
        Err(e) => state.add_system_message(format!("Viewer launcher disabled: {e}")),
    }
    // A local command that matches a gateway one makes the gateway one
    // unreachable — this client resolves local first and never falls through.
    // Recorded in the log, not the transcript: the clash is a developer-facing
    // fact and a startup banner about it read as noise to users
    // (see `shadowed_gateway_commands`).
    let shadowed = shadowed_gateway_commands(&state.gateway_commands);
    if !shadowed.is_empty() {
        tracing::info!(
            commands = %shadowed.join(", "),
            "local commands shadow gateway commands"
        );
    }

    state.plan_subscribed(subscribe_tui_events(&client).await.is_ok());

    // 3c. Attach to the named conversation: transcript + the settings that
    // govern it (mode / tier / thinking depth / model / cumulative tokens /
    // memory mode). Reopening a terminal mid-task lands you back where you
    // were; before this, `--session <key>` opened a blank screen and the status
    // bar reported the install defaults over a conversation that had its own.
    if let Some(key) = session_key.as_deref().filter(|k| !k.is_empty()) {
        state.session_key = key.to_owned();
        state.transcript_needs_resync = true;
    }
    let mut textarea = TextArea::default();
    textarea.set_placeholder_text("Type a message... (/ for commands)");

    // 4. Spawn event collector
    let mut term_events = event::spawn_event_collector();

    // 5. Main loop
    let result = main_loop(
        &mut terminal,
        &mut state,
        &mut textarea,
        &client,
        config,
        &mut gateway_events,
        &mut term_events,
    )
    .await;

    // 6. Restore terminal (always, even on error). Release capture before
    // raw mode so Windows crossterm can restore its pre-raw console snapshot.
    // Restore wrap while still on the alternate buffer, not the host buffer.
    let line_wrap_cleanup = execute!(terminal.backend_mut(), EnableLineWrap);
    let capture_and_screen_cleanup = execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableBracketedPaste,
        crossterm::event::DisableFocusChange,
        DisableMouseCapture
    );
    let raw_mode_cleanup = disable_raw_mode();
    line_wrap_cleanup?;
    capture_and_screen_cleanup?;
    raw_mode_cleanup?;
    terminal.show_cursor()?;

    result
}

/// A reconnect attempt in flight, borrowing the client it will rebuild.
type ReconnectAttempt<'a> = Pin<Box<dyn Future<Output = CliResult<()>> + 'a>>;

/// One reconnect attempt, `delay` from now.
///
/// The wait lives INSIDE the future rather than in a second timer beside it, so
/// one object answers both "is an attempt outstanding" and "when does it
/// happen". Two pieces of state would be two things to get out of step, and the
/// failure would be a client that either never retries or retries continuously.
fn reconnect_after<'a>(
    client: &'a AlephClient,
    config: &'a CliConfig,
    delay: Duration,
) -> ReconnectAttempt<'a> {
    Box::pin(async move {
        tokio::time::sleep(delay).await;
        client.reconnect(config).await
    })
}

/// Await the attempt in flight, or never.
///
/// `None` has to be a branch that NEVER fires. A branch that resolved
/// immediately would spin the select at full speed and burn a core for as long
/// as the client is merely connected, which is almost always.
///
/// `select!` drops this wrapper every time another branch wins, and that is
/// safe: the attempt itself lives in `pending` and is only borrowed here, so
/// cancelling loses no progress — including none of the sleep.
async fn awaiting_reconnect<'a>(pending: &mut Option<ReconnectAttempt<'a>>) -> CliResult<()> {
    match pending {
        Some(attempt) => attempt.await,
        None => std::future::pending().await,
    }
}

/// How long to wait before the attempt after a failed one.
///
/// Starts at zero: the first try after a drop goes out immediately, because the
/// common case is a gateway that restarted and is already listening again. The
/// ceiling keeps a long outage from becoming a busy loop while staying short
/// enough that a user who fixes the network does not sit and wait for it.
fn next_backoff(current: Duration) -> Duration {
    const CEILING: Duration = Duration::from_secs(15);
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(CEILING)
    }
}

/// Await the next topic notification, or never when the plane was already
/// claimed elsewhere (`take_topic_events` is one-shot per client). The `None`
/// branch must never resolve — same rule as [`awaiting_reconnect`].
async fn next_topic_event(
    rx: &mut Option<mpsc::Receiver<aleph_client::TopicEvent>>,
) -> Option<aleph_client::TopicEvent> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Whether a pure `Action::Tick` (no gateway/terminal event) needs a redraw.
///
/// A tick that only bumped the spinner counter with nothing on screen
/// depending on it (`has_active_run == false`) changes nothing visible and
/// can skip the draw entirely — the per-message line cache (see
/// `widgets::chat_area::LineCache`) already makes an idle draw cheap, but
/// cheap is not free, and a genuinely idle terminal has no reason to redraw
/// 20 times a second. `connection_state_changed` covers the one other thing
/// a pure tick can affect: the status dot flips on the disconnect/reconnect
/// edge (see the tick handler's own comment on why the edge, not the level,
/// matters).
fn should_redraw_after_tick(has_active_run: bool, connection_state_changed: bool) -> bool {
    has_active_run || connection_state_changed
}

/// The main event loop. Separated from `run()` so terminal restoration
/// happens even if this function returns an error.
/// A lost terminal notification must not leave a run permanently blocking
/// history recovery. The server's identity and phase are the only verdict.
fn recover_missing_terminal(
    state: &mut AppState,
    run: &str,
    report: &aleph_protocol::AgentRunStatusReport,
) {
    if state.current_run.as_deref() != Some(run) || report.run_id != run {
        return;
    }
    if matches!(
        report.phase(),
        aleph_protocol::RunPhase::Completed
            | aleph_protocol::RunPhase::Failed
            | aleph_protocol::RunPhase::Cancelled
    ) {
        state.begin_reattach();
        state.transcript_needs_resync = true;
    }
}

fn enqueue_command_rpc<'a>(
    state: &mut AppState,
    client: &'a AlephClient,
    jobs: &mut rpc_jobs::RpcJobs<'a>,
    scope: &rpc_jobs::RpcScope,
    request: Option<(&'static str, Value)>,
    replay_sequence: &mut u64,
) {
    let Some((method, params)) = request else {
        return;
    };
    let identity = if method == "trace.get" {
        state.transcript_generation = state.transcript_generation.wrapping_add(1);
        *replay_sequence = replay_sequence.wrapping_add(1);
        replay_sequence.to_string()
    } else {
        "list".to_owned()
    };
    let tag = rpc_jobs::RpcTag {
        scope: scope.clone(),
        method,
        identity,
    };
    if !jobs.enqueue(client, tag, Some(params)) {
        state.add_system_message("Request queue is busy; retry the replay command shortly.".into());
    }
}

fn session_options_update_for_session(event: &StreamEvent, state: &mut AppState) -> bool {
    match event {
        StreamEvent::SessionReceiptChanged { .. } => false,
        StreamEvent::SessionUpdated { session_key, .. } if session_key == &state.session_key => {
            state.thinking.invalidate();
            true
        }
        StreamEvent::RunComplete { run_id, .. } | StreamEvent::RunError { run_id, .. } => {
            state.finish_first_mode_run(run_id)
        }
        _ => false,
    }
}

type PlanRead = (rpc_jobs::RpcTag, (u64, u64));

fn finish_history_read(
    state: &mut AppState,
    completed: rpc_jobs::RpcResult,
    plan_read: &mut Option<PlanRead>,
    session_options_refresh_due: bool,
) {
    use aleph_protocol::jsonrpc::{AUTH_REQUIRED, PERMISSION_DENIED, RESOURCE_NOT_FOUND};

    // The loop has checked the connection and session scope. Each read also
    // has a local generation that can change without switching connections.
    let ticket = plan_read
        .take_if(|(tag, _)| tag == &completed.tag)
        .map(|(_, ticket)| ticket)
        .filter(|&ticket| Some(ticket) == state.plan_request());
    let snapshot = completed.tag.method == "session.snapshot";
    let current = if snapshot {
        completed.tag.identity == state.transcript_generation.to_string()
    } else if completed.tag.identity.starts_with("session-options:") {
        !session_options_refresh_due
            && completed.tag.identity
                == format!("session-options:{}", state.session_options_revision)
    } else {
        ticket.is_some()
    };
    if !current || !state.is_connected {
        return;
    }

    let denied = match &completed.result {
        // The first run can adopt a key before its session row exists.
        Err(CliError::Rpc {
            code: RESOURCE_NOT_FOUND,
            ..
        }) => !state.session_is_draft || state.plan.snapshot().is_some(),
        Err(CliError::Rpc {
            code: PERMISSION_DENIED | AUTH_REQUIRED,
            ..
        }) => true,
        _ => false,
    };
    if denied {
        state.directory.invalidate(None);
        state.plan_deleted();
        if snapshot {
            state.transcript_needs_resync = false;
            state.add_system_message("This conversation is no longer available.".into());
        }
        return;
    }
    if let Some(ticket) = ticket {
        let history = completed.result.as_ref().ok().and_then(|value| {
            if snapshot {
                value.get("history")
            } else {
                Some(value)
            }
        });
        state.finish_plan_request(ticket, history);
    }
    if snapshot {
        match completed
            .result
            .and_then(|v| serde_json::from_value(v).map_err(CliError::from))
        {
            Ok(snapshot) => {
                commands::apply_acquired_session(state, snapshot, AttachMode::Replace);
            }
            Err(_) => state.add_system_message(
                "Conversation recovery failed; keeping the current view and retrying.".into(),
            ),
        }
    } else if ticket.is_none() {
        if let Some(snapshot) = completed
            .result
            .ok()
            .and_then(commands::session_options_from_history)
        {
            state.apply_session_options_snapshot(snapshot);
        }
    }
}

async fn main_loop<'c>(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    textarea: &mut TextArea<'_>,
    client: &'c AlephClient,
    config: &'c CliConfig,
    gateway_events: &mut mpsc::Receiver<StreamEvent>,
    term_events: &mut mpsc::Receiver<event::TermEvent>,
) -> CliResult<()> {
    // Owned here rather than passed in: nothing outside this loop reads it, and
    // a parameter that only one caller can supply is a parameter that only
    // spends the argument budget.
    let mut appearance = appearance::Appearance::start(state);
    let mut appearance_commands = appearance::Commands::default();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(50));
    // The topic plane (`{"method":"event"}` frames — `run.subagent_tree` and
    // friends), claimed once. `shared/client` used to drop these frames with a
    // `debug!` line; now they drive the agents panel/overlay live.
    let mut topic_events = client.take_topic_events();
    // At most one reconnect attempt is ever outstanding, and the loop owns the
    // policy: `shared/client` supplies only the mechanism, deliberately, so
    // that a socket cannot come back without this screen learning of it and
    // re-asking the server what is true (see `AlephClient::reconnect`).
    let mut reconnecting: Option<ReconnectAttempt<'c>> = None;
    let mut backoff = Duration::ZERO;
    let mut reported_reconnect_failure = false;
    let mut selection = text_selection::TextSelection::default();
    let mut selection_scope: Option<(String, u64, Focus, ratatui::layout::Rect)> = None;
    let mut copy_task: Option<JoinHandle<Result<(), String>>> = None;
    // Starts `true` so the first frame always draws — never delayed behind a
    // wait for the first event. Cleared right after each draw; only actions
    // that changed something visible set it back to `true` (see
    // `should_redraw_after_tick` for the one arm, `Action::Tick`, that
    // decides for itself instead of redrawing unconditionally).
    let mut needs_redraw = true;
    let mut last_welcome_layout = None;
    let mut rpc_jobs = rpc_jobs::RpcJobs::default();
    let mut continuity = client.stream_continuity();
    let mut recovery_after = std::time::Instant::now();
    let mut run_probe_after = std::time::Instant::now();
    let mut pending_refresh_due = true;
    let mut pending_revision = 0_u64;
    let mut children_refresh_due = true;
    let mut session_options_refresh_due = false;
    let mut children_request = None;
    let mut approval_revision = 0_u64;
    let mut observed_run = state.current_run.clone();
    let mut replay_sequence = 0_u64;
    let mut pending_refresh_after = std::time::Instant::now();
    let mut submissions = std::collections::HashMap::<String, interaction::Submission>::new();
    let mut catalog_request: Option<rpc_jobs::RpcTag> = None;
    let mut modal_scope: Option<rpc_jobs::RpcScope> = None;
    let mut plan_read: Option<PlanRead> = None;
    let mut side_recovery_due = false;
    let mut rpc_scope = rpc_jobs::RpcScope {
        session_key: state.session_key.clone(),
        generation: 0,
    };
    loop {
        if observed_run != state.current_run {
            observed_run = state.current_run.clone();
            approval_revision = approval_revision.wrapping_add(1);
            replay_sequence = replay_sequence.wrapping_add(1);
        }
        if rpc_scope.session_key != state.session_key {
            rpc_scope.session_key.clone_from(&state.session_key);
            rpc_scope.generation = rpc_scope.generation.wrapping_add(1);
            pending_refresh_due = true;
            pending_refresh_after = std::time::Instant::now();
            children_refresh_due = true;
            session_options_refresh_due = false;
            children_request = None;
        }
        if modal_scope.as_ref() != Some(&rpc_scope) {
            state
                .interaction
                .set_context(state.session_key.clone(), rpc_scope.generation);
            modal_scope = Some(rpc_scope.clone());
        }
        state.sync_modal_focus();
        widgets::thinking_picker::poll(state, client, &mut rpc_jobs, &rpc_scope);
        let current_scope = (
            state.session_key.clone(),
            state.transcript_generation,
            state.focus,
            ratatui::layout::Rect::new(0, 0, terminal.size()?.width, terminal.size()?.height),
        );
        if selection_scope.as_ref() != Some(&current_scope) {
            selection.clear();
            selection_scope = Some(current_scope);
        }
        submissions.retain(|_, ticket| ticket.generation == rpc_scope.generation);
        // Settled by the reconnect branch below; read after the select, where
        // `reconnecting` is no longer borrowed.
        let mut reconnect_outcome: Option<CliResult<()>> = None;
        // Draw only when something visible changed since the last frame.
        if needs_redraw {
            // Re-sync on the empty/history boundary, not on every streamed
            // frame. Actual hero geometry remains owned by the renderer; this
            // conservative invalidation also covers terminals too short for it.
            let welcome_layout = !state
                .messages
                .iter()
                .any(|entry| !matches!(entry, app::TranscriptEntry::SystemNotice { .. }));
            if cfg!(windows)
                && last_welcome_layout.is_some_and(|previous| previous != welcome_layout)
            {
                // Native consoles can retain physical cells across this layout
                // change even after widget Clear. Re-sync both sides of the diff
                // once, as on overlay close; never clear ordinary streaming ticks.
                terminal.clear()?;
                terminal.swap_buffers();
            }
            terminal.draw(|f| {
                render::render(f, state, textarea);
                selection.observe(f.buffer_mut(), state.text_selection_area);
                selection.paint(f.buffer_mut());
            })?;
            last_welcome_layout = Some(welcome_layout);
            needs_redraw = false;
        }

        // Wait for next event
        let action = tokio::select! {
            reply = appearance_commands.next() => {
                appearance.finish(state, reply);
                needs_redraw = true;
                Action::None
            }
            Some(()) = appearance.rx.recv() => {
                appearance.reconcile(state).await;
                needs_redraw=true;
                Action::None
            }
            Some(te) = term_events.recv() => {
                let action = match &te {
                    event::TermEvent::Mouse(mouse) => {
                        use crossterm::event::{MouseButton, MouseEventKind};
                        if matches!(mouse.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
                            selection.clear();
                            keys::handle_terminal_event(state, textarea, &te)
                        } else {
                            match selection.mouse(*mouse) {
                                text_selection::MouseOutcome::Ignored => keys::handle_terminal_event(state, textarea, &te),
                                text_selection::MouseOutcome::Consumed => Action::None,
                                text_selection::MouseOutcome::Click { column, row } => keys::handle_terminal_event(
                                    state,
                                    textarea,
                                    &event::TermEvent::Mouse(crossterm::event::MouseEvent {
                                        kind: MouseEventKind::Down(MouseButton::Left),
                                        column,
                                        row,
                                        modifiers: mouse.modifiers,
                                    }),
                                ),
                                text_selection::MouseOutcome::Copy(text) => {
                                    if copy_task.is_none() {
                                        copy_task = Some(tokio::spawn(clipboard::copy_text(text)));
                                    }
                                    Action::None
                                }
                            }
                        }
                    }
                    event::TermEvent::Key(key) => {
                        let copy_key = (key.code == crossterm::event::KeyCode::Insert
                            && key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL))
                            || (key.code == crossterm::event::KeyCode::Char('c')
                                && (key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL)
                                    || key.modifiers.contains(crossterm::event::KeyModifiers::SUPER)));
                        if copy_key && selection.is_selected() {
                            if copy_task.is_none() {
                                if let Some(text) = selection.text() {
                                    copy_task = Some(tokio::spawn(clipboard::copy_text(text)));
                                }
                            }
                            Action::None
                        } else if key.code == crossterm::event::KeyCode::Esc && selection.is_selected() {
                            selection.clear();
                            Action::None
                        } else {
                            selection.clear();
                            keys::handle_terminal_event(state, textarea, &te)
                        }
                    }
                    event::TermEvent::FocusGained=>{appearance.refresh();Action::None}
                    event::TermEvent::Paste(_) | event::TermEvent::Resize => {
                        selection.clear();
                        keys::handle_terminal_event(state, textarea, &te)
                    }
                };
                needs_redraw = true;
                action
            }
            Some(ge) = gateway_events.recv() => {
                // Same reasoning as the terminal branch above: a gateway
                // frame can mutate visible state (e.g. the /btw overlay,
                // the AskUser dialog, a streamed chunk) while returning
                // Action::None.
                needs_redraw = true;
                if matches!(&ge, StreamEvent::AskUser { .. } | StreamEvent::ClarificationEnded { .. }) {
                    pending_revision = pending_revision.wrapping_add(1);
                    pending_refresh_due = true;
                }
                session_options_refresh_due |= session_options_update_for_session(&ge, state);
                let mut action = state.handle_gateway_event(ge);
                // Coalesce a burst: chunks already queued behind this one
                // are state mutations that need ONE draw, not one draw
                // each. Draining costs zero added latency (these events
                // already arrived — nothing is waited for) and collapses a
                // high-rate token stream into far fewer terminal draws. The
                // first frame of a run is unaffected: the loop-top draw
                // fires immediately after this branch either way.
                for _ in 1..rpc_jobs::EVENT_BATCH {
                    let Ok(queued) = gateway_events.try_recv() else { break };
                    if matches!(&queued, StreamEvent::AskUser { .. } | StreamEvent::ClarificationEnded { .. }) {
                        pending_revision = pending_revision.wrapping_add(1);
                        pending_refresh_due = true;
                    }
                    session_options_refresh_due |= session_options_update_for_session(&queued, state);
                    let next = state.handle_gateway_event(queued);
                    if !matches!(next, Action::None) {
                        action = next;
                    }
                }
                action
            }
            Some(topic) = next_topic_event(&mut topic_events) => {
                needs_redraw = true;
                children_refresh_due |= state.handle_topic_event(&topic.topic, topic.data);
                // Coalesce a burst the same way the gateway-event arm does.
                for _ in 1..rpc_jobs::EVENT_BATCH {
                    let Some(rx) = topic_events.as_mut() else { break };
                    match rx.try_recv() {
                        Ok(queued) => children_refresh_due |= state.handle_topic_event(&queued.topic, queued.data),
                        Err(_) => break,
                    }
                }
                Action::None
            }
            _ = tick_interval.tick() => {
                Action::Tick
            }
            copy_result = async {
                match copy_task.as_mut() {
                    Some(task) => Some(task.await),
                    None => std::future::pending().await,
                }
            } => {
                copy_task = None;
                if matches!(copy_result, Some(Err(_)) | Some(Ok(Err(_)))) {
                    state.add_system_message("Clipboard copy failed; no text was reported as copied.".into());
                    needs_redraw = true;
                }
                Action::None
            }
            completed = rpc_jobs.next() => {
                if completed.tag.scope == rpc_scope {
                    match completed.tag.method {
                        "thinking.get" | "thinking.set" | "sessions.patch" | "session.create" if completed.tag.identity.starts_with("thinking-") => {
                            widgets::thinking_picker::finish(state, completed);
                        }
                        "commands.list" if state.is_connected
                            && catalog_request.as_ref() == Some(&completed.tag)
                            && state.directory.catalog_revision().map(|n| n.to_string()).unwrap_or_default() == completed.tag.identity => {
                            let previous = state.palette.as_ref().and_then(|p| p.selected_command());
                            state.replace_commands(completed.result.as_ref().ok().map(command_tree::CommandEntry::parse_from_json).unwrap_or_default());
                            keys::recompute_palette_filter(state);
                            if state.palette.is_some() && previous.is_some() && previous != state.palette.as_ref().and_then(|p| p.selected_command()) {
                                state.close_overlay();
                                state.add_system_message("Commands changed. Reopen the palette.".into());
                            }
                            if !state.gateway_commands.iter().any(|c| c.name == "thinking") {
                                state.thinking = Default::default();
                            }
                        }
                        directory::RPC if state.is_connected => {
                            state.directory.finish_refresh(&completed.tag.identity, completed.result.ok());
                        }
                        "events.subscribe" if state.is_connected => state.plan_subscribed(completed.result.is_ok()),
                        "subagent.tree" => {
                            if let (Some(request), Ok(value)) = (children_request.take(), completed.result) {
                                children_refresh_due |= state.agents.merge_response(&state.session_key, request, value).unwrap_or(false);
                            }
                        }
                        "chat.history" | "session.snapshot" => {
                            if completed.tag.method == "session.snapshot" {
                                recovery_after = std::time::Instant::now() + Duration::from_secs(5);
                            }
                            finish_history_read(state, completed, &mut plan_read, session_options_refresh_due);
                        }
                        "agent.status" => {
                            if let Some(run) = completed.tag.identity.strip_prefix("main:") {
                                if let Ok(value) = completed.result {
                                    if let Ok(report) = serde_json::from_value::<aleph_protocol::AgentRunStatusReport>(value) {
                                        recover_missing_terminal(state, run, &report);
                                    }
                                }
                            } else {
                                let answer = completed.result.and_then(|v| serde_json::from_value(v).map_err(CliError::from));
                                commands::apply_side_question_status(state, &completed.tag.identity, answer);
                            }
                        }
                        "agent.cancel" => {
                            state.add_system_message(if completed.result.is_ok() {
                                "Cancellation requested; waiting for the run to settle.".into()
                            } else {
                                "Cancellation request failed; retry when connected.".into()
                            });
                        }
                        "clarification.resolve" => {
                            if let Some(ticket) = submissions.remove(&completed.tag.identity) {
                                let response = completed
                                    .result
                                    .ok()
                                    .and_then(|v| serde_json::from_value::<ClarificationActionResponse>(v).ok());
                                let effect = state.interaction.acknowledge(&ticket, response.as_ref());
                                if effect != interaction::AckEffect::Ignored {
                                    pending_revision = pending_revision.wrapping_add(1);
                                    pending_refresh_due = true;
                                    pending_refresh_after = std::time::Instant::now();
                                }
                                state.sync_modal_focus();
                            }
                        }
                        "clarification.pending" => {
                            pending_refresh_after = std::time::Instant::now() + Duration::from_secs(5);
                            if completed.tag.identity != pending_revision.to_string() {
                                pending_refresh_due = true;
                                pending_refresh_after = std::time::Instant::now();
                            } else {
                            match completed.result.and_then(|v| serde_json::from_value::<PendingListResponse>(v).map_err(CliError::from)) {
                                Ok(snapshot) => {
                                    let mut keys: std::collections::BTreeSet<String> = state.interaction.question_sessions().into_iter().collect();
                                    keys.insert(state.session_key.clone());
                                    keys.extend(snapshot.pending.iter().map(|p| p.session_key.clone()));
                                    for key in keys {
                                        let pending = snapshot.pending.iter().find(|p| p.session_key == key).cloned();
                                        state.interaction.reconcile_pending(&key, pending);
                                    }
                                    state.sync_modal_focus();
                                }
                                Err(_) => pending_refresh_due = true,
                            }
                            }
                        }
                        "trace.tool_output" => {
                            if let Some(view) = &mut state.tool_output {
                                if completed.tag.identity == format!("{}:{}:{}", view.generation, view.tool_call_id, view.next_offset) {
                                    match completed.result.ok().and_then(|v| serde_json::from_value::<aleph_protocol::ToolOutputPage>(v).ok()) {
                                        Some(page) => view.apply(view.next_offset, page),
                                        None => view.fail(),
                                    }
                                }
                            }
                        }
                        "exec.approval.resolve" => {
                            if state.approval.as_ref().is_some_and(|a| a.id == completed.tag.identity) {
                                if completed.result.is_ok() {
                                    approval_revision = approval_revision.wrapping_add(1);
                                    let key = state.session_key.clone();
                                    state.interaction.retire_approval(&key, &completed.tag.identity);
                                    state.close_approval();
                                } else {
                                    state.add_system_message("Approval submission failed; the pending card is retained for retry.".into());
                                }
                                state.sync_modal_focus();
                            }
                        }
                        "trace.list" => {
                            match completed.result.and_then(|value| serde_json::from_value::<aleph_protocol::AgentTraceListPage>(value).map_err(CliError::from)) {
                                Ok(page) => state.add_system_message(commands::format_replay_list(&page)),
                                Err(_) => state.add_system_message("Replay list could not be loaded. Retry /replay list.".into()),
                            }
                        }
                        "trace.get" => {
                            if completed.tag.identity == replay_sequence.to_string() && state.current_run.is_none() {
                                match completed.result.and_then(|value| serde_json::from_value::<aleph_protocol::AgentTraceReplay>(value).map_err(CliError::from)) {
                                    Ok(replay) => state.load_trace_replay(&replay),
                                    Err(_) => state.add_system_message("Replay could not be loaded; the conversation is retained.".into()),
                                }
                            }
                        }
                        "exec.approvals.pending"
                            if completed.tag.identity == format!("{}:{}", approval_revision, state.current_run.as_deref().unwrap_or_default()) => {
                            if let Ok(snapshot) = completed.result {
                                approval::reconcile_approvals(state, &snapshot);
                            }
                        }
                        _ => {}
                    }
                    needs_redraw = true;
                }
                Action::None
            }
            outcome = awaiting_reconnect(&mut reconnecting) => {
                reconnect_outcome = Some(outcome);
                Action::None
            }
        };

        // A reconnect attempt settled. Handled here rather than inside the
        // select branch because both outcomes need to touch `reconnecting`,
        // which that branch still has borrowed.
        if let Some(outcome) = reconnect_outcome {
            reconnecting = None;
            // A reconnect completing or failing always changes visible
            // state: the status dot flips and/or a system message is
            // appended below.
            needs_redraw = true;
            match outcome {
                Ok(()) => {
                    rpc_scope.generation = rpc_scope.generation.wrapping_add(1);
                    continuity = client.stream_continuity();
                    backoff = Duration::ZERO;
                    state.is_connected = true;
                    appearance.refresh();
                    // Everything on this screen came from a connection that no
                    // longer exists, and it stopped moving at a point nobody
                    // recorded. Rebuild from the server rather than trusting a
                    // transcript with an unknown hole in it — turns can have
                    // completed, and a peer can have spoken, while this client
                    // was away.
                    state.begin_reattach();
                    state.browser_resources.clear_for_reconnect();
                    // Topic receivers survive reconnect. Discard the previous socket's
                    // backlog before subscribing and reading the new baseline.
                    if let Some(rx) = topic_events.as_mut() {
                        for _ in 0..rx.len() {
                            let Ok(queued) = rx.try_recv() else { break };
                            if queued.topic != aleph_protocol::plan::PLAN_CHANGED_TOPIC
                                && queued.topic != directory::TOPIC
                            {
                                state.handle_topic_event(&queued.topic, queued.data);
                            }
                        }
                    }
                    side_recovery_due = true;
                    pending_refresh_due = true;
                    children_refresh_due = true;
                    children_request = None;
                }
                Err(e) => {
                    backoff = next_backoff(backoff);
                    // Said once. A long outage retries every 15 s, and a line
                    // per attempt would bury the transcript the user is still
                    // reading — the status dot already reports the level.
                    if !reported_reconnect_failure {
                        reported_reconnect_failure = true;
                        state.add_system_message(format!(
                            "Reconnect failed ({e}). Still trying; the status dot \
                             turns green when it succeeds."
                        ));
                    }
                    reconnecting = Some(reconnect_after(client, config, backoff));
                }
            }
        }

        // Recovery is a durable due flag: a full worker queue cannot discard
        // it, and an active run is never spliced with an unwatermarked replay.
        if plan_read.as_ref().is_some_and(|(tag, ticket)| {
            tag.scope != rpc_scope || Some(*ticket) != state.plan_request()
        }) {
            plan_read = None;
        }
        if state.is_connected && state.plan_subscription.is_none() {
            rpc_jobs.enqueue(
                client,
                rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "events.subscribe",
                    identity: String::new(),
                },
                Some(tui_event_subscribe_params()),
            );
        }
        if state.is_connected && state.plan_subscription.is_some() && !state.session_key.is_empty()
        {
            if let Some(identity) = state.directory.refresh() {
                rpc_jobs.enqueue(
                    client,
                    rpc_jobs::RpcTag {
                        scope: rpc_scope.clone(),
                        method: directory::RPC,
                        identity,
                    },
                    Some(directory::inspect(&state.session_key)),
                );
            }
        }
        // Refresh the slash palette on the same session/revision boundary as the directory.
        if state.is_connected && state.plan_subscription.is_some() {
            let revision = state.directory.catalog_revision();
            let tag = rpc_jobs::RpcTag {
                scope: rpc_scope.clone(),
                method: "commands.list",
                identity: revision.map(|n| n.to_string()).unwrap_or_default(),
            };
            if catalog_request.as_ref() != Some(&tag) {
                if catalog_request.is_some() {
                    state.replace_commands(Vec::new());
                    keys::recompute_palette_filter(state);
                }
                let mut params = json!({"interface": "tui"});
                if revision.is_some() && !state.session_key.is_empty() {
                    params["session_key"] = json!(state.session_key);
                }
                if rpc_jobs.enqueue(client, tag.clone(), Some(params)) {
                    catalog_request = Some(tag);
                }
            }
        }
        if state.transcript_needs_resync
            && state.plan_subscription.is_some()
            && !state.replaying_trace
            && state.current_run.is_none()
            && !state.session_key.is_empty()
            && state.is_connected
            && std::time::Instant::now() >= recovery_after
        {
            let key = state.session_key.clone();
            let generation = state.transcript_generation;
            let session_options_revision = state.session_options_revision;
            let tag = rpc_jobs::RpcTag {
                scope: rpc_scope.clone(),
                method: "session.snapshot",
                identity: generation.to_string(),
            };
            if rpc_jobs.enqueue_work(
                tag.clone(),
                Box::pin(async move {
                    commands::acquire_session_snapshot(
                        client,
                        key,
                        generation,
                        session_options_revision,
                    )
                    .await
                    .and_then(|s| serde_json::to_value(s).map_err(CliError::from))
                }),
            ) && plan_read.is_none()
            {
                plan_read = state.plan_request().map(|ticket| (tag, ticket));
            }
        }
        // A live run cannot hydrate the transcript. Only read its checklist,
        // reusing the transcript read above whenever one was just dispatched.
        if state.is_connected && !state.session_key.is_empty() && plan_read.is_none() {
            if let Some(ticket) = state.plan_request() {
                let tag = rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "chat.history",
                    identity: format!("plan:{}:{}", ticket.0, ticket.1),
                };
                if rpc_jobs.enqueue(
                    client,
                    tag.clone(),
                    Some(json!({"session_key":state.session_key, "limit":1})),
                ) {
                    plan_read = Some((tag, ticket));
                }
            }
        }
        if (pending_refresh_due || state.spinner_frame.is_multiple_of(100))
            && state.is_connected
            && !state.session_key.is_empty()
            && std::time::Instant::now() >= pending_refresh_after
            && rpc_jobs.enqueue(
                client,
                rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "clarification.pending",
                    identity: pending_revision.to_string(),
                },
                None,
            )
        {
            pending_refresh_due = false;
            pending_refresh_after = std::time::Instant::now() + Duration::from_secs(5);
        }
        if children_refresh_due
            && state.is_connected
            && !state.session_key.is_empty()
            && rpc_jobs.enqueue(
                client,
                rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "subagent.tree",
                    identity: String::new(),
                },
                Some(json!({"root_session": state.session_key})),
            )
        {
            children_refresh_due = false;
            children_request = Some(state.agents.begin_snapshot());
        }
        if side_recovery_due && state.is_connected {
            if let Some(run) = state.btw.active_run_id() {
                if rpc_jobs.enqueue(
                    client,
                    rpc_jobs::RpcTag {
                        scope: rpc_scope.clone(),
                        method: "agent.status",
                        identity: run.into(),
                    },
                    Some(json!({"run_id":run})),
                ) {
                    side_recovery_due = false;
                }
            } else {
                side_recovery_due = false;
            }
        }
        if state.transcript_needs_resync && std::time::Instant::now() >= run_probe_after {
            if let Some(run) = state.current_run.as_deref() {
                if rpc_jobs.enqueue(
                    client,
                    rpc_jobs::RpcTag {
                        scope: rpc_scope.clone(),
                        method: "agent.status",
                        identity: format!("main:{run}"),
                    },
                    Some(json!({"run_id":run})),
                ) {
                    run_probe_after = std::time::Instant::now() + Duration::from_secs(5);
                }
            }
        }

        // Execute action
        if let Some(view) = &mut state.tool_output {
            if view.load_due && view.can_load() {
                let tag = rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "trace.tool_output",
                    identity: format!(
                        "{}:{}:{}",
                        view.generation, view.tool_call_id, view.next_offset
                    ),
                };
                let params = json!({ "session_key": view.session_key, "tool_call_id": view.tool_call_id, "offset": view.next_offset, "limit": tool_output::PAGE_BYTES });
                if rpc_jobs.enqueue(client, tag, Some(params)) {
                    view.load_due = false;
                    view.loading = true;
                }
            }
        }
        if session_options_refresh_due
            && !state.session_key.is_empty()
            && rpc_jobs.enqueue(
                client,
                rpc_jobs::RpcTag {
                    scope: rpc_scope.clone(),
                    method: "chat.history",
                    identity: format!("session-options:{}", state.session_options_revision),
                },
                Some(json!({ "session_key": state.session_key, "limit": 1 })),
            )
        {
            session_options_refresh_due = false;
        }
        match action {
            Action::None => {}
            Action::Quit => {
                break;
            }
            Action::Tick => {
                state.spinner_frame = state.spinner_frame.wrapping_add(1);
                let was_connected = state.is_connected;
                // Reflect the live connection state in the status dot even while
                // idle (no in-flight call). The gateway-event channel never
                // yields None on a WS drop — the client keeps an ownership anchor
                // on the receiver — so the connection's own atomic is the only
                // reliable disconnect signal.
                //
                // The EDGE is what matters, not the level. The moment the
                // socket goes from up to down is the moment everything this
                // screen reconciled against it stops being true, and it is the
                // only moment worth starting a reconnect from — reading the
                // level alone would restart the attempt on every 50 ms tick.
                let live = client.is_connected();
                if live {
                    state.is_connected = true;
                } else if state.is_connected {
                    state.on_disconnected();
                    state.add_system_message(
                        "Connection lost — reconnecting in the background.".to_string(),
                    );
                    backoff = Duration::ZERO;
                    reported_reconnect_failure = false;
                    reconnecting = Some(reconnect_after(client, config, backoff));
                }
                // Poll for pending tool approvals while a run is active. Ask
                // exec tier can park a run waiting on a decision the thin client
                // receives no event for; ~1s cadence (every 20th 50ms tick)
                // keeps the 120s approval window responsive without chatter.
                if state.current_run.is_some() && state.spinner_frame.is_multiple_of(20) {
                    rpc_jobs.enqueue(
                        client,
                        rpc_jobs::RpcTag {
                            scope: rpc_scope.clone(),
                            method: "exec.approvals.pending",
                            identity: format!(
                                "{}:{}",
                                approval_revision,
                                state.current_run.as_deref().unwrap_or_default()
                            ),
                        },
                        None,
                    );
                }
                let latest_continuity = client.stream_continuity();
                if latest_continuity != continuity {
                    continuity = latest_continuity;
                    state.plan_lost();
                    state.directory.invalidate(None);
                    rpc_scope.generation = rpc_scope.generation.wrapping_add(1);
                    state.add_system_message(
                        "Stream continuity changed; recorded conversation and pending requests need recovery.".into()
                    );
                    state.transcript_needs_resync = true;
                    pending_refresh_due = true;
                    children_refresh_due = true;
                    children_request = None;
                    recovery_after = std::time::Instant::now();
                }
                needs_redraw |= should_redraw_after_tick(
                    // `state.dialog` (the AskUser overlay) is OR'd in for the
                    // same reason as `btw`: `StreamEvent::AskUser` is exempt
                    // from the cross-session run-id guard by design (see
                    // `events::run_scoped_id`) so a background/delegated
                    // run's clarification can reach an otherwise-idle screen
                    // — `an_ask_user_from_another_sessions_run_is_still_shown`
                    // exercises exactly this with `current_run` staying
                    // `None` throughout. Its `Action::None` return means the
                    // tick that shows it for the first time has to be the one
                    // that decides to redraw, not some later action.
                    state.current_run.is_some()
                        || state.chat_line_cache.reveal.pending()
                        || state.btw.active_run_id().is_some()
                        || state.dialog.is_some(),
                    state.is_connected != was_connected,
                );
            }

            // -- Chat --
            Action::SendMessage(msg) => {
                submit_message(state, textarea, client, msg).await;
            }
            Action::LocalCommand(slash::LocalCommand::Config(line)) => {
                if line.trim() == "/config" {
                    config_picker::open(state, config_picker::Browse::Root);
                }
                if let Err(error) = appearance_commands.submit(
                    client,
                    &state.session_key,
                    &line,
                    appearance.direct_console(),
                ) {
                    state.add_system_message(format!("/config: {error}"));
                }
                needs_redraw = true;
            }
            Action::LocalCommand(cmd) => {
                let request = execute_local_command(state, textarea, client, cmd).await;
                enqueue_command_rpc(
                    state,
                    client,
                    &mut rpc_jobs,
                    &rpc_scope,
                    request,
                    &mut replay_sequence,
                );
            }
            Action::GatewayCommand(text) => {
                state.ctrl_c_count = 0;

                if !text.is_empty() {
                    state.push_send_history(text.clone());
                }

                // Not `send_to_agent` directly: a `/btw` must reach the
                // overlay instead of the transcript, and that decision has to
                // be made BEFORE anything is echoed into the conversation the
                // side question is supposed to stay out of.
                dispatch_gateway_text(state, client, &text, "Command error").await;
            }
            Action::CancelRun(run_id) => {
                state.chat_line_cache.reveal.flush();
                if !rpc_jobs.enqueue(
                    client,
                    rpc_jobs::RpcTag {
                        scope: rpc_scope.clone(),
                        method: "agent.cancel",
                        identity: run_id.clone(),
                    },
                    Some(json!({ "run_id": run_id })),
                ) {
                    state.add_system_message(
                        "Cancellation already pending or requests busy; retry shortly.".into(),
                    );
                }
            }

            // -- Scrolling --
            Action::ScrollUp(n) => state.scroll_up(n),
            Action::ScrollDown(n) => state.scroll_down(n),
            Action::ScrollToBottom => state.scroll_to_bottom(),

            // -- Folding --
            Action::ToggleRow(id) => state.toggle_tool_expanded(&id),
            Action::ToggleExpandAll => state.toggle_expand_all(),

            // -- Focus --
            Action::FocusInput => {
                state.focus = Focus::Input;
            }
            Action::FocusInputWithChar(ch) => {
                state.focus = Focus::Input;
                // The chat panel handler returned this when a printable key
                // both switched focus AND typed a character; the focus switch
                // would otherwise silently swallow the keystroke. Inserting
                // here (after the focus flip) means the character lands at
                // the cursor in the input textarea instead of vanishing.
                textarea.insert_char(ch);
            }
            Action::FocusChat => {
                state.focus = Focus::Chat;
            }

            // -- Overlays --
            Action::Reconnect => {
                if reconnecting.is_none() && state.current_run.is_none() {
                    reconnecting = Some(reconnect_after(client, config, Duration::ZERO));
                }
            }
            Action::OpenCommandPalette => {
                catalog_request = None;
                state.open_command_palette();
            }
            Action::CloseOverlay => {
                state.close_overlay();
                // A Windows native console can retain cells from a Unicode overlay
                // when the incremental diff crosses wide-character boundaries. A
                // close is the one transition where stale physical cells are
                // unacceptable, so reset the backend and force the next full frame.
                terminal.clear()?;
                terminal.swap_buffers();
                needs_redraw = true;
            }
            Action::PaletteUp => {
                if let Some(palette) = &mut state.palette {
                    if palette.selected > 0 {
                        palette.selected -= 1;
                    }
                }
            }
            Action::PaletteDown => {
                if let Some(palette) = &mut state.palette {
                    if palette.selected + 1 < palette.filtered.len() {
                        palette.selected += 1;
                    }
                }
            }
            Action::PaletteConfirm => {
                if let Some(palette) = state.palette.take() {
                    // The entry names the command; anything the user typed
                    // after it is its argument (`PaletteState::selected_command`).
                    // Without that, the palette could only ever run a command
                    // bare — and it is the only route to one, `/` on an empty
                    // composer opening the palette instead of typing a slash.
                    if let Some(cmd_str) = palette.selected_command() {
                        state.close_overlay();
                        // Parse through our unified parser
                        match slash::parse_input(&cmd_str) {
                            ParsedInput::Local(cmd) => {
                                let request =
                                    execute_local_command(state, textarea, client, cmd).await;
                                enqueue_command_rpc(
                                    state,
                                    client,
                                    &mut rpc_jobs,
                                    &rpc_scope,
                                    request,
                                    &mut replay_sequence,
                                );
                            }
                            ParsedInput::Gateway(text) => {
                                // Same single dispatcher as the typed path —
                                // the palette is a second way to type a
                                // command, not a second set of rules for what
                                // one means.
                                dispatch_gateway_text(state, client, &text, "Command error").await;
                            }
                            ParsedInput::NotSlashCommand => {
                                // Shouldn't happen from palette, but handle gracefully
                            }
                        }
                    } else {
                        state.close_overlay();
                    }
                }
            }

            // -- Dialog --
            // `DialogSelect` is gone: its only producer was the out-of-range
            // branch of the digit key, and an out-of-range digit is now the
            // first character of a typed answer. Moving the highlight is what
            // the arrow keys do, and they mutate `DialogState` in place.
            //
            // A questionnaire leaves the TUI in one write: every staged answer
            // goes out together, guarded by the request and the question it
            // belongs to. A cancel is the same write with a different action,
            // so it can never discard a different questionnaire.
            action @ (Action::SubmitAnswers { .. } | Action::CancelQuestion { .. }) => {
                let session_key = match &action {
                    Action::SubmitAnswers { session_key }
                    | Action::CancelQuestion { session_key } => session_key.clone(),
                    _ => unreachable!(),
                };
                let ticket = if matches!(&action, Action::CancelQuestion { .. }) {
                    state.interaction.cancel_question()
                } else {
                    state.interaction.submit()
                };
                if let Some(ticket) = ticket {
                    if ticket.params.session_key != session_key {
                        // The overlay was replaced while the key was in flight:
                        // the answer belongs to a request that is no longer
                        // displayed, so it is not sent.
                        state.interaction.acknowledge(&ticket, None);
                        continue;
                    }
                    let identity = ticket.rpc_identity();
                    let params = serde_json::to_value(&ticket.params)?;
                    let tag = rpc_jobs::RpcTag {
                        scope: rpc_scope.clone(),
                        method: "clarification.resolve",
                        identity: identity.clone(),
                    };
                    if rpc_jobs.enqueue(client, tag, Some(params)) {
                        submissions.insert(identity, ticket);
                    } else {
                        state.interaction.acknowledge(&ticket, None);
                        state.add_system_message(
                            "Request queue is busy; the answer is retained. Retry shortly.".into(),
                        );
                    }
                    state.sync_modal_focus();
                }
            }

            // -- Tool approval --
            Action::JumpToUser(target) => state.request_sticky_jump(target),
            Action::LoadToolOutput { tool_call_id } => {
                if let Some(view) = &mut state.tool_output {
                    if view.tool_call_id == tool_call_id && view.can_load() {
                        view.load_due = true;
                    }
                }
            }
            Action::ResolveApproval { index } => {
                if let Some(card) = state.approval.as_ref() {
                    if let Some((_, decision)) = card.decisions.get(index) {
                        let tag = rpc_jobs::RpcTag {
                            scope: rpc_scope.clone(),
                            method: "exec.approval.resolve",
                            identity: card.id.clone(),
                        };
                        let params =
                            json!({ "id": card.id, "decision": decision, "resolved_by": "TUI" });
                        if !rpc_jobs.enqueue(client, tag, Some(params)) {
                            state.add_system_message("Approval is already submitting or the request queue is busy; the card is retained.".into());
                        }
                    }
                }
            }

            // -- Side question (`/btw`) --
            Action::BtwAbortOrClose => {
                btw_abort_or_close(state, client).await;
            }
            Action::BtwCopy => {
                // Fire-and-forget: OSC 52 has no reply, so the notice says
                // what was actually done rather than claiming success. Written
                // straight to the terminal rather than into ratatui's buffer —
                // it is a control sequence, not content, and the next frame
                // repaints over nothing.
                let notice = match state.btw.copyable() {
                    Some(answer) => {
                        let sequence = btw_overlay::osc52_clipboard_sequence(answer);
                        use std::io::Write as _;
                        let mut out = io::stdout();
                        if write!(out, "{sequence}").and_then(|()| out.flush()).is_ok() {
                            "Side answer sent to the terminal's clipboard (OSC 52)."
                        } else {
                            "Could not write to the terminal to copy the side answer."
                        }
                    }
                    None => "Nothing to copy yet.",
                };
                state.add_system_message(notice.to_string());
            }

            // -- Session picker --
            Action::SessionPickerUp => {
                if let Some(picker) = &mut state.session_picker {
                    if picker.selected > 0 {
                        picker.selected -= 1;
                    }
                }
            }
            Action::SessionPickerDown => {
                if let Some(picker) = &mut state.session_picker {
                    if picker.selected + 1 < picker.filtered.len() {
                        picker.selected += 1;
                    }
                }
            }
            Action::SessionPickerConfirm => {
                if let Some(key) = state.selected_session_key() {
                    state.close_overlay();
                    state.switch_session(&key);
                    state.transcript_needs_resync = true;
                    pending_refresh_due = true;
                    recovery_after = std::time::Instant::now();
                }
            }

            // -- Agents overlay --
            Action::AgentsUp => {
                if let Some(overlay) = &mut state.agents_overlay {
                    if overlay.selected > 0 {
                        overlay.selected -= 1;
                    }
                }
            }
            Action::AgentsDown => {
                let count = state.agents.nodes().len();
                if let Some(overlay) = &mut state.agents_overlay {
                    if overlay.selected + 1 < count {
                        overlay.selected += 1;
                    }
                }
            }
            Action::AgentsConfirm => {
                open_agent_detail(state, client).await;
            }
            Action::AgentsBack => {
                state.agents_overlay_back();
            }

            // -- Provider picker --
            Action::ProviderPickerUp => {
                if let Some(picker) = &mut state.provider_picker {
                    if picker.selected > 0 {
                        picker.selected -= 1;
                    }
                }
            }
            Action::ProviderPickerDown => {
                if let Some(picker) = &mut state.provider_picker {
                    if picker.selected + 1 < picker.rows.len() {
                        picker.selected += 1;
                    }
                }
            }
            Action::ProviderPickerConfirm => {
                confirm_provider_pick(state, client).await;
            }
            Action::ProviderPickerRefresh => {
                refresh_picker_provider(state, client).await;
            }
        }

        // One scroll decision per iteration, after everything that could have
        // changed the transcript has run — the burst-drain loops above append
        // several rows before returning a single action, so asking per event
        // would ask about states no frame was ever drawn from. See
        // `AppState::settle_scroll` for why it is not eighteen call sites.
        state.settle_scroll();

        // Check quit flag
        if state.should_quit {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod live_acceptance_tests;

#[cfg(test)]
mod theme_picker_tests;
#[cfg(test)]
mod theme_render_tests;

#[cfg(test)]
mod tests {
    use super::{
        model_caption, should_redraw_after_tick, tui_event_subscribe_params, ModelCaption,
    };
    use aleph_client::CliError;
    use aleph_protocol::jsonrpc::{ADMIN_REQUIRED_MESSAGE, AUTH_REQUIRED};
    use aleph_protocol::providers::ProviderInfo;

    #[test]
    fn action_parity_palette_refresh_invalidates_replaced_selection() {
        use super::{command_tree::CommandEntry, keys, AppState};
        let tree = |id| {
            CommandEntry::parse_from_json(
                &serde_json::json!({"commands":[{"name":"alias", "source_type":"plugin", "internal_id":id}]}),
            )
        };
        let mut state = AppState::new("s".into(), "m".into());
        state.replace_commands(tree("a"));
        state.open_command_palette();
        state.palette.as_mut().unwrap().input = "alias".into();
        keys::recompute_palette_filter(&mut state);
        assert_eq!(
            state
                .palette
                .as_ref()
                .unwrap()
                .selected_command()
                .as_deref(),
            Some("/alias")
        );
        state.replace_commands(tree("b"));
        keys::recompute_palette_filter(&mut state);
        assert!(state.palette.is_none());
        state.replace_commands(Vec::new());
        assert!(state.known_gateway_names.contains("alias"));
    }

    #[test]
    fn cwd_command_event_subscription_retains_the_rendered_topics() {
        assert_eq!(
            tui_event_subscribe_params(),
            serde_json::json!({"topics": [
                "stream.*",
                "chat.plan.changed",
                "sessions.directory.changed",
                "run.subagent_tree",
                "browser.live.resource",
                "browser.live.closed",
            ]})
        );
    }

    /// Keep output-mode changes inside the alternate-screen lifetime, including
    /// setup failures and panics. This contract needs no live terminal.
    #[test]
    fn line_wrap_is_scoped_to_the_alternate_screen() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = src.split("#[cfg(test)]").next().unwrap();
        let code: String = production
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let run = code.split("pub async fn run(").nth(1).unwrap();
        let run = run.split("type ReconnectAttempt").next().unwrap();
        let (setup, rest) = run.split_once("let original_hook").unwrap();
        let (panic_hook, rest) = rest.split_once("original_hook(info);").unwrap();
        let cleanup = rest.split("let line_wrap_cleanup").nth(1).unwrap();

        let enter = setup.find("EnterAlternateScreen").unwrap();
        let disable = setup.find("DisableLineWrap").unwrap();
        let terminal = setup.find("Terminal::new(backend)").unwrap();
        assert!(enter < disable && disable < terminal);
        assert!(!setup[..enter].contains("EnableLineWrap"));
        assert!(setup[enter..disable].contains("return Err(error.into());"));

        let failure = setup.split("terminal_setup.inspect_err").nth(1).unwrap();
        for path in [failure, panic_hook, cleanup] {
            assert!(
                path.find("EnableLineWrap").unwrap() < path.find("LeaveAlternateScreen").unwrap(),
                "restore wrap before returning to the host buffer: {path}",
            );
        }
        assert!(failure.contains("DisableMouseCapture"));
        assert!(failure.contains("disable_raw_mode()"));
        // The same failure handler must cover both mode setup and Terminal::new.
        let terminal_setup = setup.split("let terminal_setup =").nth(1).unwrap();
        assert!(terminal_setup.contains("DisableLineWrap"));
        assert!(terminal_setup.contains("EnableBracketedPaste)?;"));
        assert!(terminal_setup.contains("Terminal::new(backend)"));
    }

    /// Build a `providers.list` reply the way the server does — from
    /// `ProviderInfo`, not from a JSON literal written here. A literal would
    /// only prove serde round-trips its own bytes; serialising the contract
    /// type is what makes a wire rename break this test.
    fn reply(rows: Vec<ProviderInfo>) -> Result<serde_json::Value, CliError> {
        Ok(serde_json::json!({ "providers": rows }))
    }

    fn provider(name: &str, models: &[&str], is_default: bool) -> ProviderInfo {
        let info: ProviderInfo = serde_json::from_value(serde_json::json!({
            "name": name,
            "is_default": is_default,
        }))
        .expect("ProviderInfo defaults cover every unset field");
        info.with_models(models.iter().map(|m| (*m).to_string()).collect())
    }

    #[test]
    fn the_caption_is_the_default_provider_s_first_rung() {
        let ModelCaption { caption, note } = model_caption(reply(vec![
            provider("relay", &["fallback-model"], false),
            provider("openai", &["default-model", "second-rung"], true),
        ]));
        assert_eq!(caption, "default-model");
        assert!(note.is_none(), "a plain answer needs no explanation");
    }

    /// "I was refused" and "there is nothing" must not share a caption. The
    /// `providers.*` family is operator-only, so a member takes this branch on
    /// every launch — captioning it like an empty install states something the
    /// server never said.
    #[test]
    fn a_refusal_is_not_an_empty_install() {
        let refused = model_caption(Err(CliError::Rpc {
            data: None,
            code: AUTH_REQUIRED,
            message: ADMIN_REQUIRED_MESSAGE.to_string(),
        }));
        let empty = model_caption(reply(Vec::new()));
        let offline = model_caption(Err(CliError::Timeout("no response in 30s".into())));

        assert_eq!(refused.caption, "restricted");
        assert_eq!(empty.caption, "none");
        assert_eq!(offline.caption, "unavailable");
        // Each of the three non-answers explains itself once in the transcript;
        // the caption alone cannot.
        for outcome in [&refused, &empty, &offline] {
            assert!(outcome.note.is_some(), "{} says nothing", outcome.caption);
        }
        assert!(refused.note.as_ref().unwrap().contains("not an operator"));
        assert!(offline
            .note
            .as_ref()
            .unwrap()
            .contains("no response in 30s"));
    }

    #[test]
    fn tick_with_no_active_run_and_no_connection_change_does_not_redraw() {
        assert!(!should_redraw_after_tick(false, false));
    }

    #[test]
    fn tick_with_an_active_run_redraws_to_animate_the_spinner() {
        assert!(should_redraw_after_tick(true, false));
    }

    #[test]
    fn tick_with_a_connection_state_change_redraws_even_when_idle() {
        assert!(should_redraw_after_tick(false, true));
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::next_backoff;
    use std::time::Duration;

    /// The first attempt after a drop goes out immediately. The common case is
    /// a gateway that restarted and is already listening again, and making that
    /// case wait is making every user wait for the rare one.
    #[test]
    fn the_first_attempt_is_not_delayed() {
        assert_eq!(next_backoff(Duration::ZERO), Duration::from_secs(1));
    }

    /// Doubling, so a long outage is not a busy loop.
    #[test]
    fn each_failure_waits_longer_than_the_last() {
        assert_eq!(next_backoff(Duration::from_secs(1)), Duration::from_secs(2));
        assert_eq!(next_backoff(Duration::from_secs(4)), Duration::from_secs(8));
    }

    /// …to a ceiling, so a user who fixes the network is not left waiting for
    /// an exponent. Unbounded doubling is how a client that "reconnects
    /// automatically" ends up taking ten minutes to notice a server that came
    /// back in ten seconds.
    #[test]
    fn the_wait_stops_growing_at_the_ceiling() {
        assert_eq!(
            next_backoff(Duration::from_secs(10)),
            Duration::from_secs(15)
        );
        assert_eq!(
            next_backoff(Duration::from_secs(15)),
            Duration::from_secs(15)
        );
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use aleph_protocol::jsonrpc::{PERMISSION_DENIED, RESOURCE_NOT_FOUND};
    use rpc_jobs::{RpcResult, RpcScope, RpcTag};

    fn tag(state: &AppState, method: &'static str, identity: String) -> RpcTag {
        RpcTag {
            scope: RpcScope {
                session_key: state.session_key.clone(),
                generation: 1,
            },
            method,
            identity,
        }
    }

    fn denied(tag: RpcTag, code: i32) -> RpcResult {
        RpcResult {
            tag,
            result: Err(CliError::Rpc {
                code,
                message: "unavailable".into(),
                data: None,
            }),
        }
    }

    fn history() -> Value {
        json!({"plan":{"objective":"ship", "items":[], "complete":false}})
    }

    fn loaded() -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        state.plan_subscribed(true);
        state.finish_plan_request(state.plan_request().unwrap(), Some(&history()));
        assert!(state.plan.snapshot().is_some());
        state.plan_lost();
        state
    }

    #[test]
    fn tasks_panel_reattaches_after_same_key_is_accepted_again() {
        let mut state = loaded();
        let stale = state.plan_request().unwrap();
        state.plan_deleted();
        assert_eq!(state.plan_request(), None);
        state.adopt_canonical_session_key("s");
        let next = state.plan_request().expect("fresh authorized history");
        assert_ne!(next.0, stale.0);
        state.finish_plan_request(stale, Some(&history()));
        assert!(state.plan.snapshot().is_none());
        assert_eq!(state.plan_request(), Some(next));
        state.finish_plan_request(next, Some(&history()));
        assert!(state.plan.snapshot().is_some());
        state.adopt_canonical_session_key("s");
        assert_eq!(state.plan_request(), None);
    }

    #[test]
    fn current_session_update_clears_deleted_plan_and_rejects_late_history() {
        let mut state = loaded();
        let update = |key: &str| StreamEvent::SessionUpdated {
            session_key: key.into(),
            origin_channel: None,
            origin_run_id: None,
        };
        assert!(!session_options_update_for_session(
            &update("other"),
            &mut state
        ));
        assert!(session_options_update_for_session(&update("s"), &mut state));
        let ticket = state.plan_request().unwrap();
        let options = tag(
            &state,
            "chat.history",
            format!("session-options:{}", state.session_options_revision),
        );
        finish_history_read(
            &mut state,
            denied(options.clone(), RESOURCE_NOT_FOUND),
            &mut None,
            true,
        );
        assert!(state.plan.snapshot().is_some());
        finish_history_read(
            &mut state,
            RpcResult {
                tag: options.clone(),
                result: Err(CliError::Timeout("late".into())),
            },
            &mut None,
            false,
        );
        assert!(state.plan.snapshot().is_some());
        assert_eq!(Some(ticket), state.plan_request());
        finish_history_read(
            &mut state,
            denied(options, RESOURCE_NOT_FOUND),
            &mut None,
            false,
        );
        state.finish_plan_request(ticket, Some(&history()));
        assert!(state.plan.snapshot().is_none());
        assert!(state.plan_request().is_none());
        assert!(!state.plan.needs_retry());
    }

    #[test]
    fn cwd_command_current_plan_and_reconnect_denials_clear_but_timeouts_retain() {
        for method in ["chat.history", "session.snapshot"] {
            let mut state = loaded();
            let read = state.directory.refresh().unwrap();
            state.directory.finish_refresh(
                &read,
                Some(serde_json::json!({"revision":1,"state":"selected","cwd":"/private"})),
            );
            let request = |state: &AppState| {
                let ticket = state.plan_request().unwrap();
                let id = if method == "session.snapshot" {
                    state.transcript_generation.to_string()
                } else {
                    format!("plan:{}:{}", ticket.0, ticket.1)
                };
                (tag(state, method, id), ticket)
            };
            let (first, ticket) = request(&state);
            let mut pending = Some((first.clone(), ticket));
            let timeout = RpcResult {
                tag: first,
                result: Err(CliError::Timeout("late".into())),
            };
            finish_history_read(&mut state, timeout, &mut pending, false);
            assert!(state.plan.snapshot().is_some());
            assert!(state.plan.needs_retry());
            assert_eq!(state.directory.label(), Some("/private"));
            state.plan_lost();
            let (retry, ticket) = request(&state);
            pending = Some((retry.clone(), ticket));
            finish_history_read(
                &mut state,
                denied(retry, PERMISSION_DENIED),
                &mut pending,
                false,
            );
            assert!(state.plan.snapshot().is_none(), "{method}");
            assert_ne!(state.directory.label(), Some("/private"));
            assert!(!state.plan.needs_retry());
        }
    }

    #[test]
    fn stale_denials_do_not_clear_a_new_generation_or_a_draft() {
        let mut state = loaded();
        let options = tag(
            &state,
            "chat.history",
            format!("session-options:{}", state.session_options_revision),
        );
        let snapshot = tag(
            &state,
            "session.snapshot",
            state.transcript_generation.to_string(),
        );
        let plan = tag(&state, "chat.history", "plan:old".into());
        let mut pending = Some((plan.clone(), state.plan_request().unwrap()));
        state.begin_reattach();
        state.plan_subscribed(true);
        let current = state.plan_request();
        for old in [options, snapshot, plan] {
            finish_history_read(
                &mut state,
                denied(old, RESOURCE_NOT_FOUND),
                &mut pending,
                false,
            );
            assert_eq!(state.plan_request(), current);
            assert!(state.plan.snapshot().is_some());
        }
        state.switch_session("");
        state.select_draft_mode(Some("work".into()));
        state.adopt_canonical_session_key("first-turn");
        let request = tag(&state, "chat.history", "plan:first".into());
        let mut pending = Some((request.clone(), state.plan_request().unwrap()));
        finish_history_read(
            &mut state,
            denied(request, RESOURCE_NOT_FOUND),
            &mut pending,
            false,
        );
        assert!(state.session_is_draft);
        assert_eq!(state.session_knobs().mode, Some("work"));
        state.plan_lost();
        assert!(state.plan_request().is_some());
    }
}

#[cfg(test)]
mod recovery_probe_tests {
    use super::*;
    #[test]
    fn only_a_matching_authoritative_terminal_unblocks_history_recovery() {
        let mut state = AppState::new("s".into(), "m".into());
        state.current_run = Some("r".into());
        let mut report = aleph_protocol::AgentRunStatusReport {
            run_id: "r".into(),
            status: "running".into(),
            ..Default::default()
        };
        recover_missing_terminal(&mut state, "r", &report);
        assert_eq!(state.current_run.as_deref(), Some("r"));
        report.status = "completed".into();
        recover_missing_terminal(&mut state, "other", &report);
        assert_eq!(state.current_run.as_deref(), Some("r"));
        recover_missing_terminal(&mut state, "r", &report);
        assert!(state.current_run.is_none());
        assert!(state.transcript_needs_resync);
    }
}
