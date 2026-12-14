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
        Action::LocalCommand(super::slash::LocalCommand::Appearance(Ok(_)))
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
        "/CoNFIG FoNd TUI family JetBrains Mono",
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

use super::appearance::{execute_appearance, initialize, reconcile};
use super::theme::current_theme_name;
use shared_ui_logic::prefs::{native::AppearanceStore, parse_config, ConfigAction, Surface};

fn local(state: &mut AppState, text: &str) {
    let before = state.messages.len();
    let action = parse_config(text, Surface::Tui).unwrap().unwrap();
    execute_appearance(state, action);
    assert_eq!(state.messages.len(), before);
}

fn isolated(home: &std::path::Path, env: Option<&str>) -> AppState {
    let mut state = AppState::new("appearance".into(), "model".into());
    initialize(&mut state, Some(home.to_owned()), env);
    state
}

#[test]
fn regression_reset_theme_is_distinct_from_the_reset_action() {
    let root = tempfile::tempdir().unwrap();
    let themes = root.path().join("themes");
    std::fs::create_dir(&themes).unwrap();
    std::fs::write(
        themes.join("reset.json"),
        r#"{"schemaVersion":1,"name":"reset","extends":"paper"}"#,
    )
    .unwrap();
    let mut state = isolated(root.path(), None);
    local(&mut state, "/theme reset");
    assert_eq!(current_theme_name(), "reset");
    local(&mut state, "/config theme tui reset");
    assert_eq!(current_theme_name(), "amber");
    let picker = state.theme_picker.as_mut().unwrap();
    assert_eq!(
        picker
            .names
            .iter()
            .filter(|n| n.as_str() == "reset")
            .count(),
        1
    );
    picker.selected = picker.names.iter().position(|n| n == "reset").unwrap();
    super::appearance::confirm(&mut state);
    assert_eq!(current_theme_name(), "reset");
}

#[test]
fn regression_repaired_theme_applies_even_when_repaired_to_default() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("appearance-v1.json");
    let mut state = isolated(root.path(), None);
    for name in ["amber", "jade"] {
        local(&mut state, "/theme tide");
        std::fs::write(&file, r#"{"tui":{"theme":42,"size":96}}"#).unwrap();
        super::appearance::reconcile(&mut state);
        assert_eq!(current_theme_name(), "tide");
        let store = AppearanceStore::open(root.path().into());
        let ConfigAction::Edit(edit) = parse_config(&format!("/theme {name}"), Surface::Tui)
            .unwrap()
            .unwrap()
        else {
            unreachable!()
        };
        let saved = store.commit(edit).unwrap();
        assert_eq!(saved.warnings, store.snapshot(None).unwrap().warnings);
        assert_eq!(saved.warnings.len(), 1);
        super::appearance::refresh_appearance(&mut state, saved);
        assert_eq!(current_theme_name(), name);
    }
}

#[test]
fn nested_picker_edits_only_the_chosen_field_and_reconciles_on_focus() {
    use KeyCode::{Backspace, Char, Down, Enter};
    let root = tempfile::tempdir().unwrap();
    let mut state = isolated(root.path(), None);
    let mut draft = TextArea::default();
    local(&mut state, "/config");
    let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
    for event in [
        key(Enter),
        key(Down),
        key(Enter),
        key(Enter),
        TermEvent::Paste("JetBrains Mon".into()),
        key(Char('x')),
        key(Backspace),
        key(Char('o')),
    ] {
        keys::handle_terminal_event(&mut state, &mut draft, &event);
    }
    assert_eq!(state.theme_picker.as_ref().unwrap().input, "JetBrains Mono");
    assert!(!root.path().join("appearance-v1.json").exists());
    keys::handle_terminal_event(&mut state, &mut draft, &key(Enter));
    let store = AppearanceStore::open(root.path().into());
    let saved = store.snapshot(None).unwrap();
    assert_eq!(saved.tui.family.unwrap().as_str(), "JetBrains Mono");
    assert_eq!(saved.desktop, Default::default());
    assert!(saved.tui.size.is_none());
    let shared_ui_logic::prefs::ConfigAction::Edit(edit) = shared_ui_logic::prefs::parse_config(
        "/config font tui size 23",
        shared_ui_logic::prefs::Surface::Tui,
    )
    .unwrap()
    .unwrap() else {
        panic!("expected size edit")
    };
    store.commit(edit).unwrap();
    keys::handle_terminal_event(&mut state, &mut draft, &TermEvent::FocusGained);
    assert!(state.theme_picker.unwrap().details.contains("23 px"));
}

