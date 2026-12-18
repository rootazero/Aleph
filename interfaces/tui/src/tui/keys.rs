// Terminal/key event handling: maps a `TermEvent` (and, within it, a `KeyEvent`
// plus the current `Focus`) to an `Action` for the main loop to execute.
//
// Extracted from `mod.rs` so the orchestrator file keeps only `run()` +
// `main_loop`. This is the single home for "terminal event -> Action" routing;
// the `event.rs::map_event` gate (KeyEventKind::Press, paste mapping) sits one
// layer earlier and must not be duplicated here.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tui_textarea::{Input, TextArea};

use super::app::{Action, AppState, Focus};
use super::command_tree;
use super::event;
use super::interaction::ModalOwner;
use super::regions::RegionKind;
use super::slash::{self, LocalCommand, ParsedInput};

/// Route a terminal event to an Action based on current focus.
pub(super) fn handle_terminal_event(
    state: &mut AppState,
    textarea: &mut TextArea,
    event: &event::TermEvent,
) -> Action {
    match event {
        event::TermEvent::Key(key) => {
            let mut key = *key;
            if key.code == KeyCode::Char('\x1b') {
                key.code = KeyCode::Esc;
            }
            handle_key_event(state, textarea, key)
        }
        event::TermEvent::FocusGained => {
            state.thinking.invalidate();
            Action::None
        }
        event::TermEvent::Resize => {
            // Terminal resize is handled automatically by ratatui
            Action::None
        }
        event::TermEvent::Paste(_) if state.thinking.open => Action::None,
        event::TermEvent::Paste(text) => {
            if state.focus == Focus::ThemePicker {
                super::config_picker::type_value(state, text);
                return Action::None;
            }
            // Insert a bracketed paste verbatim (multi-line safe) — never route
            // it through the Enter/send path, so a multi-line paste no longer
            // auto-sends its first line.
            if let Some(dialog) = state
                .interaction
                .active_dialog_mut()
                .filter(|_| state.focus == Focus::Dialog)
            {
                dialog.typing = true;
                dialog.input.push_str(text);
                state.sync_modal_focus();
                return Action::None;
            }
            if !matches!(state.focus, Focus::Input | Focus::Chat) {
                return Action::None;
            }
            textarea.insert_str(text);
            Action::None
        }
        event::TermEvent::Mouse(m) => handle_mouse_event(state, *m),
    }
}

/// How far one wheel notch scrolls.
///
/// Three rows is the terminal convention, and it is deliberately not the
/// keyboard's one-row arrow: a wheel notch is a coarser gesture and matching
/// it to a keypress makes the transcript feel stuck.
const WHEEL_LINES: usize = 3;

/// Route a mouse event.
///
/// Only wheel turns and left-button presses do anything. Moves, drags and
/// releases arrive at a high rate and mean nothing to this screen; handling
/// them "just in case" would be arms nothing can be observed to exercise.
///
/// Clicks are hit-tested against the region table the **last frame** built,
/// which is the frame the user was looking at when they clicked — see
/// `regions.rs`. While an overlay owns the screen the transcript underneath
/// is not what the user is aiming at, so clicks are ignored rather than
/// reaching rows the overlay is covering.
fn handle_mouse_event(state: &mut AppState, m: MouseEvent) -> Action {
    if super::widgets::thinking_picker::mouse(&mut state.thinking, m) {
        return Action::None;
    }
    let point = ratatui::layout::Position::new(m.column, m.row);
    if state.mouse
        && state.tasks_panel_visible
        && matches!(state.focus, Focus::Input | Focus::Chat)
        && state.tasks_panel.area.contains(point)
    {
        let page = state.tasks_panel.area.height.saturating_sub(1);
        let step = (WHEEL_LINES as isize).min(page as isize);
        match m.kind {
            MouseEventKind::ScrollUp => state.tasks_panel.scroll(-step),
            MouseEventKind::ScrollDown => state.tasks_panel.scroll(step),
            MouseEventKind::Down(MouseButton::Left) => state.tasks_panel.click(point),
            _ => {}
        }
        return Action::None;
    }
    match m.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let up = matches!(m.kind, MouseEventKind::ScrollUp);
            let wheel_key = KeyEvent::new(
                if up { KeyCode::Up } else { KeyCode::Down },
                KeyModifiers::NONE,
            );
            match state.focus {
                Focus::Input | Focus::Chat => {
                    if up {
                        Action::ScrollUp(WHEEL_LINES)
                    } else {
                        Action::ScrollDown(WHEEL_LINES)
                    }
                }
                Focus::Context => handle_context_key(state, wheel_key),
                Focus::ToolOutput => {
                    if let Some(view) = &mut state.tool_output {
                        view.scroll_by(if up {
                            -(WHEEL_LINES as i16)
                        } else {
                            WHEEL_LINES as i16
                        });
                    }
                    Action::None
                }
                Focus::Btw => {
                    if up {
                        state.btw.scroll_up(WHEEL_LINES as u16)
                    } else {
                        state.btw.scroll_down(WHEEL_LINES as u16)
                    }
                    Action::None
                }
                Focus::Agents => {
                    for _ in 0..WHEEL_LINES {
                        handle_agents_key(state, wheel_key);
                    }
                    Action::None
                }
                Focus::SessionPicker => {
                    for _ in 0..WHEEL_LINES {
                        handle_session_picker_key(state, wheel_key);
                    }
                    Action::None
                }
                Focus::ProviderPicker => {
                    for _ in 0..WHEEL_LINES {
                        handle_provider_picker_key(state, wheel_key);
                    }
                    Action::None
                }
                Focus::ThemePicker => {
                    for _ in 0..WHEEL_LINES {
                        handle_theme_picker_key(state, wheel_key);
                    }
                    Action::None
                }
                Focus::Dialog | Focus::Approval => {
                    // Dialog/approval wheel uses the same Up/Down selection
                    // route as keys; it never answers or aborts by itself.
                    for _ in 0..WHEEL_LINES {
                        match state.displayed_interaction() {
                            Some(ModalOwner::Clarification { .. }) => {
                                handle_dialog_key(state, wheel_key);
                            }
                            Some(ModalOwner::Approval { .. }) => {
                                handle_approval_key(state, wheel_key);
                            }
                            None => break,
                        }
                    }
                    Action::None
                }
                Focus::CommandPalette => {
                    for _ in 0..WHEEL_LINES {
                        handle_palette_key(state, wheel_key);
                    }
                    Action::None
                }
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if !matches!(state.focus, Focus::Input | Focus::Chat) {
                return Action::None;
            }
            match state.regions.hit(m.column, m.row) {
                Some(region) => match region.kind {
                    RegionKind::BackToBottom => Action::ScrollToBottom,
                    RegionKind::ToggleRow => Action::ToggleRow(region.row_id.clone()),
                    RegionKind::JumpToUser => {
                        region.jump.clone().map_or(Action::None, Action::JumpToUser)
                    }
                    RegionKind::StickyUserShield => Action::None,
                },
                None => Action::None,
            }
        }
        _ => Action::None,
    }
}

/// Route a key event to an Action based on current focus.
fn handle_key_event(state: &mut AppState, textarea: &mut TextArea, key: KeyEvent) -> Action {
    if super::widgets::thinking_picker::key(state, key) {
        return Action::None;
    }
    // Overlays own their keys, including cancellation. A closing event must not
    // fall through and cancel an unrelated run or exit the client.
    if !matches!(
        state.focus,
        Focus::Input | Focus::Chat | Focus::Dialog | Focus::Approval
    ) && key.code == KeyCode::Char('c')
        && key.modifiers == KeyModifiers::CONTROL
    {
        return Action::CloseOverlay;
    }
    if key.code != KeyCode::Char('c') || key.modifiers != KeyModifiers::CONTROL {
        state.ctrl_c_count = 0;
    }
    if state.focus == Focus::Input && super::shortcuts::editor_chord(key) {
        let control = key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('c' | 'd' | 'p' | 'j'));
        let empty_palette = key.code == KeyCode::Char('k')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && textarea.lines().len() == 1
            && textarea.lines()[0].is_empty();
        if !control && !empty_palette {
            let mut edit = key;
            if edit
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                if let KeyCode::Char(c) = edit.code {
                    edit.code = KeyCode::Char(c.to_ascii_lowercase());
                }
            }
            return handle_input_key(state, textarea, edit);
        }
    }
    if let Some(action) = handle_global_key(state, textarea, &key) {
        return action;
    }

    // Focus-specific handling
    match state.focus {
        Focus::Input => handle_input_key(state, textarea, key),
        Focus::Chat => handle_chat_key(state, key),
        Focus::CommandPalette => handle_palette_key(state, key),
        Focus::Dialog | Focus::Approval => match state.displayed_interaction() {
            Some(ModalOwner::Clarification { .. }) => {
                let action = handle_dialog_key(state, key);
                state.sync_modal_focus();
                action
            }
            Some(ModalOwner::Approval { .. }) => handle_approval_key(state, key),
            None => Action::None,
        },
        Focus::SessionPicker => handle_session_picker_key(state, key),
        Focus::ProviderPicker => handle_provider_picker_key(state, key),
        Focus::ThemePicker => handle_theme_picker_key(state, key),
        Focus::Btw => handle_btw_key(state, key),
        Focus::Agents => handle_agents_key(state, key),
        Focus::Context => handle_context_key(state, key),
        Focus::ToolOutput => {
            let Some(view) = &mut state.tool_output else {
                return Action::None;
            };
            match key.code {
                KeyCode::Up => view.scroll_by(-1),
                KeyCode::Down => view.scroll_by(1),
                KeyCode::PageUp => view.scroll_by(-20),
                KeyCode::PageDown => view.scroll_by(20),
                KeyCode::Char('n') if view.can_load() => {
                    return Action::LoadToolOutput {
                        tool_call_id: view.tool_call_id.clone(),
                    }
                }
                _ => {}
            }
            Action::None
        }
    }
}

/// Keys for the `/context` overlay: a report, so the only verbs are scroll
/// and close. Esc is handled globally (`Action::CloseOverlay`).
fn handle_context_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Up => state.context_scroll(-1),
        KeyCode::Down => state.context_scroll(1),
        KeyCode::PageUp => state.context_scroll(-10),
        KeyCode::PageDown => state.context_scroll(10),
        _ => {}
    }
    Action::None
}

/// Handle key events when the `/agents` overlay is focused. Two modes share
/// the arrows: list mode moves the selection, detail mode scrolls the
/// transcript. Esc is handled globally (`Action::AgentsBack`).
fn handle_agents_key(state: &mut AppState, key: KeyEvent) -> Action {
    let in_detail = state
        .agents_overlay
        .as_ref()
        .is_some_and(|o| o.detail.is_some());
    match key.code {
        KeyCode::Up if in_detail => {
            state.agents_detail_scroll(-1);
            Action::None
        }
        KeyCode::Down if in_detail => {
            state.agents_detail_scroll(1);
            Action::None
        }
        KeyCode::PageUp if in_detail => {
            state.agents_detail_scroll(-10);
            Action::None
        }
        KeyCode::PageDown if in_detail => {
            state.agents_detail_scroll(10);
            Action::None
        }
        KeyCode::Up => Action::AgentsUp,
        KeyCode::Down => Action::AgentsDown,
        KeyCode::Enter if !in_detail => Action::AgentsConfirm,
        _ => Action::None,
    }
}

