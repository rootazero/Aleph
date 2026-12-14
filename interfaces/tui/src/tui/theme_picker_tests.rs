//! Local configuration is not conversational content.
use super::{
    app::{Action, AppState, Focus},
    event::TermEvent,
    keys, render,
    theme::theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};
use tui_textarea::TextArea;

#[test]
fn picker_navigation_and_escape_leave_transcript_and_draft_untouched() {
    let mut state = AppState::new("theme-local".into(), "model".into());
    state.add_user_message("keep this".into(), Vec::new());
    let before = state.messages.len();
    state.open_theme_picker(vec!["amber".into(), "tide".into()], Vec::new());
    let mut draft = TextArea::default();
    draft.insert_str("unfinished draft");
    let action = keys::handle_terminal_event(
        &mut state,
        &mut draft,
        &TermEvent::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
    );
    assert!(matches!(action, Action::None));
    assert_eq!(state.theme_picker.as_ref().unwrap().selected, 1);
    let action = keys::handle_terminal_event(
        &mut state,
        &mut draft,
        &TermEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    assert!(matches!(action, Action::CloseOverlay));
    state.close_overlay();
    assert!(state.theme_picker.is_none());
    assert_eq!(state.focus, Focus::Input);
    assert_eq!(state.messages.len(), before);
    assert_eq!(draft.lines(), &["unfinished draft"]);
}

#[test]
fn pending_question_theme_command_never_becomes_an_answer() {
    let mut state = AppState::new("theme-local".into(), "model".into());
    state.handle_gateway_event(aleph_protocol::StreamEvent::AskUser {
        request_id: "theme-test".into(),
        run_id: "parked".into(),
        seq: 1,
        session_key: "theme-local".into(),
        question: "Answer later".into(),
        options: Vec::new(),
        questions: Vec::new(),
        answered: 0,
    });
    let owner = state.interaction.active_owner().cloned();
    state.interaction.active_dialog_mut().unwrap().input = "/theme list".into();
    let mut draft = TextArea::default();
    let action = keys::handle_terminal_event(
        &mut state,
        &mut draft,
        &TermEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
    );
    assert!(matches!(
        action,
        Action::LocalCommand(super::slash::LocalCommand::Theme { .. })
    ));
    assert_eq!(state.interaction.active_owner(), owner.as_ref());
    state.open_theme_picker(vec!["amber".into()], Vec::new());
    state.close_overlay();
    assert_eq!(state.focus, Focus::Dialog);
    assert_eq!(state.interaction.active_owner(), owner.as_ref());
}

#[test]
fn theme_picker_renders_choices_and_local_feedback_above_composer() {
    let mut state = AppState::new("theme-local".into(), "model".into());
    state.open_theme_picker(
        vec!["amber".into(), "tide".into(), "paper".into()],
        Vec::new(),
    );
    state.theme_picker.as_mut().unwrap().feedback = Some("Theme: amber · applied".into());
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|f| render::render(f, &mut state, &TextArea::default()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
    assert!(text.contains("TUI themes"));
    assert!(text.contains("tide"));
    assert!(text.contains("Theme: amber"));
    assert!(buffer.content.iter().any(|cell| cell.fg == theme().heading));
    assert_eq!(state.messages.len(), 0);
}

#[test]
fn config_is_local_in_every_input_route() {
    for input in [
        "/config",
        "/config fond tui family JetBrains Mono",
        "/config font tui size 99",
        "/theme list",
    ] {
        for run in [None, Some("running".to_string())] {
            let mut state = AppState::new("appearance".into(), "model".into());
            state.current_run = run.clone();
            let before = state.messages.len();
            let mut draft = TextArea::default();
            draft.insert_str(input);
            let action = keys::handle_terminal_event(
                &mut state,
                &mut draft,
                &TermEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            );
            assert!(
                matches!(action, Action::LocalCommand(_)),
                "{input} must stay local"
            );
            assert_eq!(state.messages.len(), before);
            assert_eq!(state.current_run, run);
            assert!(state.send_history.is_empty());
        }
    }
    assert!(matches!(
        super::slash::parse_input("/configuration"),
        super::slash::ParsedInput::Gateway(_)
    ));
}

#[test]
fn nested_picker_returns_a_scoped_command_without_touching_the_draft() {
    use super::config_picker::{open, Browse};
    let mut state = AppState::new("picker".into(), "model".into());
    let mut draft = TextArea::default();
    draft.insert_str("unfinished draft");
    open(&mut state, Browse::Root);
    let mut key = |code| {
        keys::handle_terminal_event(
            &mut state,
            &mut draft,
            &TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        )
    };
    key(KeyCode::Enter);
    key(KeyCode::Down);
    key(KeyCode::Enter);
    key(KeyCode::Down);
    key(KeyCode::Enter);
    key(KeyCode::Char('2'));
    key(KeyCode::Char('9'));
    key(KeyCode::Backspace);
    key(KeyCode::Char('1'));
    assert!(
        matches!(key(KeyCode::Enter), Action::LocalCommand(super::slash::LocalCommand::Config(s)) if s == "/config font tui size 21")
    );
    assert!(state.theme_picker.is_none());
    assert_eq!(draft.lines(), &["unfinished draft"]);
}