#[test]
fn cancel_keeps_question_and_draft() {
    let root = tempfile::tempdir().unwrap();
    let mut state = isolated(root.path(), None);
    state.handle_gateway_event(aleph_protocol::StreamEvent::AskUser {
        request_id: "q".into(),
        run_id: "pending".into(),
        seq: 1,
        session_key: "appearance".into(),
        question: "Later?".into(),
        options: Vec::new(),
        questions: Vec::new(),
        answered: 0,
    });
    let owner = state.interaction.active_owner().cloned();
    let mut draft = TextArea::default();
    draft.insert_str("unfinished draft");
    let before = state.messages.len();
    for command in ["/config font tui family", "/config font tui size 99"] {
        state.interaction.active_dialog_mut().unwrap().input = command.into();
        let action = keys::handle_terminal_event(
            &mut state,
            &mut draft,
            &TermEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        let Action::LocalCommand(super::slash::LocalCommand::Appearance(parsed)) = action else {
            panic!("should be local")
        };
        super::appearance::execute_parsed(&mut state, parsed);
        assert_eq!(state.focus, Focus::ThemePicker);
        let action = keys::handle_terminal_event(
            &mut state,
            &mut draft,
            &TermEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert!(matches!(action, Action::CloseOverlay));
        state.close_overlay();
        assert_eq!(state.focus, Focus::Dialog);
        assert_eq!(state.interaction.active_owner(), owner.as_ref());
        assert_eq!(state.messages.len(), before);
        assert_eq!(draft.lines(), &["unfinished draft"]);
        assert!(!root.path().join("appearance-v1.json").exists());
    }
}

#[test]
fn remote_target_reports_save_only() {
    let root = tempfile::tempdir().unwrap();
    let mut state = isolated(root.path(), None);
    let previous = current_theme_name();
    local(&mut state, "/config font desktop family Microsoft YaHei UI");
    let feedback = state
        .theme_picker
        .as_ref()
        .unwrap()
        .feedback
        .as_deref()
        .unwrap();
    assert!(feedback.contains("Desktop") && feedback.contains("saved"));
    assert!(!feedback.contains("applied"));
    let snapshot = AppearanceStore::open(root.path().into())
        .snapshot(None)
        .unwrap();
    assert_eq!(
        snapshot.desktop.family.unwrap().as_str(),
        "Microsoft YaHei UI"
    );
    assert_eq!(current_theme_name(), previous);
}

#[test]
fn theme_reload_preserves_last_valid_palette() {
    let root = tempfile::tempdir().unwrap();
    let themes = root.path().join("themes");
    std::fs::create_dir(&themes).unwrap();
    let file = themes.join("linen.json");
    std::fs::write(
        &file,
        r#"{"schemaVersion":1,"name":"linen","extends":"paper"}"#,
    )
    .unwrap();
    let mut state = isolated(root.path(), None);
    local(&mut state, "/theme linen");
    let previous = current_theme_name();
    assert_eq!(previous, "linen");
    std::fs::write(file, "broken").unwrap();
    execute_appearance(&mut state, ConfigAction::ReloadTui);
    assert_eq!(current_theme_name(), previous);
    assert!(state
        .theme_picker
        .as_ref()
        .unwrap()
        .feedback
        .as_ref()
        .unwrap()
        .contains("Could not load theme"));
}

#[test]
fn appearance_retries_saved_theme_after_startup_fallback() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("tui-theme"), "linen").unwrap();
    let mut state = isolated(root.path(), None);
    assert_eq!(current_theme_name(), "amber");
    let themes = root.path().join("themes");
    std::fs::create_dir(&themes).unwrap();
    std::fs::write(
        themes.join("linen.json"),
        r#"{"schemaVersion":1,"name":"linen","extends":"paper"}"#,
    )
    .unwrap();
    reconcile(&mut state);
    assert_eq!(current_theme_name(), "linen");
}