/// Handle key events when the `/btw` side-question overlay is focused.
///
/// # Why there are two modes at all
///
/// The overlay owes the user two incompatible things at once: single-letter
/// shortcuts (`c` copy, `p` promote) and a free-text follow-up. A flat key
/// table cannot have both — bind `c` to copy and no follow-up can begin with
/// the letter c. So `composing` decides, and Tab toggles it explicitly in both
/// directions.
///
/// It is deliberately NOT derived from `composer.is_empty()`. That is the
/// shape `DialogState::typing` documents as a defect: clearing the buffer
/// would silently drop the user back into a mode where the next letter they
/// type means something else entirely. Typing an ordinary character in browse
/// mode does flip *into* composing (so "just start typing" works), but nothing
/// ever flips back on its own.
fn handle_btw_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        // Esc backs out one level at a time, and the first level is the
        // draft.
        //
        // A half-written follow-up is unrecoverable once it is gone — this
        // composer has no undo, and the only route back into the overlay
        // (`/btw <question>`) does not restore it. So Esc on a non-empty
        // draft returns to browse and KEEPS the text; a second Esc, now with
        // nothing to lose, aborts or closes. Losing work should take two
        // deliberate keystrokes, not one reflex.
        KeyCode::Esc if state.btw.composing && !state.btw.composer.trim().is_empty() => {
            state.btw.composing = false;
            Action::None
        }
        // Abort while it is answering, close when it is idle. The two are one
        // key because they are one intent — "I am done with this" — and the
        // overlay knows which of them applies.
        KeyCode::Esc => Action::BtwAbortOrClose,

        // Page history. Not text even in compose mode: the composer is a
        // single line the user only ever appends to and backspaces, so
        // horizontal cursor movement has nothing to do, and losing the pager
        // in the mode where you are most likely to want to re-read the answer
        // you are replying to would be the worse trade.
        KeyCode::Left => {
            state.btw.page_left();
            Action::None
        }
        KeyCode::Right => {
            state.btw.page_right();
            Action::None
        }
        KeyCode::Up => {
            state.btw.scroll_up(1);
            Action::None
        }
        KeyCode::Down => {
            state.btw.scroll_down(1);
            Action::None
        }
        KeyCode::PageUp => {
            state.btw.scroll_up(10);
            Action::None
        }
        KeyCode::PageDown => {
            state.btw.scroll_down(10);
            Action::None
        }

        KeyCode::Tab => {
            state.btw.composing = !state.btw.composing;
            Action::None
        }

        KeyCode::Enter => {
            let body = state.btw.composer.trim().to_string();
            if body.is_empty() {
                // Nothing to send. Put them where typing works rather than
                // doing nothing silently.
                state.btw.composing = true;
                return Action::None;
            }
            state.btw.composer.clear();
            // The composer holds a question body, not a command line — so the
            // `/btw` is constructed here rather than tested for. Resolving
            // whether the text "is already a btw" would be a second copy of a
            // predicate this client answers in exactly one place
            // (`commands::dispatch_gateway_text`).
            Action::GatewayCommand(format!("/btw {body}"))
        }

        KeyCode::Backspace if state.btw.composing => {
            state.btw.composer.pop();
            Action::None
        }

        KeyCode::Char(c) if state.btw.composing => {
            state.btw.composer.push(c);
            Action::None
        }
        KeyCode::Char('c') => Action::BtwCopy,
        // Promotion is a request to move this answer INTO the main
        // conversation, which is a boundary crossing the user has to ask for
        // out loud. The key does exactly what typing it would: it sends
        // `/btw promote`. Nothing about what the server then does with it is
        // decided here.
        KeyCode::Char('p') => Action::GatewayCommand("/btw promote".to_string()),
        KeyCode::Char(c) => {
            state.btw.composing = true;
            state.btw.composer.push(c);
            Action::None
        }

        _ => Action::None,
    }
}

/// Handle global key bindings that work regardless of focus.
/// Returns Some(Action) if the key was handled, None to delegate to focus handler.
fn handle_global_key(
    state: &mut AppState,
    textarea: &mut TextArea,
    key: &KeyEvent,
) -> Option<Action> {
    // Ctrl+C: smart cascade
    if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
        if matches!(
            state.displayed_interaction(),
            Some(ModalOwner::Clarification { .. })
        ) {
            state.ctrl_c_count = 0;
            return Some(
                state
                    .interaction
                    .active_cancel_run()
                    .map_or(Action::None, |id| Action::CancelRun(id.to_owned())),
            );
        }
        // If there's an active run, cancel it
        if let Some(run_id) = state.current_run.clone() {
            state.ctrl_c_count = 0;
            return Some(Action::CancelRun(run_id));
        }

        // If input has content, clear it
        let has_content = textarea.lines().iter().any(|line| !line.is_empty());
        if has_content {
            textarea.select_all();
            textarea.delete_char();
            state.ctrl_c_count = 0;
            return Some(Action::None);
        }

        // Otherwise, increment counter and maybe quit
        state.ctrl_c_count += 1;
        if state.ctrl_c_count >= 2 {
            return Some(Action::Quit);
        }
        state.add_system_message("Press Ctrl+C again to quit.".to_string());
        return Some(Action::None);
    }

    let binding = state.shortcuts.lookup(*key);
    if binding.is_some()
        && (!matches!(state.focus, Focus::Chat | Focus::Input)
            || key.kind != crossterm::event::KeyEventKind::Press)
    {
        return None;
    }
    match binding {
        Some("chat.quit") => {
            if textarea.lines().iter().any(|line| !line.is_empty()) {
                state.add_system_message("Save or clear the draft before quitting.".into());
                return Some(Action::None);
            }
            return Some(Action::Quit);
        }
        Some("shell.palette") => return Some(Action::OpenCommandPalette),
        Some("shell.settings") => {
            return Some(Action::LocalCommand(LocalCommand::Config("/config".into())))
        }
        Some("shell.scheme") => {
            use super::theme::{palette, select_theme};
            let next = if palette().is_light() {
                "amber"
            } else {
                "light"
            };
            match select_theme(next) {
                Ok(()) => state.invalidate_rendered_lines(),
                Err(error) => state.add_system_message(error),
            }
            return Some(Action::None);
        }
        Some("shell.reconnect") => return Some(Action::Reconnect),
        Some("chat.expand") => return Some(Action::ToggleExpandAll),
        Some("chat.bottom") => return Some(Action::ScrollToBottom),
        Some(id) if id.starts_with("rpc:") => {
            if textarea.lines().iter().any(|line| !line.is_empty()) || state.current_run.is_some() {
                return Some(Action::None);
            }
            return Some(
                command_tree::CommandEntry::bound_command(&state.gateway_commands, id)
                    .map_or(Action::None, Action::GatewayCommand),
            );
        }
        Some(id) if id != "chat.requests" => {
            if textarea.lines().iter().any(|line| !line.is_empty())
                && matches!(
                    id,
                    "chat.new" | "chat.clear" | "chat.retry" | "chat.undo" | "chat.sessions"
                )
            {
                return Some(Action::None);
            }
            if let Some(word) = id.strip_prefix("chat.") {
                if let ParsedInput::Local(command) = slash::parse_input(&format!("/{word}")) {
                    return Some(Action::LocalCommand(command));
                }
            }
        }
        _ => {}
    }

    // Esc: close the command palette (a purely local overlay). Do NOT dismiss an
    // AskUser dialog — it is backed by a server run parked on a oneshot, so
    // silently closing it would orphan that run with no response. Keep the
    // dialog on screen and force the user to answer (or /stop / Ctrl+C to abort).
    if binding == Some("chat.requests") {
        if let Some(owner) = state
            .interaction
            .hidden_owners()
            .into_iter()
            .find(|owner| match owner {
                ModalOwner::Clarification { session_key, .. }
                | ModalOwner::Approval { session_key, .. } => session_key == &state.session_key,
            })
        {
            state.interaction.reopen(&owner);
            state.sync_modal_focus();
        }
        return Some(Action::None);
    }
    if key.code == KeyCode::Esc {
        if state.focus == Focus::Dialog {
            state.close_overlay();
            return Some(Action::None);
        }
        if state.focus == Focus::ToolOutput {
            return Some(Action::CloseOverlay);
        }
        // The agents overlay is local and two-level: Esc backs out of the
        // detail view before it closes the list (pi's "esc back").
        if state.agents_overlay.is_some() {
            return Some(Action::AgentsBack);
        }
        // The session and provider pickers are local too: nothing on the server
        // is parked on any of them, and neither has sent anything until Enter.
        // The context overlay is a finished report — closing it discards
        // nothing that is not one `/context` away.
        if state.palette.is_some()
            || state.session_picker.is_some()
            || state.provider_picker.is_some()
            || state.theme_picker.is_some()
            || state.context_overlay.is_some()
        {
            return Some(Action::CloseOverlay);
        }
        if state.interaction.active_dialog().is_some() {
            return Some(Action::None);
        }
        // Same for a tool-approval overlay: the run is parked on a decision.
        // Esc must not orphan it — Deny is the safe way out.
        if state.approval.is_some() {
            return Some(Action::None);
        }
        // If in chat focus, return to input
        if state.focus == Focus::Chat {
            return Some(Action::FocusInput);
        }
    }

    None
}

/// Handle key events when the input area is focused.
fn handle_input_key(state: &mut AppState, textarea: &mut TextArea, key: KeyEvent) -> Action {
    match key.code {
        // Ctrl+J: portable newline. Enhanced terminals deliver this as a
        // distinct Char('j')+CONTROL; on terminals that collapse it to a bare
        // Enter it simply behaves like Enter (harmless). The always-works
        // newline is the `\`+Enter continuation handled in the Enter arm below.
        KeyCode::Char('j') if key.modifiers == KeyModifiers::CONTROL => {
            textarea.insert_newline();
            Action::None
        }

        // Enter: insert a newline (Shift/Ctrl held, or `\`-continuation) or send.
        KeyCode::Enter => {
            // Enhanced terminals expose Shift+Enter / Ctrl+Enter as a distinct
            // modifier — treat either as an explicit newline.
            if key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::CONTROL)
            {
                textarea.insert_newline();
                return Action::None;
            }

            // Portable newline for terminals that collapse every Enter to a bare
            // '\r' (Windows Terminal, WSL, plain Terminal.app, SSH): a trailing
            // backslash immediately left of the cursor becomes a newline instead
            // of submitting. Mirrors the Claude Code / hermes-agent convention.
            let tui_textarea::DataCursor(row, col) = textarea.cursor();
            let ends_with_backslash = col > 0
                && textarea
                    .lines()
                    .get(row)
                    .and_then(|line| line.chars().nth(col - 1))
                    == Some('\\');
            if ends_with_backslash {
                textarea.delete_char(); // remove the trailing '\'
                textarea.insert_newline();
                return Action::None;
            }

            // Otherwise: collect text and send.
            let text = textarea.lines().join("\n");
            if text.trim().is_empty() {
                return Action::None;
            }

            // Clear the textarea
            textarea.select_all();
            textarea.delete_char();

            // Check if it's a slash command
            match slash::parse_input(&text) {
                ParsedInput::Local(cmd) => Action::LocalCommand(cmd),
                ParsedInput::Gateway(cmd_text) => Action::GatewayCommand(cmd_text),
                ParsedInput::NotSlashCommand => Action::SendMessage(text),
            }
        }

        // Up arrow: browse history or focus chat
        KeyCode::Up => {
            let lines = textarea.lines();
            if lines.len() > 1 {
                // Multi-line: let textarea handle cursor movement
                textarea.input(Input::from(crossterm::event::Event::Key(key)));
                return Action::None;
            }

            // Single-line: browse input history
            let current_text = lines.first().map_or("", std::string::String::as_str);

            if state.send_history.is_empty() {
                return Action::FocusChat;
            }

            let next_index = match state.history_index {
                None => {
                    if current_text.is_empty() {
                        Some(state.send_history.len() - 1)
                    } else {
                        return Action::FocusChat;
                    }
                }
                Some(idx) => {
                    if idx > 0 {
                        Some(idx - 1)
                    } else {
                        Some(0)
                    }
                }
            };

            if let Some(idx) = next_index {
                state.history_index = Some(idx);
                let history_text = state.send_history.get(idx).cloned().unwrap_or_default();
                textarea.select_all();
                textarea.delete_char();
                textarea.insert_str(&history_text);
            }

            Action::None
        }

        // Down arrow: browse history forward
        KeyCode::Down => {
            let lines = textarea.lines();
            if lines.len() > 1 {
                textarea.input(Input::from(crossterm::event::Event::Key(key)));
                return Action::None;
            }

            if let Some(idx) = state.history_index {
                if idx + 1 < state.send_history.len() {
                    state.history_index = Some(idx + 1);
                    let history_text = state.send_history.get(idx + 1).cloned().unwrap_or_default();
                    textarea.select_all();
                    textarea.delete_char();
                    textarea.insert_str(&history_text);
                } else {
                    // Past the end of history, clear
                    state.history_index = None;
                    textarea.select_all();
                    textarea.delete_char();
                }
            }
            Action::None
        }

        // Paging always moves the transcript; arrows/Home/End still edit the draft.
        KeyCode::PageUp => Action::ScrollUp(20),
        KeyCode::PageDown => Action::ScrollDown(20),

        // Tab: cycle focus
        KeyCode::Tab => Action::FocusChat,

        // '/' at beginning of empty line: open command palette
        KeyCode::Char('/') => {
            let is_empty = textarea.lines().iter().all(std::string::String::is_empty);
            if is_empty {
                Action::OpenCommandPalette
            } else {
                textarea.input(Input::from(crossterm::event::Event::Key(key)));
                Action::None
            }
        }

        // All other keys: forward to textarea
        _ => {
            textarea.input(Input::from(crossterm::event::Event::Key(key)));
            Action::None
        }
    }
}

/// Handle key events when the chat panel is focused.
const fn handle_chat_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        // Scroll up
        KeyCode::Up | KeyCode::Char('k') => Action::ScrollUp(1),
        // Scroll down
        KeyCode::Down | KeyCode::Char('j') => Action::ScrollDown(1),
        // Page up
        KeyCode::PageUp => Action::ScrollUp(20),
        // Page down
        KeyCode::PageDown => Action::ScrollDown(20),
        // Home: scroll to top (large offset)
        KeyCode::Home => Action::ScrollUp(usize::MAX / 2),
        // End: jump to bottom
        KeyCode::End => Action::ScrollToBottom,
        // Tab: return to input
        KeyCode::Tab => Action::FocusInput,
        // Any printable char: switch to input and let user type
        KeyCode::Char(c) => {
            // Don't steal j/k which we handle above
            if c != 'j' && c != 'k' {
                // Returning a bare `FocusInput` here silently dropped the
                // keystroke that triggered the focus switch — the cursor
                // jumped to the textarea but no character appeared. Carry
                // the character in the action so the dispatch loop inserts
                // it after the focus flip.
                state.focus = Focus::Input;
                Action::FocusInputWithChar(c)
            } else {
                Action::None
            }
        }
        _ => Action::None,
    }
}

