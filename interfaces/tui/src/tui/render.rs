// Render function: layout splitting and widget delegation.
//
// Splits the terminal frame into three vertical sections (chat, input, status bar),
// then delegates rendering to each widget. Overlays (command palette, dialog)
// are rendered last so they appear on top.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::Frame;
use tui_textarea::TextArea;

use crate::tui::app::{AppState, Focus};
use crate::tui::widgets::{
    agents_overlay::render_agents_overlay,
    agents_panel::{agents_panel_height, render_agents_panel},
    btw_panel::render_btw_panel,
    chat_area::render_chat_area,
    command_palette::render_command_palette,
    context_overlay::render_context_overlay,
    hint_line::render_hint_line,
    input_area::{input_height, InputWidget},
    provider_picker::render_provider_picker,
    session_picker::render_session_picker,
    status_bar::StatusBar,
    tasks_panel::{render_tasks_panel, tasks_panel_height},
    theme_picker::render_theme_picker,
};

/// The transcript the frame keeps when everything fits.
const CHAT_MIN_ROWS: u16 = 5;

/// Allocate rows to the transcript and docks after reserving input and status.
/// Give each populated dock a status row before spending space on details.
fn vertical_budget(height: u16, input_h: u16, tasks_h: u16, agents_h: u16) -> (u16, u16, u16) {
    // The hint line and the status bar are one row each and never give up.
    let avail = height.saturating_sub(input_h.saturating_add(2));

    // A dock with content keeps one status row. The plan comes first: it has
    // no overlay of its own, while the sub-agent list is reachable through
    // `/agents`.
    let dock_budget = avail.saturating_sub(1);
    let mut tasks = u16::from(tasks_h > 0).min(dock_budget);
    let mut agents = u16::from(agents_h > 0).min(dock_budget.saturating_sub(tasks));
    let mut budget = avail - tasks - agents;

    if tasks_h > 1 && budget > 1 {
        tasks += 1;
        budget -= 1;
    }
    let mut chat = budget.min(CHAT_MIN_ROWS);
    budget -= chat;

    // The docks fill their detail rows, the one with the most room first.
    while budget > 0 {
        let tasks_room = tasks_h.saturating_sub(tasks);
        let agents_room = agents_h.saturating_sub(agents);
        if tasks_room == 0 && agents_room == 0 {
            break;
        }
        if tasks_room >= agents_room {
            tasks += 1;
        } else {
            agents += 1;
        }
        budget -= 1;
    }

    // Whatever is left belongs to the transcript.
    chat += budget;
    (chat, tasks, agents)
}

fn layout(main_area: Rect, state: &AppState, textarea: &TextArea) -> [Rect; 6] {
    let input_h = input_height(textarea, 3, 8).min(main_area.height.saturating_sub(3).max(2));
    let tasks_h = tasks_panel_height(
        state.plan.snapshot(),
        state.tasks_panel_visible,
        state.tasks_panel.expanded,
        main_area.height.saturating_sub(input_h + 3),
    );
    let agents_h = agents_panel_height(state.agents.nodes());
    let (chat_h, tasks_h, agents_h) = vertical_budget(main_area.height, input_h, tasks_h, agents_h);

    Layout::vertical([
        Constraint::Length(chat_h),   // Chat area
        Constraint::Length(tasks_h),  // Tasks panel (0 = hidden)
        Constraint::Length(agents_h), // Agents panel (0 = hidden)
        Constraint::Length(input_h),  // Input area
        Constraint::Length(1),        // Hint line (keys)
        Constraint::Length(1),        // Status bar (state)
    ])
    .areas(main_area)
}