#[test]
fn appearance_retries_external_theme_after_file_repair() {
    let root = tempfile::tempdir().unwrap();
    let themes = root.path().join("themes");
    std::fs::create_dir(&themes).unwrap();
    let file = themes.join("linen.json");
    let valid = r#"{"schemaVersion":1,"name":"linen","extends":"paper"}"#;
    std::fs::write(&file, valid).unwrap();
    let mut state = isolated(root.path(), Some("tide"));
    let store = AppearanceStore::open(root.path().into());
    let ConfigAction::Edit(edit) = parse_config("/theme linen", Surface::Tui).unwrap().unwrap()
    else {
        unreachable!()
    };
    store.commit(edit.clone()).unwrap();
    // The file can change between Desktop validation and TUI notification.
    std::fs::write(&file, "broken").unwrap();
    reconcile(&mut state);
    assert_eq!(current_theme_name(), "tide");
    assert!(state
        .appearance
        .notice
        .as_deref()
        .unwrap()
        .contains("Could not load theme"));
    std::fs::write(file, valid).unwrap();
    store.commit(edit).unwrap();
    reconcile(&mut state);
    assert_eq!(current_theme_name(), "linen");
}

#[test]
fn startup_override_reset_and_external_changes_are_independent() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join("tui-theme");
    std::fs::write(&legacy, "jade").unwrap();
    let mut state = isolated(root.path(), Some("tide"));
    assert_eq!(current_theme_name(), "tide");
    local(&mut state, "/theme list");
    assert!(state
        .theme_picker
        .as_ref()
        .unwrap()
        .details
        .contains("ALEPH_TUI_THEME"));
    local(&mut state, "/config font tui size 18");
    assert_eq!(current_theme_name(), "tide");
    local(&mut state, "/config theme tui reset");
    assert_eq!(current_theme_name(), "amber");
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "jade");
    let store = AppearanceStore::open(root.path().into());
    let ConfigAction::Edit(edit) = parse_config("/theme iris", Surface::Tui).unwrap().unwrap()
    else {
        unreachable!()
    };
    let saved = store.commit(edit).unwrap();
    assert_eq!(saved.tui.size.unwrap().get(), 18);
    state.close_overlay();
    reconcile(&mut state);
    assert_eq!(current_theme_name(), "iris");
    assert_eq!(state.focus, Focus::Input);
    assert!(state.messages.is_empty());
}

#[test]
fn corrupt_legacy_and_unsaved_preview_are_visible_and_local() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("tui-theme"), "../bad").unwrap();
    let mut state = isolated(root.path(), None);
    assert_eq!(current_theme_name(), "amber");
    assert!(state
        .appearance
        .notice
        .as_ref()
        .unwrap()
        .contains("tui-theme"));
    let path = root.path().join("appearance-v1.json");
    std::fs::write(&path, "broken").unwrap();
    local(&mut state, "/theme jade");
    assert_eq!(current_theme_name(), "jade");
    assert!(state
        .theme_picker
        .as_ref()
        .unwrap()
        .feedback
        .as_ref()
        .unwrap()
        .contains("this session only"));
    local(&mut state, "/config theme desktop dark");
    let feedback = state
        .theme_picker
        .as_ref()
        .unwrap()
        .feedback
        .as_deref()
        .unwrap();
    assert!(feedback.contains("Desktop") && feedback.contains("failed"));
    assert!(!feedback.contains("preview"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
}