/// Handle key events when the command palette is focused.
fn handle_palette_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Up => Action::PaletteUp,
        KeyCode::Down => Action::PaletteDown,
        KeyCode::Tab | KeyCode::Enter => {
            let Some(palette) = &state.palette else {
                return Action::PaletteConfirm;
            };
            if let Some(entry) = palette.filtered.get(palette.selected) {
                if entry.label == "/config" {
                    // Only an exact command word can submit edits. Selecting a
                    // search result opens the read-only settings summary.
                    let (head, _) = command_tree::split_palette_input(&palette.input);
                    let line = if head == "config" {
                        format!("/{}", palette.input)
                    } else {
                        "/config".to_owned()
                    };
                    if let ParsedInput::Local(command @ LocalCommand::Config(_)) =
                        slash::parse_input(&line)
                    {
                        state.close_overlay();
                        return Action::LocalCommand(command);
                    }
                    return Action::None;
                }
                if entry.is_namespace {
                    let ns_name = entry
                        .full_command
                        .trim_start_matches('/')
                        .trim()
                        .to_string();
                    state.palette_enter_namespace(&ns_name);
                    return Action::None;
                }
            }
            // Not a namespace — confirm selection
            Action::PaletteConfirm
        }
        KeyCode::Backspace => {
            let is_empty = state.palette.as_ref().is_none_or(|p| p.input.is_empty());
            if is_empty {
                // If inside a namespace, go back one level
                if state.palette_go_back() {
                    return Action::None;
                }
                // At root with empty input — close palette
                Action::CloseOverlay
            } else {
                if let Some(palette) = &mut state.palette {
                    palette.input.pop();
                }
                // Recompute filtered list
                recompute_palette_filter(state);
                Action::None
            }
        }
        KeyCode::Char(' ') => {
            // Space after a namespace name at root level enters it
            if let Some(palette) = &state.palette {
                if palette.namespace_stack.is_empty() && palette.input != "config" {
                    let input = palette.input.clone();
                    if let Some(ns) =
                        command_tree::CommandEntry::find_namespace(&state.gateway_commands, &input)
                    {
                        let ns_name = ns.name.clone();
                        state.palette_enter_namespace(&ns_name);
                        return Action::None;
                    }
                }
            }
            // Normal space character in filter
            if let Some(palette) = &mut state.palette {
                palette.input.push(' ');
            }
            recompute_palette_filter(state);
            Action::None
        }
        KeyCode::Char(c) => {
            if let Some(palette) = &mut state.palette {
                palette.input.push(c);
            }
            recompute_palette_filter(state);
            Action::None
        }
        _ => Action::None,
    }
}

/// Recompute the filtered display entries — and the argument tail — from the
/// current palette input and namespace stack.
///
/// The one place that decides whether a word the user typed is a search term
/// or an argument. The confirm path reads the answer off `palette.args` rather
/// than splitting the input a second time, so the list on screen and the
/// command that runs can never disagree about it.
pub(super) fn recompute_palette_filter(state: &mut AppState) {
    let (stack, input) = match &state.palette {
        Some(p) => (p.namespace_stack.clone(), p.input.clone()),
        None => return,
    };
    let (head, tail) = command_tree::split_palette_input(&input);
    let mut filtered = state.filter_display_entries(&stack, head);
    let mut args = tail.to_string();
    if stack.is_empty()
        && matches!(head, "thinking" | "think")
        && input.contains(char::is_whitespace)
        && state.gateway_commands.iter().any(|c| c.name == head)
    {
        filtered.truncate(1);
        if let Some(view) = state.thinking.available() {
            filtered.extend(
                view.choices
                    .iter()
                    .filter(|v| v.starts_with(&tail.to_ascii_lowercase()))
                    .map(|level| command_tree::DisplayEntry {
                        label: format!("/{head} {level}"),
                        hint: format!("/thinking {level}"),
                        is_namespace: false,
                        full_command: format!("/{head} {level}"),
                    }),
            );
        }
    }
    // Fallback: the head narrowed to nothing, so it was not a command name —
    // treat the whole string as one search term, exactly as before there was
    // a split at all, and carry no arguments.
    if filtered.is_empty() && !args.is_empty() {
        filtered = state.filter_display_entries(&stack, &input);
        args.clear();
    }
    if let Some(palette) = &mut state.palette {
        palette.filtered = filtered;
        palette.selected = 0;
        palette.args = args;
    }
}

/// Handle key events when the dialog is focused.
///
/// A questionnaire is answered in two local steps, so that the request is
/// addressed as a whole and never half-answered:
///
/// * **edit** — one question at a time. Digits move the menu highlight, arrows
///   move it, printable keys build a free-text answer, `Tab` flips between the
///   menu and the buffer, and `Enter` *stages* the answer and moves on. Left
///   and right move between the questions of the questionnaire. Nothing is sent
///   here: staging is local.
/// * **review** — every staged answer on screen, `Enter` submits the whole
///   questionnaire in one write, a left arrow (or `e`) goes back to the
///   highlighted question to change it.
///
/// `Esc` still only hides the overlay; discarding the request is `Ctrl+X`,
/// which the overlay displays, so a hidden questionnaire can be reopened and
/// answered later.
fn handle_dialog_key(state: &mut AppState, key: KeyEvent) -> Action {
    let Some(owner) = state.interaction.active_owner().cloned() else {
        return Action::None;
    };
    let session_key = owner.session_key().to_string();
    // A chord is a command, not text. Ctrl+C / Ctrl+D are already claimed by
    // the global handler; everything else with a modifier must not silently
    // land in the answer buffer.
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    // Discarding the request is a chord of its own, and it is the only key
    // that can throw an answer away: `Esc` hides the overlay, it never
    // discards anything.
    if key.code == KeyCode::Char('x') && key.modifiers == KeyModifiers::CONTROL {
        return Action::CancelQuestion { session_key };
    }
    // The review step has no live buffer: it shows the staged answers.
    if state.interaction.in_review() {
        return handle_review_key(state, key, &session_key);
    }
    if key.code == KeyCode::Enter {
        if let Some(dialog) = state.interaction.active_dialog_mut() {
            if let ParsedInput::Local(command) = slash::parse_input(&dialog.input) {
                if matches!(command, LocalCommand::Theme { .. })
                    || (dialog.typing && matches!(command, LocalCommand::Config(_)))
                {
                    dialog.input.clear();
                    return Action::LocalCommand(command);
                }
            }
        }
    }
    // Moving between the questions of a questionnaire is a local move: it
    // never sends anything, and it never touches another question's draft.
    if plain && !state.interaction.active_dialog().is_some_and(|d| d.typing) {
        match key.code {
            KeyCode::Left => {
                state.interaction.move_question(-1);
                return Action::None;
            }
            KeyCode::Right => {
                state.interaction.move_question(1);
                return Action::None;
            }
            _ => {}
        }
    }
    let Some(dialog) = state.interaction.active_dialog_mut() else {
        return Action::None;
    };
    let mut stage = false;
    match key.code {
        // Tab flips between the menu and a typed answer. Only meaningful when
        // there is a menu to flip away from.
        KeyCode::Tab if dialog.has_quick_pick() => {
            dialog.typing = !dialog.typing;
            Action::None
        }
        // A digit picks the Nth choice of the menu and stages it. In text mode
        // a digit is just a character — that is what makes "3 days" a
        // sendable answer to a three-choice question.
        //
        // A digit PAST the end of the menu is not a pick, so it falls through
        // to the typing arm below rather than being eaten: on a two-choice
        // question, "5 minutes" has to be typeable, and swallowing the leading
        // "5" would silently stage "minutes".
        KeyCode::Char(c)
            if plain
                && !dialog.typing
                && c.is_ascii_digit()
                && c != '0'
                && (c as usize) - ('1' as usize) < dialog.options.len() =>
        {
            dialog.selected = (c as usize) - ('1' as usize);
            if dialog.multi_select {
                dialog.toggle_choice();
            } else {
                stage = true;
            }
            Action::None
        }
        KeyCode::Char(' ') if plain && !dialog.typing && dialog.multi_select => {
            dialog.toggle_choice();
            Action::None
        }
        // Any other printable key is an answer being typed. On a menu question
        // the first one switches modes, so the character is never lost.
        KeyCode::Char(c) if plain => {
            dialog.typing = true;
            dialog.input.push(c);
            Action::None
        }
        KeyCode::Backspace if plain => {
            dialog.input.pop();
            Action::None
        }
        // Arrows drive the menu only. In text mode they do nothing rather than
        // moving a highlight the Enter key is not going to read.
        KeyCode::Up if !dialog.typing => {
            dialog.selected = dialog.selected.saturating_sub(1);
            Action::None
        }
        KeyCode::Down if !dialog.typing => {
            if dialog.selected + 1 < dialog.options.len() {
                dialog.selected += 1;
            }
            Action::None
        }
        // Enter stages the answer of the displayed question. It sends
        // nothing: the questionnaire leaves the TUI from the review step, as
        // one write for the whole request.
        KeyCode::Enter => {
            stage = true;
            Action::None
        }
        _ => Action::None,
    };
    if stage {
        state.interaction.stage_current();
    }
    Action::None
}

/// Handle key events while the review step is on screen.
///
/// The review step shows what will be sent: the highlighted row can be edited
/// again, and `Enter` submits the whole questionnaire in a single write.
fn handle_review_key(state: &mut AppState, key: KeyEvent, session_key: &str) -> Action {
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Up if plain => {
            state.interaction.move_review_cursor(-1);
            Action::None
        }
        KeyCode::Down if plain => {
            state.interaction.move_review_cursor(1);
            Action::None
        }
        // Going back to the highlighted question keeps its staged answer
        // until the user stages a new one.
        KeyCode::Left if plain => {
            state.interaction.edit_review_row();
            Action::None
        }
        KeyCode::Char('e') if plain => {
            state.interaction.edit_review_row();
            Action::None
        }
        KeyCode::Enter if plain => Action::SubmitAnswers {
            session_key: session_key.to_string(),
        },
        _ => Action::None,
    }
}

/// Handle key events when the tool-approval overlay is focused.
///
/// The only exits are the three decisions — there is no dismiss, because a
/// parked Ask-tier run must be resolved (Deny is the safe way out). Mirrors
/// `handle_dialog_key`'s number/arrow/Enter scheme; number keys resolve
/// immediately, arrows move the highlight, Enter confirms the highlight.
fn handle_approval_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        // Number keys select the Nth decision this card actually offers. The
        // offer list can be shorter or longer than the historical three
        // (e.g. a card that includes `allow-always`), so the bound is the
        // live list, not a hardcoded digit.
        KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
            let index = (c as u8 - b'1') as usize;
            if index < state.approval.as_ref().map_or(0, |a| a.decisions.len()) {
                Action::ResolveApproval { index }
            } else {
                Action::None
            }
        }
        KeyCode::Up => {
            if let Some(approval) = &mut state.approval {
                if approval.selected > 0 {
                    approval.selected -= 1;
                }
            }
            Action::None
        }
        KeyCode::Down => {
            if let Some(approval) = &mut state.approval {
                if approval.selected + 1 < approval.decisions.len() {
                    approval.selected += 1;
                }
            }
            Action::None
        }
        KeyCode::Enter => {
            state
                .approval
                .as_ref()
                .map_or(Action::None, |approval| Action::ResolveApproval {
                    index: approval.selected,
                })
        }
        _ => Action::None,
    }
}

/// Handle key events when the session picker is focused.
fn handle_session_picker_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Up => Action::SessionPickerUp,
        KeyCode::Down => Action::SessionPickerDown,
        KeyCode::Enter | KeyCode::Tab => Action::SessionPickerConfirm,
        KeyCode::Backspace => {
            let is_empty = state
                .session_picker
                .as_ref()
                .is_none_or(|p| p.input.is_empty());
            if is_empty {
                // Empty filter — close the picker.
                Action::CloseOverlay
            } else {
                if let Some(picker) = &mut state.session_picker {
                    picker.input.pop();
                }
                state.recompute_session_filter();
                Action::None
            }
        }
        KeyCode::Char(c) => {
            if let Some(picker) = &mut state.session_picker {
                picker.input.push(c);
            }
            state.recompute_session_filter();
            Action::None
        }
        _ => Action::None,
    }
}

/// Navigate local themes and keep application feedback in the overlay.
fn handle_theme_picker_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Up | KeyCode::Down => {
            if let Some(picker) = &mut state.theme_picker {
                let count = picker.names.len();
                if count > 0 {
                    picker.selected = if key.code == KeyCode::Up {
                        (picker.selected + count - 1) % count
                    } else {
                        (picker.selected + 1) % count
                    };
                }
            }
        }
        KeyCode::Enter => return super::config_picker::confirm(state),
        KeyCode::Backspace => super::config_picker::back(state),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            super::config_picker::type_value(state, &c.to_string());
        }
        _ => {}
    }
    Action::None
}