/// Render the full TUI layout and overlays.
pub fn render(frame: &mut Frame, state: &mut AppState, textarea: &TextArea) {
    let full_area = frame.area();
    let colors = crate::tui::theme::theme();
    frame.buffer_mut().set_style(
        full_area,
        ratatui::style::Style::default()
            .fg(colors.primary)
            .bg(colors.background),
    );
    let [chat_area, tasks_area, agents_area, input_area, hint_area, status_area] =
        layout(full_area, state, textarea);

    // Chat area
    render_chat_area(frame, state, chat_area);

    // Docked tasks + agents panels (each collapses to zero rows when empty).
    render_tasks_panel(frame, &state.plan, &mut state.tasks_panel, tasks_area);
    if agents_area.height > 0 {
        let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
        render_agents_panel(
            frame,
            state.agents.nodes(),
            state.spinner_frame,
            now_ms,
            agents_area,
        );
    }

    // Input area
    let input_widget = InputWidget {
        textarea,
        focused: state.focus == Focus::Input,
    };
    input_widget.render(frame, input_area);

    // Hint line: which keys mean what, right now. The two conditions are the
    // ones `keys::handle_global_key` branches on, in its order.
    render_hint_line(
        frame,
        hint_area,
        state.current_run.is_some(),
        textarea.lines().iter().any(|l| !l.is_empty()),
        state.interaction.hidden_count() > 0,
    );

    // Status bar
    let status = StatusBar {
        model: &state.model_name,
        session: &state.session_key,
        tokens: state.total_tokens,
        context_gauge: state.context_gauge,
        cost: state.cost_view(),
        locale: state.locale(),
        run_id: state.current_run.as_deref(),
        cache_stat: state.cache_stat,
        cache_stat_agent: state.cache_stat_agent.as_deref(),
        running_agents: state.running_agent_count(),
        is_connected: state.is_connected,
        tool_progress_mode: state.tool_progress_mode,
        spinner_frame: state.spinner_frame,
        // Only while a run is genuinely in flight (belt-and-suspenders: the
        // timer is cleared at every run-end site, but gate on current_run too).
        run_elapsed: state
            .run_started_at
            .filter(|_| state.current_run.is_some())
            .map(|t| t.elapsed()),
        knobs: state.session_knobs(),
        thinking: state.thinking.available(),
    };
    status.render(frame, status_area);

    // Overlays (rendered last, on top)
    if let Some(palette) = &state.palette {
        render_command_palette(frame, palette, input_area);
    }
    if let Some(picker) = &state.session_picker {
        render_session_picker(frame, picker, input_area);
    }
    super::widgets::thinking_picker::render(frame, state, input_area);
    if let Some(picker) = &state.provider_picker {
        render_provider_picker(frame, picker, input_area);
    }
    if let Some(picker) = &state.theme_picker {
        render_theme_picker(frame, picker, input_area);
    }
    // Agents overlay (list floats above the input like the pickers; the
    // per-agent run view centers over the transcript).
    render_agents_overlay(frame, state, input_area);
    // The `/context` report centers over the transcript for the same reason
    // the agent detail view does: it is read, not picked from.
    render_context_overlay(frame, state, frame.area());
    if state.displayed_interaction().is_some() {
        crate::tui::widgets::dialog::render_active_interaction(
            frame,
            &state.interaction,
            state.approval.as_ref(),
            frame.area(),
        );
    }
    // The side-question overlay renders over the transcript it is deliberately
    // not part of. Below the approval overlay: a parked run is waiting on that
    // one, and nothing is waiting on this.
    if state.btw.open && state.displayed_interaction().is_none() {
        render_btw_panel(frame, &state.btw, state.spinner_frame, frame.area());
    }
    // Approval overlay renders above everything — a parked run is waiting on it.
    if state.focus == Focus::ToolOutput {
        if let Some(view) = &mut state.tool_output {
            crate::tui::tool_output::render(frame, view, frame.area());
        }
    }

    // Overlays own the visible screen while focused. Keeping the full frame
    // here is deliberate: it captures the already-painted overlay without
    // duplicating each overlay's private geometry. Keyboard input clears the
    // selection before it reaches the focused overlay, so the composer remains
    // usable rather than becoming a second input mode.
    state.text_selection_area = if matches!(state.focus, Focus::Input | Focus::Chat) {
        chat_area
    } else {
        frame.area()
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::plan::{PlanItem, PlanItemStatus, PlanSnapshot};
    use aleph_protocol::subagent_tree::{NodeLifecycle, SubagentNode};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn new_state() -> AppState {
        AppState::new("s".to_string(), "m".to_string())
    }

    fn plan() -> PlanSnapshot {
        PlanSnapshot {
            objective: Some("ship it".into()),
            items: vec![
                PlanItem {
                    text: "step one".into(),
                    number: None,
                    status: PlanItemStatus::Completed,
                },
                PlanItem {
                    text: "step two".into(),
                    number: None,
                    status: PlanItemStatus::InProgress,
                },
            ],
            complete: false,
        }
    }

    fn set_plan(state: &mut AppState, plan: PlanSnapshot) {
        if state.plan_subscription.is_none() {
            state.plan_subscribed(true);
        } else {
            state.plan_lost();
        }
        state.finish_plan_request(
            state.plan_request().unwrap(),
            Some(&serde_json::json!({"plan":plan})),
        );
    }

    fn long_plan() -> PlanSnapshot {
        let mut p = plan();
        let mut active = p.items.pop().unwrap();
        active.text = "任务e\u{301}测试".into();
        active.number = std::num::NonZeroU32::new(30);
        p.items.extend((2..=20).map(|n| PlanItem {
            text: format!("pending {n}"),
            number: None,
            status: PlanItemStatus::Pending,
        }));
        p.items.push(active);
        p
    }

    fn task_mouse(
        state: &mut AppState,
        kind: crossterm::event::MouseEventKind,
        column: u16,
        row: u16,
    ) -> crate::tui::app::Action {
        use crate::tui::{event::TermEvent, keys};
        keys::handle_terminal_event(
            state,
            &mut TextArea::default(),
            &TermEvent::Mouse(crossterm::event::MouseEvent {
                kind,
                column,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            }),
        )
    }

    fn checks() -> PlanSnapshot {
        PlanSnapshot {
            items: [4, 2, 3, 7, 1, 6, 5]
                .into_iter()
                .map(|n| PlanItem {
                    text: format!("Check {n}"),
                    number: std::num::NonZeroU32::new(n),
                    status: match n {
                        4 => PlanItemStatus::Completed,
                        2 => PlanItemStatus::InProgress,
                        _ => PlanItemStatus::Pending,
                    },
                })
                .collect(),
            ..plan()
        }
    }

    fn exact_row(screen: &str, text: &str) -> u16 {
        screen
            .lines()
            .position(|line| line.trim_end() == text)
            .unwrap_or_else(|| panic!("missing row {text:?}\n{screen}")) as u16
    }

    #[test]
    fn tasks_panel_click() {
        use crossterm::event::{MouseButton, MouseEventKind::*};
        let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let mut state = new_state();
        set_plan(&mut state, checks());
        let input = TextArea::default();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let screen = buffer_text(&term);
        let summary = "1/7  ◐ #2 Check 2  6 more";
        let y = exact_row(&screen, summary);
        assert_eq!(state.tasks_panel.area.height, 1);
        assert!(!screen.contains("Check 1"));
        let click = Down(MouseButton::Left);
        state.mouse = false;
        task_mouse(&mut state, click, 19, y);
        state.mouse = true;
        task_mouse(&mut state, click, 19, y + 1);
        task_mouse(&mut state, click, 25, y);
        assert!(!state.tasks_panel.expanded);
        task_mouse(&mut state, click, 19, y);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let header = match state.locale() {
            // TestBackend pads the second cell of each wide character.
            shared_ui_logic::transcript::Locale::Zh => "1/7  收 起",
            shared_ui_logic::transcript::Locale::En => "1/7  Collapse",
        };
        let screen = buffer_text(&term);
        let top = exact_row(&screen, header);
        assert_eq!(screen.matches("Check 2").count(), 1);
        let items: Vec<_> = screen
            .lines()
            .skip(usize::from(top) + 1)
            .take(7)
            .map(str::trim_end)
            .collect();
        assert_eq!(
            items,
            [
                "○ #1 Check 1",
                "◐ #2 Check 2",
                "○ #3 Check 3",
                "✓ #4 Check 4",
                "○ #5 Check 5",
                "○ #6 Check 6",
                "○ #7 Check 7"
            ]
        );
        assert!(matches!(
            task_mouse(&mut state, ScrollDown, 3, y + 1),
            crate::tui::app::Action::ScrollDown(_)
        ));
        task_mouse(&mut state, click, 5, top);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert!(buffer_text(&term).contains(summary));
    }

    #[test]
    fn tasks_panel_scrolls_every_item_on_a_short_terminal() {
        use crossterm::event::MouseEventKind::{ScrollDown, ScrollUp};
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut state = new_state();
        set_plan(&mut state, checks());
        let request = state.agents.begin_snapshot();
        state
            .agents
            .merge_snapshot("agent:s", request, vec![node("n1")]);
        state.tasks_panel.expand(true);
        state.mouse = true;
        let input = TextArea::default();
        for n in 1..=7 {
            term.draw(|f| render(f, &mut state, &input)).unwrap();
            let screen = buffer_text(&term);
            assert!(screen.contains(&format!("#{n} Check {n}")), "{screen}");
            assert!(screen.contains("Agents"));
            if n > 2 {
                assert!(!screen.contains("Check 2"));
            }
            let y = state.tasks_panel.area.y;
            task_mouse(&mut state, if n == 7 { ScrollUp } else { ScrollDown }, 3, y);
        }
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        exact_row(&buffer_text(&term), "○ #6 Check 6");
    }

    #[test]
    fn tasks_panel_without_active_counts_all_items_and_append_keeps_expansion() {
        use crossterm::event::{MouseButton, MouseEventKind::Down};
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut state = new_state();
        state.mouse = true;
        let mut p = plan();
        p.items.pop();
        set_plan(&mut state, p);
        let input = TextArea::default();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let screen = buffer_text(&term);
        let y = exact_row(&screen, "1/1  1 more");
        assert!(!screen.contains("step one"));
        task_mouse(&mut state, Down(MouseButton::Left), 5, y);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert!(buffer_text(&term).contains("✓ #1 step one"));
        set_plan(&mut state, plan());
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert!(buffer_text(&term).contains("✓ #1 step one"));
        state.tasks_panel.scroll(1);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert!(buffer_text(&term).contains("◐ #2 step two"));
    }

    #[test]
    fn tasks_panel_renders_only_the_objective_without_a_toggle() {
        use crossterm::event::{MouseButton, MouseEventKind::Down};
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut state = new_state();
        state.mouse = true;
        let mut p = plan();
        p.items.clear();
        set_plan(&mut state, p);
        for expanded in [false, true] {
            state.tasks_panel.expand(expanded);
            term.draw(|f| render(f, &mut state, &TextArea::default()))
                .unwrap();
            let screen = buffer_text(&term);
            let y = exact_row(&screen, "ship it");
            assert!(!screen.contains("0/0"));
            assert_eq!(state.tasks_panel.area.height, 1);
            task_mouse(&mut state, Down(MouseButton::Left), 3, y);
            assert_eq!(state.tasks_panel.expanded, expanded);
        }
    }

    #[test]
    fn tasks_panel_single_active_summary_is_clickable() {
        use crossterm::event::{MouseButton, MouseEventKind::Down};
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut state = new_state();
        state.mouse = true;
        let mut p = plan();
        p.items.remove(0);
        set_plan(&mut state, p);
        let input = TextArea::default();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let screen = buffer_text(&term);
        let y = exact_row(&screen, "0/1  ◐ #1 step two");
        task_mouse(&mut state, Down(MouseButton::Left), 10, y);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert_eq!(state.tasks_panel.area.height, 2);
        exact_row(&buffer_text(&term), "◐ #1 step two");
    }

    #[test]
    fn tasks_panel_retry_survives_transcript_replacement() {
        for subscribed in [true, false] {
            let mut state = new_state();
            state.plan_subscribed(subscribed);
            let history =
                serde_json::json!({"plan":null,"plan_stamp":{"instance_id":"s","revision":9}});
            state.finish_plan_request(state.plan_request().unwrap(), Some(&history));
            assert!(state.plan.needs_retry());
            assert!(
                state.apply_completed_hydration(crate::tui::app::build_completed_history(
                    state.session_key.clone(),
                    state.transcript_generation,
                    &[],
                    None,
                    None,
                ))
            );
            let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
            term.draw(|f| render(f, &mut state, &TextArea::default()))
                .unwrap();
            assert!(buffer_text(&term).contains("/todo retry"));
        }
    }

    #[test]
    fn tasks_panel_shrink() {
        let mut state = new_state();
        let mut p = long_plan();
        p.items.last_mut().unwrap().text.push_str(&"长".repeat(30));
        set_plan(&mut state, p);
        let mut input = TextArea::default();
        input.insert_str("draft");
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let screen = buffer_text(&term);
        assert!(screen.replace(' ', "").contains("任务e\u{301}"), "{screen}");
        assert!(screen.contains("…  20 more"));
        state.mouse = true;
        let y = state.tasks_panel.area.y;
        task_mouse(
            &mut state,
            crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            38,
            y,
        );
        let mut term = Terminal::new(TestBackend::new(17, 18)).unwrap();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        state.tasks_panel.scroll(30);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("◐ #30"));
        assert!(!screen.contains("✓ #1 step one"));
        let mut term = Terminal::new(TestBackend::new(17, 10)).unwrap();
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        let composer = layout(term.backend().buffer().area, &state, &input)[3];
        assert!(composer.height > 0);
        assert!(buffer_text(&term).contains("draft"));
        set_plan(&mut state, plan());
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        exact_row(&buffer_text(&term), "◐ #2 step two");
        state.tasks_panel.scroll(-1);
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        exact_row(&buffer_text(&term), "✓ #1 step one");
        let last = state.tasks_panel.area.bottom() - 1;
        task_mouse(
            &mut state,
            crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            3,
            last,
        );
        assert!(state.tasks_panel.expanded);
        state.tasks_panel_visible = false;
        term.draw(|f| render(f, &mut state, &input)).unwrap();
        assert!(state.tasks_panel.area.is_empty());
        assert!(!buffer_text(&term).contains("1/2"));
        state.switch_session("other");
        assert!(!state.tasks_panel.expanded);
    }

    fn node(id: &str) -> SubagentNode {
        SubagentNode {
            node_id: id.into(),
            parent_id: None,
            depth: 1,
            root_session: "agent:s".into(),
            task: format!("task {id}"),
            model: None,
            lifecycle: NodeLifecycle::Running,
            started_at_ms: 0,
            elapsed_ms: 5000,
            tool_count: 3,
            last_tool: Some("grep".into()),
            last_activity: Some("tool_called".into()),
            result_preview: None,
            child_session: None,
            total_tokens: Some(232_500),
        }
    }

    /// The transcript takes the slack when the docks fit: the frame is not
    /// padded with empty rows below the transcript.
    #[test]
    fn the_transcript_takes_the_slack_when_the_docks_fit() {
        // 24 rows: input 3, hint 1, status 1 → 19 rows for chat + docks.
        let (chat, tasks, agents) = vertical_budget(24, 3, 3, 2);
        assert_eq!((tasks, agents), (3, 2));
        assert_eq!(chat, 19 - 5);
    }

    #[test]
    fn an_eight_row_terminal_keeps_transcript_and_plan_with_a_wrapped_draft() {
        assert_eq!(vertical_budget(8, 4, 3, 2), (1, 1, 0));
    }

    #[test]
    fn an_eight_row_terminal_keeps_the_transcript_with_a_long_draft() {
        let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
        let mut state = new_state();
        let textarea = TextArea::new((1..=8).map(|n| format!("Draft line {n}")).collect());
        term.draw(|frame| render(frame, &mut state, &textarea))
            .unwrap();
        assert!(state.text_selection_area.height > 0);
        assert!(buffer_text(&term).contains("Draft line"));
    }

    /// A short terminal keeps one status row per dock: the counts are the
    /// only place the plan progress and the sub-agent status are visible.
    #[test]
    fn a_short_terminal_keeps_one_status_row_per_dock() {
        let (chat, tasks, agents) = vertical_budget(12, 3, 3, 2);
        assert!(tasks >= 1, "the plan status row is gone: {tasks}");
        assert!(agents >= 1, "the sub-agent status row is gone: {agents}");
        assert_eq!(
            chat + tasks + agents,
            12 - 3 - 2,
            "the budget must fill the frame exactly"
        );
    }

    /// A short terminal used to hide a dock: the layout solver
    /// gave the transcript its minimum before the dock rows were considered,
    /// so plan progress and sub-agent status disappeared exactly when the
    /// user needed them.
    #[test]
    fn a_short_terminal_keeps_both_dock_status_rows() {
        // Eight rows is a small but real terminal window.
        let backend = TestBackend::new(80, 8);
        let mut term = Terminal::new(backend).unwrap();
        let mut state = new_state();
        set_plan(&mut state, plan());
        let request = state.agents.begin_snapshot();
        state
            .agents
            .merge_snapshot("agent:s", request, vec![node("n1")]);
        let textarea = TextArea::default();

        term.draw(|f| render(f, &mut state, &textarea)).unwrap();
        let screen = buffer_text(&term);
        assert!(
            screen.contains("1/2  ◐ #2 step two  1 more"),
            "the plan status row is gone:\n{screen}"
        );
        assert!(
            screen.contains("Agents"),
            "the sub-agent status row is gone:\n{screen}"
        );
    }

    /// The `/context` overlay reaches the screen through the real `render`.
    ///
    /// Three rounds running (B4c, B5, B6) found a renderer with no caller or a
    /// caller with no renderer, every one of them invisible to dead-code
    /// analysis because both ends existed (判据 §7). A widget test that paints
    /// through `render_context_overlay` directly proves the widget; only this
    /// proves the wire.
    ///
    /// Reddens if the `render_context_overlay` call is dropped from `render`,
    /// or if it is painted before the status bar (which would then overwrite
    /// the overlay's bottom row).
    #[test]
    fn the_context_overlay_is_wired_into_the_frame() {
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        let mut state = new_state();
        let textarea = TextArea::default();

        term.draw(|f| render(f, &mut state, &textarea)).unwrap();
        let before = buffer_text(&term);
        assert!(
            !before.contains("Context \u{00b7} turn"),
            "nothing should paint the overlay while it is closed"
        );

        state.open_context_overlay(&aleph_protocol::ContextBreakdown {
            session_key: "agent:main".into(),
            turn: 4,
            layers: Vec::new(),
            tools: Vec::new(),
            messages: None,
            tool_output: None,
            provider_reported: None,
            context_window: None,
            dynamic_bytes_sent: None,
        });
        term.draw(|f| render(f, &mut state, &textarea)).unwrap();
        let after = buffer_text(&term);
        assert!(
            after.contains("Context \u{00b7} turn 4"),
            "the overlay must reach the frame:\n{after}"
        );
    }

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let width = buf.area.width as usize;
        buf.content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<Vec<_>>()
            .chunks(width)
            .map(<[&str]>::concat)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