/// Handle key events when the provider/model picker is focused.
///
/// Same scheme as the session picker, with one addition the two levels need:
/// Backspace on an already-empty filter climbs back to the provider level
/// before it closes the overlay, so descending into the wrong provider costs
/// one keystroke rather than a reopen and a re-type.
fn handle_provider_picker_key(state: &mut AppState, key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Up => Action::ProviderPickerUp,
        KeyCode::Down => Action::ProviderPickerDown,
        KeyCode::Enter | KeyCode::Tab => Action::ProviderPickerConfirm,
        // Ctrl+R, not a bare letter: every unmodified character is filter text
        // here, and stealing one would make a provider whose id contains it
        // unreachable by typing.
        KeyCode::Char('r' | 'R') if key.modifiers == KeyModifiers::CONTROL => {
            Action::ProviderPickerRefresh
        }
        KeyCode::Backspace => {
            let is_empty = state
                .provider_picker
                .as_ref()
                .is_none_or(|p| p.input.is_empty());
            if !is_empty {
                if let Some(picker) = &mut state.provider_picker {
                    picker.input.pop();
                }
                state.recompute_provider_filter();
                Action::None
            } else if state.provider_picker_go_back() {
                Action::None
            } else {
                Action::CloseOverlay
            }
        }
        KeyCode::Char(c) => {
            if let Some(picker) = &mut state.provider_picker {
                picker.input.push(c);
            }
            state.recompute_provider_filter();
            Action::None
        }
        _ => Action::None,
    }
}

#[cfg(test)]
// Two complementary test modules live here:
//
// * `palette_key_tests` covers `handle_palette_key`: a regression where the
//   session knobs were readable from the TUI but settable from nowhere
//   because everything typed after the command name was being dropped.
// * `dialog_key_tests` covers `handle_dialog_key`: the modal overlay's
//   free-text / quick-pick / secret path. Before this module existed the
//   overlay was menu-only — a question with no choices had no answerable
//   key at all, and `Esc` is deliberately swallowed for it.
//
// * `provider_key_tests` covers `handle_provider_picker_key`: the one place
//   its scheme departs from the session picker's, which is Backspace climbing
//   a level before it closes.
//
// They are named (not all `mod tests`) so the file keeps several co-existing
// `#[cfg(test)]` modules in one file without Rust complaining.
mod palette_key_tests {
    use super::*;
    use crate::tui::app::PaletteState;
    use crossterm::event::KeyEventKind;

    fn key(c: char) -> KeyEvent {
        KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        }
    }

    /// Type into an open palette, one character at a time, the way a user does.
    fn type_into_palette(state: &mut AppState, text: &str) {
        for c in text.chars() {
            handle_palette_key(state, key(c));
        }
    }

    fn palette_with(text: &str) -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        state.gateway_commands = command_tree::CommandEntry::parse_from_json(
            &serde_json::json!({"commands":[{"name":"think","source_type":"builtin","internal_id":"thinking.select"}]}),
        );
        state.open_command_palette();
        type_into_palette(&mut state, text);
        state
    }

    #[test]
    fn workflow_command_roundtrip_from_gateway_palette() {
        let mut state = AppState::new("s".into(), "m".into());
        state.gateway_commands = command_tree::CommandEntry::parse_from_json(&serde_json::json!({
            "commands": [{"name":"workflow", "hint":"Workflow", "is_namespace":false}]
        }));
        assert_eq!(
            state.gateway_commands[0].param_hint.as_deref(),
            Some("[request | run <name> [input]]")
        );
        for input in [
            "workflow",
            "WoRkFlow   run  MixedCase  原文  ",
            "workflow run",
        ] {
            state.open_command_palette();
            type_into_palette(&mut state, input);
            let line = state.palette.as_ref().unwrap().selected_command().unwrap();
            assert_eq!(
                slash::parse_input(&line),
                ParsedInput::Gateway(format!("/{input}"))
            );
            state.close_overlay();
        }
    }

    #[test]
    fn action_parity_palette_dispatches_every_local_alias() {
        for (word, _) in slash::local_commands() {
            let line = word.trim_start_matches('/');
            let mut state = palette_with(line);
            let action = handle_palette_key(
                &mut state,
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            );
            let expected = slash::parse_input(&format!(
                "/{}",
                aleph_protocol::chat_actions::canonical(line).unwrap()
            ));
            let actual = match action {
                Action::LocalCommand(cmd) => ParsedInput::Local(cmd),
                Action::PaletteConfirm => {
                    slash::parse_input(&state.palette.take().unwrap().selected_command().unwrap())
                }
                other => panic!("{word}: {other:?}"),
            };
            assert_eq!(actual, expected, "{word}");
            use slash::SessionKnob;
            use LocalCommand::*;
            let ParsedInput::Local(command) = actual else {
                panic!("{word}")
            };
            let target = match command {
                Clear => "clear",
                Cwd(_) => "cwd",
                New { .. } => "new",
                Quit => "quit",
                Detail { .. } => "detail",
                Diff { .. } => "diff",
                Verbose => "verbose",
                Help => "help",
                ReplayList if line == "replay" => "replay",
                ReplayList => "replays",
                Usage => "usage",
                Compress { .. } => "compress",
                Stop => "stop",
                Undo => "undo",
                Retry => "retry",
                Tools { .. } => "tools",
                Knob {
                    knob: SessionKnob::ExecTier,
                    ..
                } => "tier",
                Knob {
                    knob: SessionKnob::Mode,
                    ..
                } => "mode",
                Knob {
                    knob: SessionKnob::Memory,
                    ..
                } => "memory-mode",
                Sessions => "sessions",
                Providers { .. } => "providers",
                PickModel { .. } => "pick-model",
                Agents => "agents",
                Todo => "todo",
                Context => "context",
                Config(_) => "config",
                Theme { .. } => "theme",
                Browser { .. } => "browser",
                JumpUser => "jump-user",
                Requests => "requests",
                ToolOutput { .. } => "tool-output",
                other => panic!("{word} reached {other:?}"),
            };
            assert_eq!(Some(target), aleph_protocol::chat_actions::canonical(line));
            eprintln!("TUI_LOCAL {target} {line}");
        }
    }

    #[test]
    fn action_parity_default_shortcuts_reach_their_handlers() {
        use crossterm::event::KeyModifiers as M;
        let mut s = AppState::new("s".into(), "m".into());
        let mut input = TextArea::default();
        for (chord, id) in s.shortcuts.registered() {
            eprintln!("TUI_REGISTER {id} {chord}");
        }
        for (code, mods, expected) in [
            (KeyCode::F(1), M::NONE, "chat.help"),
            (KeyCode::Char('d'), M::CONTROL, "chat.quit"),
            (KeyCode::Char('k'), M::CONTROL, "shell.palette"),
            (KeyCode::Char(','), M::CONTROL, "shell.settings"),
            (KeyCode::Char('k'), M::CONTROL | M::SHIFT, "chat.sessions"),
            (KeyCode::Char('o'), M::CONTROL, "chat.expand"),
            (KeyCode::End, M::CONTROL, "chat.bottom"),
            (KeyCode::Char('j'), M::CONTROL, "chat.newline"),
        ] {
            let event = KeyEvent::new(code, mods);
            let actual = match handle_key_event(&mut s, &mut input, event) {
                Action::LocalCommand(LocalCommand::Help) => "chat.help",
                Action::LocalCommand(LocalCommand::Sessions) => "chat.sessions",
                Action::LocalCommand(LocalCommand::Config(_)) => "shell.settings",
                Action::OpenCommandPalette => "shell.palette",
                Action::ToggleExpandAll => "chat.expand",
                Action::ScrollToBottom => "chat.bottom",
                Action::Quit => "chat.quit",
                Action::None if input.lines().len() == 2 => "chat.newline",
                other => panic!("{expected}: {other:?}"),
            };
            assert_eq!(actual, expected);
            let chord = if actual == "chat.newline" {
                "ctrl+j"
            } else {
                assert_eq!(s.shortcuts.lookup(event), Some(actual));
                s.shortcuts
                    .registered()
                    .find(|(_, id)| *id == actual)
                    .unwrap()
                    .0
            };
            eprintln!("TUI_KEY {actual} {chord}");
        }
        s.current_run = Some("r-1".into());
        assert!(
            matches!(handle_key_event(&mut s, &mut input, KeyEvent::new(KeyCode::Char('c'), M::CONTROL)), Action::CancelRun(id) if id == "r-1")
        );
        eprintln!("TUI_KEY chat.cancel ctrl+c");
    }

    #[test]
    fn action_parity_editor_owns_kill_line_and_rebound_navigation() {
        use shared_ui_logic::prefs::Binding;
        let mut state = AppState::new("s".into(), "m".into());
        let mut input = TextArea::default();
        input.insert_str("abc");
        input.move_cursor(tui_textarea::CursorMove::Jump(0, 1));
        let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
        assert!(matches!(
            handle_key_event(&mut state, &mut input, ctrl('k')),
            Action::None
        ));
        assert_eq!(input.lines(), ["a"]);
        assert_eq!(input.cursor(), (0, 1));
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
            &[("chat.quit".into(), Binding::Key("ctrl+a".into()))].into(),
        );
        assert!(matches!(
            handle_key_event(&mut state, &mut input, ctrl('a')),
            Action::None
        ));
        assert_eq!(input.cursor(), (0, 0));
        assert_eq!(input.lines(), ["a"]);
    }

    #[test]
    fn action_parity_editor_interrupts_idle_ctrl_c_quit() {
        let mut state = AppState::new("s".into(), "m".into());
        let mut input = TextArea::default();
        let mut ctrl = |ch| {
            handle_key_event(
                &mut state,
                &mut input,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL),
            )
        };
        assert!(matches!(ctrl('c'), Action::None));
        assert!(matches!(ctrl('a'), Action::None));
        assert!(matches!(ctrl('c'), Action::None));
        assert!(matches!(ctrl('c'), Action::Quit));
    }

    #[test]
    fn action_parity_editor_owns_combined_modifiers_before_shell_rebinds() {
        use shared_ui_logic::prefs::Binding;
        for (chord, ch, modifiers, selects) in [
            (
                "ctrl+alt+b",
                'b',
                KeyModifiers::CONTROL | KeyModifiers::ALT,
                false,
            ),
            (
                "ctrl+shift+a",
                'a',
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                true,
            ),
            (
                "ctrl+alt+shift+b",
                'b',
                KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
                true,
            ),
        ] {
            let mut state = AppState::new("s".into(), "m".into());
            state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
                &[("shell.settings".into(), Binding::Key(chord.into()))].into(),
            );
            let mut input = TextArea::default();
            input.insert_str("abc");
            let event = KeyEvent::new(KeyCode::Char(ch), modifiers);
            let result = handle_key_event(&mut state, &mut input, event);
            assert_eq!(input.cursor(), (0, 0), "{chord}");
            assert_eq!(
                input.selection_range(),
                selects.then_some(((0, 0), (0, 3))),
                "{chord}"
            );
            assert_eq!(input.lines(), ["abc"]);
            assert!(matches!(result, Action::None));
        }
    }

    #[test]
    fn action_parity_rebound_shell_commands_use_terminal_views() {
        use shared_ui_logic::prefs::Binding;
        let mut state = AppState::new("s".into(), "m".into());
        let mut input = TextArea::default();
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
            &[
                ("shell.scheme".into(), Binding::Key("alt+g".into())),
                ("shell.reconnect".into(), Binding::Key("alt+r".into())),
            ]
            .into(),
        );
        let event = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let was_light = crate::tui::theme::palette().is_light();
        let result = handle_key_event(&mut state, &mut input, event('g'));
        assert!(matches!(result, Action::None));
        assert_ne!(crate::tui::theme::palette().is_light(), was_light);
        assert!(state.theme_picker.is_none());
        handle_key_event(&mut state, &mut input, event('g'));
        assert_eq!(crate::tui::theme::palette().is_light(), was_light);
        assert!(matches!(
            handle_key_event(&mut state, &mut input, event('r')),
            Action::Reconnect
        ));
        assert_eq!(input.lines(), [""]);
        eprintln!("TUI_KEY shell.scheme alt+g");
        eprintln!("TUI_KEY shell.reconnect alt+r");
    }

    #[test]
    fn action_parity_probe_unregistered_composer_shortcuts() {
        let mut state = AppState::new("s".into(), "m".into());
        state.current_run = Some("r-1".into());
        let mut input = TextArea::default();
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            KeyModifiers::ALT | KeyModifiers::SHIFT,
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
        ] {
            for c in ('a'..='z').chain('0'..='9') {
                let event = KeyEvent::new(KeyCode::Char(c), modifiers);
                if state.shortcuts.lookup(event).is_some()
                    || (modifiers == KeyModifiers::CONTROL && matches!(c, 'c' | 'j'))
                {
                    continue;
                }
                let focus = state.focus;
                let result = handle_key_event(&mut state, &mut input, event);
                assert_eq!(state.focus, focus, "unregistered {event:?} changed focus");
                assert!(
                    matches!(result, Action::None),
                    "unregistered {event:?} dispatched {result:?}"
                );
            }
        }
    }

    #[test]
    fn action_parity_rebind_conflict_clear_restore_and_modal_focus() {
        use crate::tui::shortcuts::Shortcuts;
        use shared_ui_logic::prefs::Binding;
        let event = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT);
        for spec in aleph_protocol::chat_actions::catalog(&[]) {
            if spec.id.starts_with("shell.slot.") {
                continue;
            }
            let id = spec.id;
            let binding = Binding::Key("alt+g".into());
            let custom = Shortcuts::resolve(&[(id.clone(), binding.clone())].into());
            if custom.lookup(event).is_none() {
                // Context-only controls never participate in the global keymap.
                assert!(spec.names.is_empty() && !spec.default_keys.is_empty());
                eprintln!("TUI_CONTEXT {id} {}", spec.default_keys[0]);
                continue;
            }
            assert_eq!(custom.lookup(event), Some(id.as_str()));
            let mut state = AppState::new("s".into(), "m".into());
            state.shortcuts = custom;
            let mut input = TextArea::default();
            state.open_command_palette();
            assert!(
                !matches!(
                    handle_key_event(&mut state, &mut input, event),
                    Action::LocalCommand(_)
                        | Action::Quit
                        | Action::Reconnect
                        | Action::ScrollToBottom
                        | Action::ToggleExpandAll
                        | Action::OpenCommandPalette
                ),
                "{id}"
            );
            state.close_overlay();
            if id != "chat.requests" {
                let dispatched = handle_key_event(&mut state, &mut input, event);
                match id.as_str() {
                    "chat.quit" => assert!(matches!(dispatched, Action::Quit)),
                    "shell.palette" => assert!(matches!(dispatched, Action::OpenCommandPalette)),
                    "shell.settings" => assert!(matches!(
                        dispatched,
                        Action::LocalCommand(LocalCommand::Config(_))
                    )),
                    "shell.scheme" => assert!(matches!(dispatched, Action::None)),
                    "shell.reconnect" => assert!(matches!(dispatched, Action::Reconnect)),
                    "chat.expand" => assert!(matches!(dispatched, Action::ToggleExpandAll)),
                    "chat.bottom" => assert!(matches!(dispatched, Action::ScrollToBottom)),
                    _ => {
                        let expected = slash::parse_input(&format!("/{}", spec.names[0]));
                        let Action::LocalCommand(cmd) = dispatched else {
                            panic!("{id}: {dispatched:?}")
                        };
                        assert_eq!(ParsedInput::Local(cmd), expected, "{id}");
                    }
                }
            }
            let other = if id == "chat.help" {
                "chat.quit"
            } else {
                "chat.help"
            };
            let conflict = Shortcuts::resolve(
                &[(id.clone(), binding.clone()), (other.to_string(), binding)].into(),
            );
            assert_eq!(
                conflict
                    .registered()
                    .filter(|(key, _)| key.as_str() == "alt+g")
                    .count(),
                1
            );
            let cleared = Shortcuts::resolve(&[(id.clone(), Binding::Cleared)].into());
            assert!(cleared.registered().all(|(_, owner)| owner != &id));
            let restored = Shortcuts::resolve(&Default::default());
            let chord = restored
                .registered()
                .find(|(_, owner)| *owner == &id)
                .map(|(key, _)| key.clone());
            assert_eq!(
                chord,
                spec.default_keys
                    .first()
                    .map(|s| s.replace("mod+", "ctrl+")),
                "{id}"
            );
            eprintln!("TUI_BINDABLE {id}");
        }
    }

    #[test]
    fn action_parity_saved_plugin_key_needs_the_original_authorized_target() {
        use shared_ui_logic::prefs::Binding;
        let mut state = AppState::new("s".into(), "m".into());
        let mut textarea = TextArea::default();
        let chord = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
            &[("rpc:plugin:demo.run".into(), Binding::Key("ctrl+g".into()))].into(),
        );
        for id in [Some("demo.run"), None, Some("replacement")] {
            let entries = id.map(|id| serde_json::json!({"name":"demo", "source_type":"plugin", "internal_id":id})).into_iter().collect::<Vec<_>>();
            state.replace_commands(command_tree::CommandEntry::parse_from_json(
                &serde_json::json!({"commands":entries}),
            ));
            let action = handle_key_event(&mut state, &mut textarea, chord);
            assert_eq!(
                matches!(action, Action::GatewayCommand(ref line) if line == "/demo"),
                id == Some("demo.run")
            );
        }
    }

    #[test]
    fn action_parity_rebind_conflict_restore_focus_and_quit() {
        use shared_ui_logic::prefs::Binding;
        let mut state = AppState::new("s".into(), "m".into());
        let mut textarea = TextArea::default();
        let chord = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
            &[
                ("chat.help".into(), Binding::Key("ctrl+g".into())),
                ("chat.quit".into(), Binding::Key("ctrl+g".into())),
            ]
            .into(),
        );
        assert!(matches!(
            handle_key_event(&mut state, &mut textarea, chord),
            Action::LocalCommand(LocalCommand::Help)
        ));
        state.open_command_palette();
        assert!(!matches!(
            handle_key_event(&mut state, &mut textarea, chord),
            Action::Quit | Action::LocalCommand(_)
        ));
        state.close_overlay();
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(&Default::default());
        let quit = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        textarea.insert_str("draft");
        assert!(matches!(
            handle_key_event(&mut state, &mut textarea, quit),
            Action::None
        ));
        assert_eq!(textarea.lines()[0], "draft");
        assert!(matches!(
            handle_key_event(&mut state, &mut TextArea::default(), quit),
            Action::Quit
        ));
    }

    #[test]
    fn thinking_picker_routes_bare_and_parameter_commands_locally() {
        for line in [
            "/thinking",
            "/thinking HIGH ",
            "/think 2",
            "/thinking bogus",
        ] {
            assert!(
                matches!(slash::parse_input(line), ParsedInput::Local(_)),
                "{line}"
            );
        }
    }

    #[test]
    fn appearance_config_palette_completes_and_submits_locally() {
        let mut state = palette_with("conf");
        let palette = state.palette.as_ref().unwrap();
        assert_eq!(palette.selected_command().as_deref(), Some("/config"));
        let action =
            handle_palette_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(
            matches!(action, Action::LocalCommand(LocalCommand::Config(line)) if line == "/config")
        );
        assert!(state.palette.is_none());
    }

    #[test]
    fn appearance_config_palette_search_cannot_synthesize_an_edit() {
        let mut state = palette_with("conf theme tui jade");
        let action = handle_palette_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(
            matches!(action, Action::LocalCommand(LocalCommand::Config(line)) if line == "/config")
        );
    }

    #[test]
    fn appearance_config_palette_keeps_arguments_even_with_a_gateway_namespace() {
        let mut state = AppState::new("s".into(), "m".into());
        state.gateway_commands.push(command_tree::CommandEntry {
            identity: Default::default(),
            name: "config".into(),
            hint: String::new(),
            is_namespace: true,
            param_hint: None,
            children: vec![],
            mode_action: None,
        });
        state.open_command_palette();
        let input = "config   font tui family \"JetBrains Mono\"  ";
        type_into_palette(&mut state, input);
        let action = handle_palette_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(
            matches!(action, Action::LocalCommand(LocalCommand::Config(line)) if line == format!("/{input}"))
        );
        assert_eq!(state.focus, Focus::Input);
    }

    #[test]
    fn cwd_command_palette_keeps_the_whole_path() {
        for arg in ["'/w/中文 A'", r"C:\work\hello world", "--reset", "--create"] {
            let state = palette_with(&format!("cwd {arg}"));
            let command = state.palette.unwrap().selected_command().unwrap();
            assert_eq!(command, format!("/cwd {arg}"));
            assert!(matches!(
                slash::parse_input(&command),
                ParsedInput::Local(_)
            ));
        }
    }

    /// The regression this exists for: every session knob was readable from
    /// the TUI and settable from nowhere.
    ///
    /// `/` on an empty composer opens the palette instead of typing a slash,
    /// so the palette is the only route to a slash command — and it ran the
    /// selected entry's bare `full_command`, dropping anything typed after it.
    /// `/think high` therefore reached `parse_input` as `/think`, which prints
    /// the current level and a usage line. Same for `/tier`, `/mode`,
    /// `/memory-mode`, `/tools` and `/compact <instructions>`.
    #[test]
    fn a_value_typed_after_the_command_reaches_the_command() {
        let state = palette_with("think high");
        let palette = state.palette.as_ref().expect("palette open");
        assert_eq!(palette.args, "high");
        assert_eq!(
            palette.selected_command().as_deref(),
            Some("/think high"),
            "the value the user typed must ride along to the parser"
        );
    }

    /// The whole chain for `/providers <query>`, end to end.
    ///
    /// The palette is the only route to a slash command from an empty composer,
    /// so a picker that opens unfiltered no matter what was typed is the same
    /// defect the knobs had. Asserting the parsed command — not the string —
    /// is what makes this cover the split, the confirm path AND the parser
    /// together; any one of the three dropping the tail turns it red.
    #[test]
    fn providers_opens_pre_filtered_from_the_palette() {
        let state = palette_with("providers gpt-5.6");
        let command = state
            .palette
            .as_ref()
            .and_then(PaletteState::selected_command)
            .expect("the exact command name ranks first");
        assert_eq!(
            slash::parse_input(&command),
            ParsedInput::Local(LocalCommand::Providers {
                query: "gpt-5.6".to_string()
            })
        );
    }

    /// Free text after the command survives verbatim, spaces and all — this
    /// is what `/compress [instructions]` is.
    #[test]
    fn multi_word_arguments_survive_intact() {
        let state = palette_with("compress keep the api decisions");
        assert_eq!(
            state
                .palette
                .as_ref()
                .and_then(PaletteState::selected_command)
                .as_deref(),
            Some("/compress keep the api decisions")
        );
    }

    /// With no argument, nothing changes: the bare command runs, as it always
    /// did (and printing the current value is what a bare knob command is for).
    #[test]
    fn a_bare_command_is_unchanged() {
        let state = palette_with("think");
        let palette = state.palette.as_ref().expect("palette open");
        assert!(palette.args.is_empty());
        assert_eq!(palette.selected_command().as_deref(), Some("/think"));
    }

    /// The fallback: when the first word names no command, the whole string
    /// stays one search term and nothing is treated as an argument — so
    /// searching the entries' description text keeps working, and the split
    /// can never produce a worse candidate list than no split at all.
    #[test]
    fn a_first_word_that_names_nothing_is_still_just_a_search() {
        let state = palette_with("zzzznotacommand qqqq");
        let palette = state.palette.as_ref().expect("palette open");
        assert!(
            palette.args.is_empty(),
            "a failed head match must not leave an argument behind"
        );
    }
}

#[cfg(test)]
mod dialog_key_tests {
    use super::*;
    use crate::tui::app::AskDialogView;
    use aleph_protocol::{AskUserOption, AskUserQuestion, PendingClarification};

    const SESSION: &str = "telegram:bot:1:u1";

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// A question that carries its identity: an answer can only be staged and
    /// sent when the request and the question it belongs to are known.
    fn state_with(view: AskDialogView) -> AppState {
        let mut state = AppState::new(SESSION.into(), "m".into());
        state.interaction.offer_question(PendingClarification {
            session_key: SESSION.into(),
            request_id: "r1".into(),
            run_id: "run-1".into(),
            question: view.question.clone(),
            options: view.options.clone(),
            answered: 0,
            questions: vec![AskUserQuestion {
                id: "q1".into(),
                header: None,
                prompt: view.question,
                options: view
                    .options
                    .into_iter()
                    .map(|label| AskUserOption {
                        label,
                        description: None,
                        preview: None,
                    })
                    .collect(),
                multi_select: view.multi_select,
                secret: view.secret,
            }],
        });
        state.sync_modal_focus();
        state
    }

    fn menu() -> AskDialogView {
        AskDialogView {
            question: "Deploy where?".into(),
            options: vec!["staging — shared QA".into(), "prod — live".into()],
            multi_select: false,
            secret: false,
        }
    }

    fn free_text() -> AskDialogView {
        AskDialogView {
            question: "Which language?".into(),
            options: vec![],
            multi_select: false,
            secret: false,
        }
    }

    #[test]
    fn appearance_config_preserves_the_pending_question_and_composer() {
        let mut state = state_with(free_text());
        let owner = state.interaction.active_owner().cloned();
        let mut textarea = TextArea::from(["unsent draft"]);
        let input = " /config bogus  ";
        for c in input.chars() {
            handle_key_event(&mut state, &mut textarea, key(KeyCode::Char(c)));
        }
        let action = handle_key_event(&mut state, &mut textarea, key(KeyCode::Enter));
        assert!(
            matches!(action, Action::LocalCommand(LocalCommand::Config(line)) if line == input)
        );
        assert_eq!(state.interaction.active_owner(), owner.as_ref());
        assert_eq!(state.focus, Focus::Dialog);
        assert!(!state.interaction.in_review());
        assert!(state.interaction.active_dialog().unwrap().input.is_empty());
        assert_eq!(textarea.lines(), &["unsent draft"]);
    }

    #[test]
    fn appearance_config_hidden_draft_is_not_a_direct_submission() {
        let mut state = state_with(menu());
        for c in "/config theme tui jade".chars() {
            handle_dialog_key(&mut state, key(KeyCode::Char(c)));
        }
        handle_dialog_key(&mut state, key(KeyCode::Tab));
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Enter)),
            Action::None
        ));
        assert!(state.interaction.in_review());
    }

    /// The staged value of the only question, as the review step shows it.
    fn staged_value(state: &AppState) -> String {
        state
            .interaction
            .review_rows()
            .first()
            .map(|row| row.value.clone())
            .unwrap_or_default()
    }

    /// The bug this whole path exists to fix. Every key a user could plausibly
    /// press on a free-text question used to resolve to `Action::None`, and
    /// `Esc` is swallowed by the global handler for this overlay, so the only
    /// way out of the modal was killing the process.
    ///
    /// The answer now leaves the overlay in two steps: `Enter` stages it, and
    /// the review step sends it.
    #[test]
    fn a_free_text_question_can_be_answered() {
        let mut state = state_with(free_text());
        for c in "Ελληνικά".chars() {
            assert!(matches!(
                handle_dialog_key(&mut state, key(KeyCode::Char(c))),
                Action::None
            ));
        }
        // Staging is local: nothing is sent while the question is edited.
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Enter)),
            Action::None
        ));
        assert!(state.interaction.in_review());
        assert_eq!(staged_value(&state), "Ελληνικά");
        // The review step sends the whole questionnaire in one write.
        match handle_dialog_key(&mut state, key(KeyCode::Enter)) {
            Action::SubmitAnswers { session_key } => assert_eq!(session_key, SESSION),
            other => panic!("a staged answer must be sendable, got {other:?}"),
        }
    }

    /// Enter on an empty buffer must not stage a blank answer — the server
    /// would take it as the user's free-text reply and unpark the tool with
    /// nothing.
    #[test]
    fn an_empty_buffer_stages_nothing() {
        let mut state = state_with(free_text());
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Enter)),
            Action::None
        ));
        assert!(!state.interaction.in_review());
        handle_dialog_key(&mut state, key(KeyCode::Char(' ')));
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Enter)),
            Action::None
        ));
        assert!(!state.interaction.in_review());
    }

    /// A digit picks the Nth choice of the menu and stages it — it no longer
    /// sends on its own, because the questionnaire is sent once, as a whole.
    #[test]
    fn a_digit_stages_the_choice_it_picks() {
        let mut state = state_with(menu());
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Char('2'))),
            Action::None
        ));
        assert!(state.interaction.in_review());
        assert_eq!(staged_value(&state), "prod — live");
    }

    /// …and the same choice arrives via the arrow route.
    #[test]
    fn arrows_move_the_highlight_and_enter_stages_it() {
        let mut state = state_with(menu());
        handle_dialog_key(&mut state, key(KeyCode::Down));
        assert_eq!(state.interaction.active_dialog().unwrap().selected, 1);
        // Clamped at both ends rather than wrapping.
        handle_dialog_key(&mut state, key(KeyCode::Down));
        assert_eq!(state.interaction.active_dialog().unwrap().selected, 1);
        handle_dialog_key(&mut state, key(KeyCode::Up));
        handle_dialog_key(&mut state, key(KeyCode::Up));
        assert_eq!(state.interaction.active_dialog().unwrap().selected, 0);
        handle_dialog_key(&mut state, key(KeyCode::Enter));
        assert!(state.interaction.in_review());
        assert_eq!(staged_value(&state), "staging — shared QA");
    }

    /// A menu never forbids free text — `ask_user` tells the model not to add
    /// an "other" choice precisely because this exists. Tab reaches it, and a
    /// digit typed there is a character, not a pick: "3 days" must be sendable
    /// as an answer to a three-choice question.
    #[test]
    fn tab_reaches_free_text_from_a_menu_and_digits_become_characters() {
        let mut state = state_with(menu());
        handle_dialog_key(&mut state, key(KeyCode::Tab));
        assert!(state.interaction.active_dialog().unwrap().typing);
        for c in "3 days".chars() {
            handle_dialog_key(&mut state, key(KeyCode::Char(c)));
        }
        assert_eq!(state.interaction.active_dialog().unwrap().input, "3 days");
        handle_dialog_key(&mut state, key(KeyCode::Enter));
        assert_eq!(staged_value(&state), "3 days");
    }

    /// Tab is a no-op where there is no menu to go back to, and must not eat
    /// the mode a free-text question opened in.
    #[test]
    fn tab_cannot_strand_a_free_text_question_in_menu_mode() {
        let mut state = state_with(free_text());
        handle_dialog_key(&mut state, key(KeyCode::Tab));
        assert!(
            state.interaction.active_dialog().unwrap().typing,
            "a question with no menu has nowhere else to be"
        );
    }

    /// A digit PAST the end of the menu is not a pick. It must start a typed
    /// answer instead of being swallowed: on a two-choice question "5 minutes"
    /// has to be sendable, and eating the leading "5" would silently stage
    /// "minutes" — an answer the user never wrote.
    #[test]
    fn a_digit_beyond_the_menu_starts_a_typed_answer() {
        let mut state = state_with(menu());
        for c in "5 minutes".chars() {
            handle_dialog_key(&mut state, key(KeyCode::Char(c)));
        }
        assert!(state.interaction.active_dialog().unwrap().typing);
        assert_eq!(
            state.interaction.active_dialog().unwrap().input,
            "5 minutes"
        );
        handle_dialog_key(&mut state, key(KeyCode::Enter));
        assert_eq!(staged_value(&state), "5 minutes");
    }

    #[test]
    fn backspace_deletes_the_last_character() {
        let mut state = state_with(free_text());
        for c in "ab".chars() {
            handle_dialog_key(&mut state, key(KeyCode::Char(c)));
        }
        handle_dialog_key(&mut state, key(KeyCode::Backspace));
        assert_eq!(state.interaction.active_dialog().unwrap().input, "a");
    }

    /// A chord is a command, not text. Without this guard every unclaimed
    /// Ctrl-key would silently deposit its letter into the answer.
    #[test]
    fn a_modified_key_never_lands_in_the_buffer() {
        let mut state = state_with(free_text());
        handle_dialog_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        );
        handle_dialog_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT),
        );
        assert!(state.interaction.active_dialog().unwrap().input.is_empty());
    }

    /// Discarding the request is a chord of its own, and it is the only key
    /// that throws an answer away: `Esc` only hides the overlay.
    #[test]
    fn action_parity_ctrl_x_cancels_the_questionnaire() {
        let mut state = state_with(menu());
        let owner = state.interaction.hide_active().unwrap();
        state.sync_modal_focus();
        let mut input = TextArea::default();
        let request = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert_eq!(state.shortcuts.lookup(request), Some("chat.requests"));
        handle_key_event(&mut state, &mut input, request);
        assert_eq!(state.interaction.active_owner(), Some(&owner));
        eprintln!("TUI_KEY chat.requests ctrl+p");
        state.interaction.hide_active().unwrap();
        state.sync_modal_focus();
        state.shortcuts = crate::tui::shortcuts::Shortcuts::resolve(
            &[(
                "chat.requests".into(),
                shared_ui_logic::prefs::Binding::Key("alt+g".into()),
            )]
            .into(),
        );
        handle_key_event(&mut state, &mut input, request);
        assert!(state.interaction.active_owner().is_none());
        handle_key_event(
            &mut state,
            &mut input,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT),
        );
        assert_eq!(state.interaction.active_owner(), Some(&owner));
        match handle_key_event(
            &mut state,
            &mut input,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        ) {
            Action::CancelQuestion { session_key } => assert_eq!(session_key, SESSION),
            other => panic!("the cancel chord must be routed, got {other:?}"),
        }
        eprintln!("TUI_KEY chat.dismiss-request ctrl+x");
    }

    /// The review step is the only place a questionnaire is sent: `Enter`
    /// there submits, and it is a single action, not one write per question.
    #[test]
    fn the_review_step_submits_the_whole_questionnaire() {
        let mut state = state_with(menu());
        handle_dialog_key(&mut state, key(KeyCode::Char('1')));
        assert!(state.interaction.in_review());
        match handle_dialog_key(&mut state, key(KeyCode::Enter)) {
            Action::SubmitAnswers { session_key } => assert_eq!(session_key, SESSION),
            other => panic!("the review step must submit, got {other:?}"),
        }
    }

    /// Going back from the review step keeps the staged answer and lets the
    /// user change it: the answer is staged again only when they press
    /// `Enter` on the question.
    #[test]
    fn the_review_step_can_go_back_to_the_question() {
        let mut state = state_with(menu());
        handle_dialog_key(&mut state, key(KeyCode::Char('1')));
        assert!(state.interaction.in_review());
        assert!(matches!(
            handle_dialog_key(&mut state, key(KeyCode::Left)),
            Action::None
        ));
        assert!(!state.interaction.in_review());
        assert_eq!(state.interaction.active_dialog().unwrap().selected, 0);
    }
}

#[cfg(test)]
mod provider_key_tests {
    use super::*;
    use crate::tui::app::sample_catalog_entry;

    fn opened() -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        state.open_provider_picker(
            vec![sample_catalog_entry("openai", &["gpt-5.6", "gpt-5.6-luna"])],
            String::new(),
        );
        state
    }

    fn press(state: &mut AppState, code: KeyCode) -> Action {
        handle_provider_picker_key(state, KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Typing narrows, Backspace widens. The rows have to move with the filter
    /// on every keystroke, because the row a bare Enter selects is whatever the
    /// last keystroke left at the top.
    #[test]
    fn typing_and_deleting_both_recompute_the_rows() {
        let mut state = opened();
        for c in "luna".chars() {
            press(&mut state, KeyCode::Char(c));
        }
        let picker = state.provider_picker.as_ref().unwrap();
        assert_eq!(picker.input, "luna");
        assert_eq!(picker.rows.len(), 1);

        press(&mut state, KeyCode::Backspace);
        assert_eq!(state.provider_picker.as_ref().unwrap().input, "lun");
    }

    /// Ctrl+R asks the vendor; a bare `r` is filter text.
    ///
    /// Every unmodified character in this overlay is search input, so stealing
    /// one would make a provider whose id contains it unreachable by typing —
    /// and `openrouter`, `openrouter`'s roster and `cerebras` all contain `r`.
    #[test]
    fn action_parity_only_the_modified_r_refreshes() {
        let mut state = opened();

        assert!(matches!(
            handle_key_event(
                &mut state,
                &mut TextArea::default(),
                KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)
            ),
            Action::ProviderPickerRefresh
        ));
        assert!(
            state.provider_picker.as_ref().unwrap().input.is_empty(),
            "the refresh key must not also land in the filter"
        );

        assert!(matches!(
            press(&mut state, KeyCode::Char('r')),
            Action::None
        ));
        assert_eq!(state.provider_picker.as_ref().unwrap().input, "r");
        eprintln!("TUI_KEY chat.refresh-provider ctrl+r");
    }

    /// The refresh target is the row under the cursor at the provider level,
    /// and the descended-into provider at the model level — never "whatever",
    /// because this key dials a vendor.
    #[test]
    fn the_refresh_target_follows_the_level() {
        let mut state = AppState::new("s".into(), "m".into());
        state.open_provider_picker(
            vec![
                sample_catalog_entry("openai", &["gpt-5.6"]),
                sample_catalog_entry("moonshot", &["kimi-k2.6"]),
            ],
            String::new(),
        );

        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("openai")
        );

        state.enter_provider(1);
        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("moonshot"),
            "inside a roster the target is the open provider, not a model row"
        );
    }

    /// A refetch re-resolves the open provider by id, not by position.
    ///
    /// The server sorts and filters the catalogue, so an index is not a stable
    /// handle across two calls — keeping it would silently move the open roster
    /// to a different vendor while the user was looking at it.
    #[test]
    fn a_refetch_keeps_the_open_provider_even_when_the_rows_move() {
        let mut state = opened();
        state.replace_provider_catalog(vec![
            sample_catalog_entry("openai", &["gpt-5.6"]),
            sample_catalog_entry("moonshot", &["kimi-k2.6"]),
        ]);
        state.enter_provider(1);
        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("moonshot")
        );

        // The same catalogue, in the other order.
        state.replace_provider_catalog(vec![
            sample_catalog_entry("moonshot", &["kimi-k2.6", "kimi-k2.6-turbo"]),
            sample_catalog_entry("openai", &["gpt-5.6"]),
        ]);
        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("moonshot"),
            "the open roster must follow the id, not the index"
        );
        assert_eq!(
            state.provider_picker.as_ref().unwrap().rows.len(),
            2,
            "and it must show the newly discovered ids"
        );
    }

    /// The cursor follows the row it was on, not the position it was at.
    ///
    /// `recompute_provider_filter` resets the cursor to the top, so a refetch
    /// that reorders the catalogue would leave the user looking at a different
    /// provider than the one they just refreshed.
    #[test]
    fn a_refetch_keeps_the_cursor_on_the_row_it_was_on() {
        let mut state = AppState::new("s".into(), "m".into());
        state.open_provider_picker(
            vec![
                sample_catalog_entry("openai", &["gpt-5.6"]),
                sample_catalog_entry("moonshot", &["kimi-k2.6"]),
            ],
            String::new(),
        );
        // `handle_provider_picker_key` only *returns* the action; the main loop
        // is what moves the cursor, so move it the way the loop does.
        state.provider_picker.as_mut().unwrap().selected = 1;
        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("moonshot")
        );

        // Same catalogue, other order.
        state.replace_provider_catalog(vec![
            sample_catalog_entry("moonshot", &["kimi-k2.6"]),
            sample_catalog_entry("openai", &["gpt-5.6"]),
        ]);
        assert_eq!(
            state.provider_picker_refresh_target().as_deref(),
            Some("moonshot"),
            "the cursor must follow the provider, not the index"
        );
    }

    /// A provider that disappears from the catalogue between two reads leaves
    /// the picker at the provider level rather than pointing at a stranger.
    #[test]
    fn a_refetch_that_drops_the_open_provider_climbs_out() {
        let mut state = opened();
        state.enter_provider(0);
        state.replace_provider_catalog(vec![sample_catalog_entry("moonshot", &["kimi-k2.6"])]);
        assert!(
            state.provider_picker.as_ref().unwrap().provider.is_none(),
            "an open provider the server no longer sends must not resolve to another row"
        );
    }

    /// Backspace on an already-empty filter climbs out of a provider before it
    /// closes the overlay — descending into the wrong one costs a keystroke,
    /// not a reopen. At the top level there is nothing above, so it closes.
    #[test]
    fn backspace_climbs_a_level_before_it_closes() {
        let mut state = opened();
        state.enter_provider(0);

        assert!(matches!(
            press(&mut state, KeyCode::Backspace),
            Action::None
        ));
        assert!(
            state.provider_picker.as_ref().unwrap().provider.is_none(),
            "the first empty Backspace climbs"
        );

        assert!(matches!(
            press(&mut state, KeyCode::Backspace),
            Action::CloseOverlay
        ));
    }

    /// Esc closes the picker outright. It is a purely local overlay — no server
    /// run is parked on it and nothing has been sent until Enter — so unlike
    /// the AskUser and approval overlays it must not swallow the key.
    #[test]
    fn esc_closes_the_picker() {
        let mut state = opened();
        let mut textarea = TextArea::default();
        let action = handle_global_key(
            &mut state,
            &mut textarea,
            &KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(matches!(action, Some(Action::CloseOverlay)));
    }
}

#[cfg(test)]
mod btw_key_tests {
    use super::*;

    fn opened() -> AppState {
        let mut state = AppState::new("agent:main:main".into(), "m".into());
        state.open_btw("why?".into());
        // Claim a run for it: frame applications name their run now, so a
        // question with no run id can never be settled by one.
        state.btw.claim_pending_run("run-side".into());
        state
    }

    fn press(state: &mut AppState, code: KeyCode) -> Action {
        handle_btw_key(state, KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Esc is one key for one intent — "I am done with this" — and the
    /// overlay, not the key table, decides which of abort/close applies. The
    /// key handler's whole job is to say so without deciding.
    #[test]
    fn esc_asks_for_abort_or_close_either_way() {
        let mut state = opened();
        assert!(matches!(
            press(&mut state, KeyCode::Esc),
            Action::BtwAbortOrClose
        ));
        state.btw.finish_active("run-side", Some("because"));
        assert!(matches!(
            press(&mut state, KeyCode::Esc),
            Action::BtwAbortOrClose
        ));
    }

    /// …and the global handler must not eat Esc before the overlay sees it.
    ///
    /// `handle_global_key` runs first for every key and owns Esc for the
    /// purely local overlays. It answers `None` here only because none of the
    /// conditions it checks happens to be true — which is a fact about the
    /// order of a chain of `if`s, not a decision anyone wrote down. Routing
    /// through the real entry point is what makes it a fact about behaviour.
    #[test]
    fn esc_reaches_the_overlay_through_the_real_key_path() {
        let mut state = opened();
        let mut textarea = TextArea::default();
        let action = handle_key_event(
            &mut state,
            &mut textarea,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(
            matches!(action, Action::BtwAbortOrClose),
            "the global Esc chain swallowed the overlay's key, got: {action:?}"
        );

        // The keep-draft arm has to survive the same chain: it is a second
        // `Esc` arm, and a guard that only proved the general one reachable
        // would say nothing about it.
        state.btw.composing = true;
        state.btw.composer = "half a thought".to_string();
        let action = handle_key_event(
            &mut state,
            &mut textarea,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(
            matches!(action, Action::None),
            "Esc with a draft took the abort/close path, got: {action:?}"
        );
        assert_eq!(state.btw.composer, "half a thought");
    }

    /// Esc must not throw away a half-written follow-up.
    ///
    /// The composer has no undo and nothing restores a lost draft — `/btw
    /// <question>` opens a fresh one. So Esc on a non-empty draft steps back
    /// to browse and keeps the text; only a second Esc, with nothing left to
    /// lose, abandons the overlay.
    #[test]
    fn esc_keeps_a_half_written_follow_up() {
        let mut state = opened();
        press(&mut state, KeyCode::Char('h'));
        press(&mut state, KeyCode::Char('i'));
        assert!(state.btw.composing);

        assert!(
            matches!(press(&mut state, KeyCode::Esc), Action::None),
            "Esc with a draft must not reach the abort/close path"
        );
        assert!(!state.btw.composing);
        assert_eq!(state.btw.composer, "hi", "the draft was thrown away");

        // Tab returns to it, unchanged.
        press(&mut state, KeyCode::Tab);
        assert_eq!(state.btw.composer, "hi");

        // A second Esc — now the user has said it twice — does abandon it.
        press(&mut state, KeyCode::Esc);
        assert!(matches!(
            press(&mut state, KeyCode::Esc),
            Action::BtwAbortOrClose
        ));
    }

    /// A whitespace-only draft is not a draft: Esc must not require two
    /// presses to leave an overlay whose composer holds a stray space.
    #[test]
    fn esc_does_not_stall_on_an_empty_or_blank_draft() {
        let mut state = opened();
        assert!(matches!(
            press(&mut state, KeyCode::Esc),
            Action::BtwAbortOrClose
        ));

        state.btw.composing = true;
        state.btw.composer = "   ".to_string();
        assert!(matches!(
            press(&mut state, KeyCode::Esc),
            Action::BtwAbortOrClose
        ));
    }

    /// A new question must not clear a draft nobody sent.
    ///
    /// The send path clears the composer at the moment it takes the text, so
    /// the only drafts `begin` could reach are unsent ones — a `/btw` typed
    /// in the main composer while a half-written follow-up sits here.
    #[test]
    fn opening_a_new_question_keeps_an_unsent_draft() {
        let mut state = opened();
        press(&mut state, KeyCode::Char('d'));
        press(&mut state, KeyCode::Char('r'));
        assert_eq!(state.btw.composer, "dr");

        state.open_btw("a different question".into());
        assert_eq!(
            state.btw.composer, "dr",
            "a draft nobody sent was silently discarded"
        );
    }

    /// The overlay opens in browse mode, so the bare shortcuts work on the
    /// answer that just arrived — which is when a user reaches for them.
    #[test]
    fn browse_mode_binds_the_bare_shortcuts() {
        let mut state = opened();
        assert!(!state.btw.composing, "the overlay opens ready to read");
        assert!(matches!(
            press(&mut state, KeyCode::Char('c')),
            Action::BtwCopy
        ));
        match press(&mut state, KeyCode::Char('p')) {
            Action::GatewayCommand(text) => assert_eq!(text, "/btw promote"),
            other => panic!("p must send the promote verb, got: {other:?}"),
        }
    }

    /// Typing an ordinary letter in browse mode starts a follow-up and keeps
    /// the letter. Tab is the way to a follow-up that starts with `c` or `p`,
    /// and the only way back — the mode never flips to browse on its own.
    #[test]
    fn typing_starts_a_follow_up_and_only_tab_goes_back() {
        let mut state = opened();
        press(&mut state, KeyCode::Char('h'));
        press(&mut state, KeyCode::Char('i'));
        assert!(state.btw.composing);
        assert_eq!(state.btw.composer, "hi");

        // In compose mode the shortcuts are letters again.
        press(&mut state, KeyCode::Char('c'));
        press(&mut state, KeyCode::Char('p'));
        assert_eq!(state.btw.composer, "hicp");

        press(&mut state, KeyCode::Backspace);
        assert_eq!(state.btw.composer, "hic");

        // Emptying the buffer must NOT drop back to browse: the next letter
        // would silently mean something else.
        for _ in 0..3 {
            press(&mut state, KeyCode::Backspace);
        }
        assert!(state.btw.composer.is_empty());
        assert!(state.btw.composing, "the mode is structural, not derived");

        press(&mut state, KeyCode::Tab);
        assert!(!state.btw.composing);
    }

    /// Enter sends the composer as the side thread's next question. The
    /// `/btw` is CONSTRUCTED here, never tested for — asking whether the text
    /// "is already a btw" would be a second copy of a predicate this client
    /// answers in exactly one place.
    #[test]
    fn enter_sends_the_follow_up_as_a_side_question() {
        let mut state = opened();
        state.btw.finish_active("run-side", Some("because"));
        press(&mut state, KeyCode::Char('a'));
        press(&mut state, KeyCode::Char('n'));
        press(&mut state, KeyCode::Char('d'));

        match press(&mut state, KeyCode::Enter) {
            Action::GatewayCommand(text) => assert_eq!(text, "/btw and"),
            other => panic!("expected a side question, got: {other:?}"),
        }
        assert!(
            state.btw.composer.is_empty(),
            "the composer must clear on send, or Enter twice sends twice"
        );
    }

    /// Enter on an empty composer sends nothing and puts the user where
    /// typing works, rather than doing nothing at all.
    #[test]
    fn enter_on_an_empty_composer_is_not_a_silent_no_op() {
        let mut state = opened();
        assert!(matches!(press(&mut state, KeyCode::Enter), Action::None));
        assert!(state.btw.composing);
    }

    /// Paging stays live in compose mode: the composer is a single line that
    /// is only ever appended to, so ←→ has nothing else to do, and re-reading
    /// the answer you are replying to is exactly when you want it.
    #[test]
    fn paging_works_in_both_modes() {
        use crate::tui::btw_overlay::BtwExchange;
        let mut state = opened();
        state.btw.finish_active("run-side", Some("a1"));
        state.btw.finish_exchange(BtwExchange::answered("q2", "a2"));
        assert_eq!(state.btw.view_index, 1);

        press(&mut state, KeyCode::Left);
        assert_eq!(state.btw.view_index, 0);

        state.btw.composing = true;
        press(&mut state, KeyCode::Right);
        assert_eq!(state.btw.view_index, 1);
        assert!(
            state.btw.composer.is_empty(),
            "an arrow key must never land in the composer"
        );
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;
    use crate::tui::regions::RegionKind;
    use crossterm::event::KeyEventKind;
    use ratatui::layout::Rect;

    fn state() -> AppState {
        AppState::new("s".into(), "m".into())
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> event::TermEvent {
        event::TermEvent::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::empty(),
        })
    }

    fn route(state: &mut AppState, ev: &event::TermEvent) -> Action {
        let mut textarea = TextArea::default();
        handle_terminal_event(state, &mut textarea, ev)
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> event::TermEvent {
        let mut k = KeyEvent::new(code, modifiers);
        k.kind = KeyEventKind::Press;
        event::TermEvent::Key(k)
    }

    #[test]
    fn paging_from_composer_preserves_the_draft() {
        let mut s = state();
        s.focus = Focus::Input;
        let mut textarea = TextArea::default();
        textarea.insert_str("unfinished draft");
        let cursor = textarea.cursor();
        for (code, up) in [(KeyCode::PageUp, true), (KeyCode::PageDown, false)] {
            let action =
                handle_terminal_event(&mut s, &mut textarea, &key(code, KeyModifiers::NONE));
            assert!(matches!(
                (up, action),
                (true, Action::ScrollUp(20)) | (false, Action::ScrollDown(20))
            ));
            assert_eq!(textarea.lines(), &["unfinished draft"]);
            assert_eq!(textarea.cursor(), cursor);
            assert_eq!(s.focus, Focus::Input);
        }
    }

    #[test]
    fn the_wheel_scrolls_the_transcript() {
        let mut s = state();
        assert!(matches!(
            route(&mut s, &mouse(MouseEventKind::ScrollUp, 5, 5)),
            Action::ScrollUp(n) if n == WHEEL_LINES
        ));
        assert!(matches!(
            route(&mut s, &mouse(MouseEventKind::ScrollDown, 5, 5)),
            Action::ScrollDown(n) if n == WHEEL_LINES
        ));
    }

    /// A click on a registered region becomes the action that region names.
    #[test]
    fn a_click_on_a_fold_target_asks_to_toggle_that_row() {
        let mut s = state();
        s.regions.push(
            Rect {
                x: 0,
                y: 7,
                width: 40,
                height: 1,
            },
            RegionKind::ToggleRow,
            "call-9".into(),
        );
        match route(
            &mut s,
            &mouse(MouseEventKind::Down(MouseButton::Left), 3, 7),
        ) {
            Action::ToggleRow(id) => assert_eq!(id, "call-9"),
            other => panic!("{other:?}"),
        }
        // And a click on nothing stays nothing, rather than reaching the
        // nearest row.
        assert!(matches!(
            route(
                &mut s,
                &mouse(MouseEventKind::Down(MouseButton::Left), 3, 8)
            ),
            Action::None
        ));
    }

    /// While an overlay owns the screen the transcript underneath it is not
    /// what the user is aiming at.
    ///
    /// # When this goes red
    ///
    /// Hit-testing unconditionally. The region table describes the chat area
    /// only, and overlays are painted over it afterwards — so without this
    /// gate a click meant for an approval dialog silently unfolds whatever
    /// tool row that dialog is covering.
    #[test]
    fn a_click_under_an_overlay_reaches_the_overlay_not_the_transcript() {
        let mut s = state();
        s.regions.push(
            Rect {
                x: 0,
                y: 7,
                width: 40,
                height: 1,
            },
            RegionKind::ToggleRow,
            "call-9".into(),
        );
        for focus in [
            Focus::CommandPalette,
            Focus::Dialog,
            Focus::Approval,
            Focus::Btw,
            Focus::Agents,
            Focus::SessionPicker,
            Focus::ProviderPicker,
            Focus::ThemePicker,
        ] {
            s.focus = focus;
            assert!(
                matches!(
                    route(
                        &mut s,
                        &mouse(MouseEventKind::Down(MouseButton::Left), 3, 7)
                    ),
                    Action::None
                ),
                "a click reached the transcript under {focus:?}"
            );
        }
    }

    /// Moves and drags arrive at a high rate and mean nothing here.
    #[test]
    fn moves_and_releases_do_nothing() {
        let mut s = state();
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
        ] {
            assert!(matches!(route(&mut s, &mouse(kind, 3, 7)), Action::None));
        }
    }

    /// The key the fold hint names is actually bound, and from the composer —
    /// which is where the reader is standing when they read the hint.
    ///
    /// # When this goes red
    ///
    /// The binding going missing, or moving behind `Focus::Chat`. Either
    /// leaves every `… +N lines (ctrl+o to expand)` in the transcript naming
    /// a key that does nothing from where it is shown (判据 §17) — the state
    /// this code shipped in until now.
    #[test]
    fn ctrl_o_is_bound_from_the_composer() {
        let mut s = state();
        s.focus = Focus::Input;
        assert!(matches!(
            route(&mut s, &key(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            Action::ToggleExpandAll
        ));
    }

    /// Likewise the key the docked control names.
    #[test]
    fn ctrl_end_is_bound_from_the_composer() {
        let mut s = state();
        s.focus = Focus::Input;
        assert!(matches!(
            route(&mut s, &key(KeyCode::End, KeyModifiers::CONTROL)),
            Action::ScrollToBottom
        ));
    }

    /// The two labels a reader sees and the two keys that are bound are the
    /// same two keys.
    ///
    /// # When this goes red
    ///
    /// Renaming the button's key or the hint's key without moving the
    /// binding. Reads the LABELS, not a remembered literal, so it cannot be
    /// satisfied by an assertion agreeing with its own copy (判据 §10).
    #[test]
    fn the_labels_name_the_keys_that_are_bound() {
        let hint = shared_ui_logic::transcript::expand_hint(
            crate::tui::widgets::tool_row::KEY_MODALITY,
            3,
        );
        assert!(hint.contains("ctrl+o"), "{hint}");
        assert!(
            crate::tui::widgets::chat_area::BACK_TO_BOTTOM.contains("ctrl+end"),
            "{}",
            crate::tui::widgets::chat_area::BACK_TO_BOTTOM
        );

        let mut s = state();
        assert!(matches!(
            route(&mut s, &key(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            Action::ToggleExpandAll
        ));
        assert!(matches!(
            route(&mut s, &key(KeyCode::End, KeyModifiers::CONTROL)),
            Action::ScrollToBottom
        ));
    }

    /// The two keys the `/context` overlay's own hint line advertises do what
    /// it says, through the real router — a scroll that moves and an Esc that
    /// closes.
    ///
    /// Reddens if `Focus::Context` is not routed (the arrows would fall
    /// through to the transcript and the overlay would be frozen), or if Esc
    /// stops reaching `close_overlay` and leaves a report no key can dismiss.
    #[test]
    fn the_context_overlay_scrolls_and_closes() {
        let mut s = state();
        s.open_context_overlay(&aleph_protocol::ContextBreakdown {
            session_key: "agent:main".into(),
            turn: 1,
            layers: (0..6)
                .map(|i| aleph_protocol::context_breakdown::LayerSizeView {
                    name: format!("layer{i}"),
                    bytes: 100,
                    tokens: 10,
                    zone: "stable".into(),
                })
                .collect(),
            tools: Vec::new(),
            messages: None,
            tool_output: None,
            provider_reported: None,
            context_window: None,
            dynamic_bytes_sent: None,
        });
        assert_eq!(s.focus, Focus::Context);

        route(&mut s, &key(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(
            s.context_overlay.as_ref().map(|v| v.scroll),
            Some(1),
            "↓ must move the layer list"
        );
        route(&mut s, &key(KeyCode::PageUp, KeyModifiers::NONE));
        assert_eq!(
            s.context_overlay.as_ref().map(|v| v.scroll),
            Some(0),
            "PgUp must clamp at the top rather than wrap"
        );

        assert!(matches!(
            route(&mut s, &key(KeyCode::Esc, KeyModifiers::NONE)),
            Action::CloseOverlay
        ));
    }

    #[test]
    fn the_wheel_routes_to_the_focused_context_overlay() {
        let mut s = state();
        s.open_context_overlay(&aleph_protocol::ContextBreakdown {
            session_key: "agent:main".into(),
            turn: 1,
            layers: (0..8)
                .map(|i| aleph_protocol::context_breakdown::LayerSizeView {
                    name: format!("layer{i}"),
                    bytes: 100,
                    tokens: 10,
                    zone: "stable".into(),
                })
                .collect(),
            tools: Vec::new(),
            messages: None,
            tool_output: None,
            provider_reported: None,
            context_window: None,
            dynamic_bytes_sent: None,
        });
        assert_eq!(s.focus, Focus::Context);

        assert!(matches!(
            route(&mut s, &mouse(MouseEventKind::ScrollDown, 2, 2)),
            Action::None
        ));
        assert_eq!(s.context_overlay.as_ref().map(|v| v.scroll), Some(1));
    }

    #[test]
    fn char_escape_closes_the_theme_picker_through_the_real_router() {
        let mut s = state();
        s.open_theme_picker(vec!["amber".into()], Vec::new());
        assert_eq!(s.focus, Focus::ThemePicker);

        assert!(matches!(
            route(&mut s, &key(KeyCode::Char('\x1b'), KeyModifiers::NONE)),
            Action::CloseOverlay
        ));
    }
}

#[cfg(test)]
mod sent_history_tests {
    use super::*;
    use tui_textarea::TextArea;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn press_up(state: &mut AppState, ta: &mut TextArea) -> Action {
        handle_input_key(state, ta, key(KeyCode::Up))
    }

    fn press_down(state: &mut AppState, ta: &mut TextArea) -> Action {
        handle_input_key(state, ta, key(KeyCode::Down))
    }

    fn text(ta: &TextArea) -> String {
        ta.lines().join("\n")
    }

    /// Seed three messages. The newest is index 2 (length - 1), the oldest is
    /// index 0 — the same order `push_send_history` writes them in.
    fn seeded_state() -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        for msg in ["first", "second", "third"] {
            state.push_send_history(msg.into());
        }
        state
    }

    #[test]
    fn appearance_config_preserves_original_input_and_active_run() {
        let mut state = seeded_state();
        state.current_run = Some("active".into());
        let input = "  /config theme desktop bogus  ";
        let mut ta = TextArea::from([input]);
        let action = handle_key_event(&mut state, &mut ta, key(KeyCode::Enter));
        assert!(
            matches!(action, Action::LocalCommand(LocalCommand::Config(line)) if line == input)
        );
        assert_eq!(state.current_run.as_deref(), Some("active"));
        assert_eq!(state.send_history.len(), 3);
        assert_eq!(text(&ta), "");
    }

    #[test]
    fn appearance_config_never_executes_a_pasted_block_or_history_recall() {
        let mut state = seeded_state();
        let mut ta = TextArea::default();
        state.push_send_history("/config theme tui jade".into());
        assert!(matches!(press_up(&mut state, &mut ta), Action::None));
        assert_eq!(text(&ta), "/config theme tui jade");
        for input in ["/config theme tui jade\n", "\n/config", "/config\nfont tui"] {
            let mut ta = TextArea::default();
            let paste = event::TermEvent::Paste(input.into());
            assert!(matches!(
                handle_terminal_event(&mut state, &mut ta, &paste),
                Action::None
            ));
            let action = handle_key_event(&mut state, &mut ta, key(KeyCode::Enter));
            assert!(!matches!(action, Action::LocalCommand(_)), "{input:?}");
        }
    }

    /// **B8's guard (1/3).** The first Up against an empty composer must land
    /// on the most recently sent message, not on `FocusChat` and not on the
    /// oldest. This is what makes Up feel like history rather than a no-op.
    #[test]
    fn sent_history_up_recalls_most_recent() {
        let mut state = seeded_state();
        let mut ta = TextArea::default();
        let action = press_up(&mut state, &mut ta);
        assert!(matches!(action, Action::None), "got {action:?}");
        assert_eq!(
            text(&ta),
            "third",
            "expected most recent, got {:?}",
            text(&ta)
        );
        assert_eq!(state.history_index, Some(2));
    }

    /// **B8's guard (2/3).** Repeated Up walks older without ever going past
    /// the oldest entry. Reaching index 0 and pressing Up again MUST be a
    /// no-op — a panic, a wrap, or a jump-to-newest would all be a
    /// user-visible regression on the oldest-message boundary.
    #[test]
    fn sent_history_up_walks_older_and_stops_at_oldest() {
        let mut state = seeded_state();
        let mut ta = TextArea::default();

        press_up(&mut state, &mut ta);
        assert_eq!(text(&ta), "third");
        assert_eq!(state.history_index, Some(2));

        press_up(&mut state, &mut ta);
        assert_eq!(text(&ta), "second", "expected older, got {:?}", text(&ta));
        assert_eq!(state.history_index, Some(1));

        press_up(&mut state, &mut ta);
        assert_eq!(text(&ta), "first", "expected oldest, got {:?}", text(&ta));
        assert_eq!(state.history_index, Some(0));

        // Pressing Up again MUST NOT panic, MUST NOT wrap, and MUST NOT clear
        // the composer — the user is reading the oldest message.
        let action = press_up(&mut state, &mut ta);
        assert!(matches!(action, Action::None), "got {action:?}");
        assert_eq!(
            text(&ta),
            "first",
            "oldest must stay put, got {:?}",
            text(&ta)
        );
        assert_eq!(state.history_index, Some(0));
    }

    /// **B8's guard (3/3).** Down after Up walks newer and clears the
    /// composer when the user steps past the newest entry. Mirrors Bash /
    /// fish readline so the muscle memory holds; without it, leaving history
    /// leaves the textarea full of a stale message.
    #[test]
    fn sent_history_down_after_up_recovers() {
        let mut state = seeded_state();
        let mut ta = TextArea::default();

        press_up(&mut state, &mut ta); // → "third"
        press_up(&mut state, &mut ta); // → "second"
        assert_eq!(text(&ta), "second");

        press_down(&mut state, &mut ta); // → "third"
        assert_eq!(text(&ta), "third", "got {:?}", text(&ta));
        assert_eq!(state.history_index, Some(2));

        // One more Down steps PAST the newest and clears the composer — the
        // boundary in the other direction.
        let action = press_down(&mut state, &mut ta);
        assert!(matches!(action, Action::None), "got {action:?}");
        assert!(
            text(&ta).is_empty(),
            "past-newest must clear, got {:?}",
            text(&ta)
        );
        assert_eq!(state.history_index, None);
    }
}
