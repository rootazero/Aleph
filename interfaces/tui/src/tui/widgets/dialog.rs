// Dialog widget: renders an inline confirmation dialog for AskUser events
// as a centered overlay with a question and selectable options.

use std::ops::Range;

use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

use crate::tui::app::{ApprovalState, DialogState};
use crate::tui::interaction::{InteractionController, ModalOwner, SubmissionPhase};
use crate::tui::markdown::wrap_line_spans;
use crate::tui::theme::theme;

/// Cells of inner width that still fit an options column and a preview
/// column side by side.
const PREVIEW_SPLIT_MIN_WIDTH: u16 = 72;

/// Rows the preview pane may use, including its label row.
const PREVIEW_MAX_ROWS: u16 = 12;

/// Share of the split arrangement given to the options column.
const PREVIEW_OPTIONS_PERCENT: u16 = 55;

/// The answer buffer as it should appear on screen.
///
/// Masked when the question asked for a credential — the cleartext never leaves
/// [`DialogState::input`], so a screen share, a scrollback, or a terminal
/// recording sees dots. (The property that makes `secret` more than cosmetic is
/// enforced server-side: `clarification::ask` refuses to hand a secret question
/// to a messaging channel at all, so this overlay and the Panel are the only
/// places it can be typed.)
///
/// Tail-truncated rather than head-truncated: what the user just typed is what
/// they need to see.
fn input_display(input: &str, secret: bool, width: usize) -> String {
    let shown: String = if secret {
        "•".repeat(input.chars().count())
    } else {
        input.to_string()
    };
    let len = shown.chars().count();
    if width == 0 || len <= width {
        return shown;
    }
    shown.chars().skip(len - width).collect()
}

/// The one-line key legend for the overlay's current mode.
///
/// Mode-specific because the wrong legend is worse than none: this overlay
/// swallows `Esc` (the run is parked on a oneshot), so the legend is the only
/// place a user learns that a typed answer is possible at all.
fn hint_for(dialog: &DialogState) -> &'static str {
    if dialog.typing {
        if dialog.has_quick_pick() {
            "Type your answer · Enter stage · Tab back to the list"
        } else {
            "Type your answer · Enter stage"
        }
    } else if dialog.multi_select {
        "Space/1-9 check · ↑↓ move · Enter stage · Tab text"
    } else {
        "1-9 pick · ↑↓ move · Enter stage · Tab type your own"
    }
}

/// Render the confirmation dialog as a centered overlay.
#[cfg(test)]
pub fn render_dialog(frame: &mut Frame, dialog: &DialogState, area: Rect) {
    render_dialog_with_status(frame, dialog, area, None, false, None);
}

/// Render exactly the owner's card. Keyboard routing must query the same
/// `controller.displayed_owner(approval)` before dispatching a key; do not paint both
/// overlays and let z-order decide which target receives the answer.
/// The approval state must match the selected ID, otherwise nothing is drawn.
pub fn render_active_interaction(
    frame: &mut Frame,
    controller: &InteractionController,
    approval: Option<&ApprovalState>,
    area: Rect,
) -> Option<ModalOwner> {
    let owner = controller.displayed_owner(approval)?;
    match owner {
        ModalOwner::Clarification { .. } => {
            let status = match controller.active_phase()? {
                SubmissionPhase::Editing => None,
                SubmissionPhase::Submitting => Some("Sending questionnaire response…"),
                SubmissionPhase::Reconciling => Some("Checking pending question…"),
                SubmissionPhase::Error => Some("Delivery uncertain · Refresh pending before retry"),
                SubmissionPhase::LegacyConfirmation => Some("Waiting for question identity…"),
            };
            if controller.in_review() {
                render_review(frame, controller, area, status);
            } else {
                let dialog = controller.active_dialog()?;
                render_dialog_with_status(
                    frame,
                    dialog,
                    area,
                    status,
                    controller.active_was_superseded(),
                    controller.active_preview(),
                );
            }
        }
        ModalOwner::Approval { id, .. } => {
            let current = approval.filter(|a| &a.id == id)?;
            render_approval(frame, current, area);
        }
    }
    Some(owner.clone())
}

/// Render the review step of a questionnaire: every staged answer, in the
/// order the questions were asked, with the highlighted row ready to be
/// edited again.
///
/// A secret answer is shown as a filled marker, never as its text: the review
/// is a summary, not a place to read a credential back.
fn render_review(
    frame: &mut Frame,
    controller: &InteractionController,
    area: Rect,
    status: Option<&str>,
) {
    let rows = controller.review_rows();
    let cursor = controller.review_cursor();
    let width = area.width.clamp(30, 60);
    let row_count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    // 2 borders + 1 blank + title (1) + 1 blank + rows + 1 hint
    let height = (row_count.saturating_add(6)).min(area.height);
    let rect = centered_rect(width, height, area);

    crate::tui::widgets::clear_overlay(frame, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().warning))
        .title(" Review your answers ");
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1), // blank line
        Constraint::Length(1), // title
        Constraint::Length(1), // blank line
        Constraint::Min(1),    // rows
        Constraint::Length(1), // hint line
    ])
    .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "These answers are sent together, as one request:",
            Style::default().fg(theme().primary),
        ))),
        chunks.get(1).copied().unwrap_or_default(),
    );

    let mut lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let selected = index == cursor;
            let style = if selected {
                Style::default()
                    .fg(theme().primary)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(theme().muted)
            };
            Line::from(Span::styled(
                format!("  {}. {} → {}", index + 1, row.question, row.value),
                style,
            ))
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (nothing staged yet)",
            Style::default().fg(theme().muted),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines),
        chunks.get(3).copied().unwrap_or_default(),
    );

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            status.unwrap_or("Enter submit · ← edit · Esc hide · Ctrl+X cancel"),
            Style::default().fg(theme().muted),
        ))),
        chunks.get(4).copied().unwrap_or_default(),
    );
}

fn render_dialog_with_status(
    frame: &mut Frame,
    dialog: &DialogState,
    area: Rect,
    status: Option<&str>,
    superseded: bool,
    preview: Option<&str>,
) {
    let preview_text = preview.map(sanitize_preview);
    let has_preview = preview_text
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());

    // A preview needs room of its own: widen the dialog when the terminal has
    // space for it, and keep the plain width when it does not.
    let dialog_width = area.width.min(if has_preview { 100 } else { 70 });
    let inner_width = dialog_width.saturating_sub(2);

    // Side by side needs two readable columns. Below that the preview moves
    // under the options; the highlighted choice stays where it is either way.
    let split = has_preview && inner_width >= PREVIEW_SPLIT_MIN_WIDTH;
    let (options_width, preview_width) = if split {
        let options = (inner_width * PREVIEW_OPTIONS_PERCENT / 100).max(1);
        (options, inner_width.saturating_sub(options))
    } else {
        (inner_width, inner_width)
    };
    let (options, selected) = option_lines(dialog, options_width);
    let option_rows = u16::try_from(options.len()).unwrap_or(u16::MAX);
    let preview_body = preview_lines(preview_text.as_deref(), preview_width);

    // Rows for the preview pane: the label row plus the wrapped text, capped
    // so a long preview cannot push the dialog off the screen.
    let preview_rows = if has_preview {
        u16::try_from(preview_body.len())
            .unwrap_or(u16::MAX)
            .saturating_add(1)
            .clamp(1, PREVIEW_MAX_ROWS)
    } else {
        0
    };

    // Height: 2 borders + 1 blank + question lines (estimate 2) + 1 blank +
    // body + 1 input + 1 hint
    let body_rows = if split {
        option_rows.max(preview_rows)
    } else {
        option_rows.saturating_add(preview_rows)
    };
    let dialog_height = (body_rows.saturating_add(8)).min(area.height);

    // Center the dialog
    let dialog_rect = centered_rect(dialog_width, dialog_height, area);

    // Clear background behind the dialog
    crate::tui::widgets::clear_overlay(frame, dialog_rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().warning))
        .title(if superseded {
            " New question · Esc hide · Ctrl+X cancel "
        } else {
            " Agent needs your input · Esc hide · Ctrl+X cancel "
        });

    let inner = block.inner(dialog_rect);
    frame.render_widget(block, dialog_rect);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    // Split inner area into question + options/preview + answer line + hint
    let chunks = Layout::vertical([
        Constraint::Length(1),         // blank line
        Constraint::Min(2),            // question
        Constraint::Length(1),         // blank line
        Constraint::Length(body_rows), // options and preview
        Constraint::Length(1),         // typed answer
        Constraint::Length(1),         // hint line
    ])
    .split(inner);

    let question_area = chunks.get(1).copied().unwrap_or_default();
    let body_area = chunks.get(3).copied().unwrap_or_default();
    let input_area = chunks.get(4).copied().unwrap_or_default();
    let hint_area = chunks.get(5).copied().unwrap_or_default();

    // Render question
    let question = Paragraph::new(Line::from(Span::styled(
        dialog.question.clone(),
        Style::default().fg(theme().primary),
    )))
    .wrap(Wrap { trim: true });
    frame.render_widget(question, question_area);

    // Render the options and the preview of the highlighted option. The two
    // share one body: side by side when the dialog is wide enough, stacked
    // when it is not. The split is measured here, not by the layout solver,
    // so the option list keeps its rows and the preview takes what is left.
    if split {
        let options_w = options_width.min(body_area.width);
        let preview_w = body_area.width.saturating_sub(options_w);
        let options_area = Rect {
            x: body_area.x,
            y: body_area.y,
            width: options_w,
            height: body_area.height,
        };
        let preview_area = Rect {
            x: body_area.x.saturating_add(options_w),
            y: body_area.y,
            width: preview_w,
            height: body_area.height,
        };
        render_options(frame, options, selected, options_area);
        render_preview_pane(frame, preview_area, &preview_body);
    } else {
        let options_h = option_rows.min(body_area.height);
        let preview_h = body_area.height.saturating_sub(options_h);
        let options_area = Rect {
            x: body_area.x,
            y: body_area.y,
            width: body_area.width,
            height: options_h,
        };
        let preview_area = Rect {
            x: body_area.x,
            y: body_area.y.saturating_add(options_h),
            width: body_area.width,
            height: preview_h,
        };
        render_options(frame, options, selected, options_area);
        render_preview_pane(frame, preview_area, &preview_body);
    }

    // Render the typed answer. Always present, including in pick mode where it
    // is empty: a permanently reserved line is how the user discovers that
    // typing is an option on a question that also offers a menu.
    let caret = if dialog.typing { "▏" } else { "" };
    let prefix = "> ";
    let room = usize::from(input_area.width).saturating_sub(prefix.len() + caret.len());
    let typed = input_display(&dialog.input, dialog.secret, room);
    let input_style = if dialog.typing {
        Style::default().fg(theme().primary)
    } else {
        Style::default().fg(theme().muted)
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{prefix}{typed}{caret}"),
            input_style,
        ))),
        input_area,
    );

    // Render hint
    let hint = Paragraph::new(Line::from(Span::styled(
        status.unwrap_or_else(|| hint_for(dialog)),
        Style::default().fg(theme().muted),
    )));
    frame.render_widget(hint, hint_area);
}

fn option_lines(dialog: &DialogState, width: u16) -> (Vec<Line<'static>>, Range<usize>) {
    let mut lines = Vec::new();
    let mut selected = 0..0;
    for (i, option) in dialog.options.iter().enumerate() {
        let focused = i == dialog.selected;
        let style = if focused {
            Style::default()
                .fg(theme().primary)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(theme().muted)
        };
        let mark = if !dialog.multi_select {
            ""
        } else if dialog.checked.contains(&(i as u32)) {
            "[x] "
        } else {
            "[ ] "
        };
        let first = lines.len();
        let option = Span::styled(format!("  {mark}[{}] {option}", i + 1), style);
        lines.extend(wrap_line_spans(&[option], usize::from(width)));
        if focused {
            selected = first..lines.len();
        }
    }
    (lines, selected)
}

fn render_options(
    frame: &mut Frame,
    mut lines: Vec<Line<'static>>,
    selected: Range<usize>,
    area: Rect,
) {
    let height = usize::from(area.height);
    if height == 0 {
        return;
    }
    if lines.len() > height {
        let indicator = height > 1 && selected.len() < height;
        let capacity = height - usize::from(indicator);
        let start = selected.end.saturating_sub(capacity).min(selected.start);
        let end = (start + capacity).min(lines.len());
        let above = start > 0;
        let below = end < lines.len();
        lines.truncate(end);
        lines.drain(..start);
        if indicator {
            let direction = match (above, below) {
                (true, true) => "↕",
                (true, false) => "↑",
                _ => "↓",
            };
            lines.push(Line::styled(
                format!("  {direction} more"),
                Style::default().fg(theme().muted),
            ));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Render the preview of the highlighted option.
///
/// The pane is inert: it never takes focus and it never edits the draft. Its
/// rows are clipped, and a clipped pane says so — a bare cut would read as
/// "this is the whole preview".
fn render_preview_pane(frame: &mut Frame, area: Rect, body: &[String]) {
    if area.height == 0 || area.width == 0 || body.is_empty() {
        return;
    }
    let capacity = usize::from(area.height);
    let mut rows: Vec<Line<'static>> = vec![Line::from(Span::styled(
        " Preview ",
        Style::default().fg(theme().muted),
    ))];
    let body_capacity = capacity.saturating_sub(1);
    let visible = body.len().min(body_capacity);
    for line in body.iter().take(visible) {
        rows.push(super::compact::fit_line(
            Line::from(Span::raw(line.clone())),
            usize::from(area.width),
        ));
    }
    let hidden = body.len() - visible;
    if hidden > 0 {
        let notice = Line::from(Span::styled(
            format!("… +{hidden} more line(s)"),
            Style::default().fg(theme().muted),
        ));
        if rows.len() < capacity {
            rows.push(notice);
        } else if rows.len() > 1 {
            // No room for both the text and the notice: the notice wins,
            // because a truncated preview must not look complete.
            rows.pop();
            rows.push(notice);
        }
    }
    frame.render_widget(Paragraph::new(rows), area);
}

/// The preview text, wrapped to the width of the pane.
///
/// The preview arrives from the server as prose, so it is wrapped here rather
/// than by the terminal: the pane then knows exactly how many rows it needs.
fn preview_lines(text: Option<&str>, width: u16) -> Vec<String> {
    let Some(text) = text else {
        return Vec::new();
    };
    let width = usize::from(width).max(1);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        lines.extend(
            textwrap::wrap(line, width)
                .into_iter()
                .map(|line| line.into_owned()),
        );
    }
    lines
}

/// Strip everything the terminal would act on.
///
/// Preview text arrives from the server: escape sequences, carriage returns
/// and cursor moves would act on the user's screen instead of being read.
/// The preview is inert text, so control characters and invisible direction
/// overrides become spaces.
fn sanitize_preview(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' => '\n',
            '\t' => ' ',
            c if c.is_control() => ' ',
            c if is_invisible(c) => ' ',
            c => c,
        })
        .collect()
}

/// Characters that are invisible but reorder or hide what the user reads.
fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF
    )
}

/// Render the tool-approval overlay: a red-bordered modal a parked Ask-tier run
/// is waiting on. Deliberately distinct from [`render_dialog`] (AskUser) so a
/// security decision never looks like an ordinary agent question. Shares only
/// [`centered_rect`] — the layout is copied rather than abstracted (two
/// consumers; the wrong abstraction would cost more than the duplication).
pub fn render_approval(frame: &mut Frame, approval: &ApprovalState, area: Rect) {
    let width = area.width.clamp(28, 60);
    let option_count = u16::try_from(approval.decisions.len()).unwrap_or(3);
    // 2 borders + 1 blank + question (2) + 1 blank + options + 1 hint
    let height = (option_count.saturating_add(7)).min(area.height);
    let rect = centered_rect(width, height, area);

    crate::tui::widgets::clear_overlay(frame, rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().error))
        .title(" \u{26a0} Tool approval required ");
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1),                   // blank line
        Constraint::Min(2),                      // command (+ reason)
        Constraint::Length(1),                   // blank line
        Constraint::Length(option_count.max(1)), // decisions
        Constraint::Length(1),                   // hint line
    ])
    .split(inner);

    let question_area = chunks.get(1).copied().unwrap_or_default();
    let options_area = chunks.get(3).copied().unwrap_or_default();
    let hint_area = chunks.get(4).copied().unwrap_or_default();

    // Command being gated, plus the server's reason (dim) when present.
    let mut question_lines = vec![Line::from(Span::styled(
        approval.command.clone(),
        Style::default().fg(theme().primary),
    ))];
    if let Some(reason) = &approval.reason {
        question_lines.push(Line::from(Span::styled(
            format!("Reason: {reason}"),
            Style::default().fg(theme().muted),
        )));
    }
    frame.render_widget(
        Paragraph::new(question_lines).wrap(Wrap { trim: true }),
        question_area,
    );

    let option_lines: Vec<Line> = approval
        .decisions
        .iter()
        .enumerate()
        .map(|(i, (label, _decision))| {
            let style = if i == approval.selected {
                Style::default()
                    .fg(theme().primary)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(theme().muted)
            };
            Line::from(Span::styled(format!("  [{}] {}", i + 1, label), style))
        })
        .collect();
    frame.render_widget(Paragraph::new(option_lines), options_area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "Number key or ↑↓ + Enter to decide".to_string(),
            Style::default().fg(theme().muted),
        ))),
        hint_area,
    );
}

/// Calculate a centered rect within the given area.
fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(height) / 2);
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_rect_in_large_area() {
        let area = Rect::new(0, 0, 100, 40);
        let r = centered_rect(50, 10, area);
        assert_eq!(r.x, 25);
        assert_eq!(r.y, 15);
        assert_eq!(r.width, 50);
        assert_eq!(r.height, 10);
    }

    #[test]
    fn centered_rect_clamps_to_area() {
        let area = Rect::new(0, 0, 20, 10);
        let r = centered_rect(50, 20, area);
        // Width and height should be clamped
        assert_eq!(r.width, 20);
        assert_eq!(r.height, 10);
    }

    /// A credential must never be legible on screen — a screen share, a
    /// scrollback buffer and a terminal recording all outlive the question.
    #[test]
    fn a_secret_answer_is_masked_character_for_character() {
        let shown = input_display("hunter2", true, 40);
        assert_eq!(shown, "•••••••");
        assert!(!shown.contains("hunter"));
        // Non-secret input is shown as typed.
        assert_eq!(input_display("hunter2", false, 40), "hunter2");
    }

    /// Tail, not head: what the user just typed is what they need to see.
    #[test]
    fn an_overlong_answer_shows_its_tail() {
        assert_eq!(input_display("abcdefghij", false, 4), "ghij");
        // A zero-width line must not panic.
        assert_eq!(input_display("abc", false, 0), "abc");
    }

    /// The legend is the only place a user learns typing is possible at all —
    /// this overlay swallows `Esc`, so a wrong legend is a trapped user.
    #[test]
    fn the_legend_follows_the_mode() {
        let mut dialog = DialogState {
            question: "?".into(),
            options: vec!["a".into()],
            selected: 0,
            multi_select: false,
            checked: Vec::new(),
            secret: false,
            input: String::new(),
            typing: false,
        };
        assert!(hint_for(&dialog).contains("Tab type your own"));
        dialog.typing = true;
        assert!(hint_for(&dialog).contains("back to the list"));

        // No menu ⇒ no mention of a list that is not there.
        dialog.options.clear();
        assert!(!hint_for(&dialog).contains("list"));
        assert!(hint_for(&dialog).contains("Enter stage"));
        dialog.options.push("a".into());
        dialog.typing = false;
        dialog.multi_select = true;
        assert!(hint_for(&dialog).contains("check"));
    }

    /// Render `dialog` into a `(w, h)` test backend and return the visible
    /// text as a single string (rows joined by '\n'). Mirrors the helper
    /// `command_palette` uses so a regression on what the user actually sees
    /// is caught here, not only in a code review.
    fn paint(dialog: &DialogState, w: u16, h: u16) -> String {
        paint_rows(dialog, None, w, h).join("\n")
    }

    /// The visible rows of the same overlay, with the preview of the
    /// highlighted option.
    fn paint_rows(dialog: &DialogState, preview: Option<&str>, w: u16, h: u16) -> Vec<String> {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let backend = TestBackend::new(w, h);
        let mut term = Terminal::new(backend).expect("backend");
        term.draw(|f| render_dialog_with_status(f, dialog, f.area(), None, false, preview))
            .expect("draw");
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| {
                        buf.cell((x, y))
                            .map_or(' ', |c| c.symbol().chars().next().unwrap_or(' '))
                    })
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn owner_selection_is_the_painted_card_and_mismatch_paints_nothing() {
        use aleph_protocol::{AskUserQuestion, PendingClarification};
        use ratatui::{backend::TestBackend, Terminal};
        let mut controller = InteractionController::new("s");
        controller.offer_approval("s", "approval-1");
        controller.offer_question(PendingClarification {
            session_key: "s".into(),
            request_id: "req".into(),
            run_id: "run".into(),
            question: "Question card".into(),
            options: vec![],
            questions: vec![AskUserQuestion {
                id: "q".into(),
                header: None,
                prompt: "Question card".into(),
                options: vec![],
                multi_select: false,
                secret: false,
            }],
            answered: 0,
        });
        let approval = ApprovalState {
            id: "approval-1".into(),
            command: "Allow action?".into(),
            reason: None,
            selected: 0,
            decisions: vec![("Deny", "deny")],
        };
        let mut terminal = Terminal::new(TestBackend::new(90, 25)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                assert_eq!(
                    render_active_interaction(frame, &controller, Some(&approval), area),
                    controller.active_owner().cloned()
                );
            })
            .unwrap();
        let screen = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        assert!(screen(&terminal).contains("Allow action?"));
        assert!(!screen(&terminal).contains("Question card"));
        assert!(matches!(
            controller.active_owner(),
            Some(ModalOwner::Approval { .. })
        ));
        controller.retire_approval("s", "approval-1");
        assert!(matches!(
            controller.active_owner(),
            Some(ModalOwner::Clarification { .. })
        ));
        terminal.clear().unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                assert_eq!(
                    render_active_interaction(frame, &controller, Some(&approval), area),
                    controller.active_owner().cloned()
                );
            })
            .unwrap();
        assert!(screen(&terminal).contains("Question card"));
        assert!(!screen(&terminal).contains("Allow action?"));
        controller.offer_approval("s", "approval-2");
        let hidden = controller.hide_active().unwrap();
        assert!(matches!(hidden, ModalOwner::Clarification { .. }));
        assert!(controller.displayed_owner(Some(&approval)).is_none());
        terminal.clear().unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                assert!(
                    render_active_interaction(frame, &controller, Some(&approval), area).is_none()
                );
            })
            .unwrap();
    }

    fn dialog_with(options: Vec<&'static str>) -> DialogState {
        DialogState {
            question: "Pick one".into(),
            options: options.into_iter().map(String::from).collect(),
            selected: 0,
            multi_select: false,
            checked: Vec::new(),
            secret: false,
            input: String::new(),
            typing: false,
        }
    }

    /// **B8's guard.** When the menu outgrows the box, the user has no way to
    /// know there is more to scroll to without a visible affordance — the
    /// question looks complete and pressing the next number key silently
    /// does nothing. Pin the indicator so a future "let's drop the trailing
    /// row, it never has content" cleanup is caught here.
    #[test]
    fn dialog_shows_more_indicator_when_options_exceed_visible() {
        // Eight options in a 12-row frame: the dialog borders eat two rows
        // and the question / answer / blanks take another four, leaving the
        // list visibly truncated. The rest MUST be signalled.
        let dialog = dialog_with(vec![
            "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel",
        ]);
        let screen = paint(&dialog, 50, 12);
        assert!(
            screen.contains("more"),
            "no scroll indicator on screen:\n{screen}"
        );
    }

    /// The indicator is for "there is more below", not decoration. Showing
    /// it on a short list is a louder lie than the silent scroll — the user
    /// presses Up/Down expecting hidden rows and gets nothing.
    #[test]
    fn dialog_omits_more_indicator_when_options_fit() {
        // Three options in a roomy 24-row frame: there is nothing to scroll.
        let dialog = dialog_with(vec!["alpha", "bravo", "charlie"]);
        let screen = paint(&dialog, 60, 24);
        assert!(
            !screen.contains("more"),
            "spurious scroll indicator on a short list:\n{screen}"
        );
    }

    /// A roomy terminal shows the preview next to the options: the user reads
    /// the choice and its consequence in the same glance, without scrolling.
    #[test]
    fn a_wide_dialog_shows_the_preview_beside_the_options() {
        let dialog = dialog_with(vec!["alpha", "bravo", "charlie"]);
        let rows = paint_rows(&dialog, Some("PREVIEW-BODY"), 120, 30);
        let option_row = rows
            .iter()
            .position(|row| row.contains("[1] alpha"))
            .expect("first option");
        let preview_row = rows
            .iter()
            .position(|row| row.contains("PREVIEW-BODY"))
            .expect("preview body");
        // Beside means in the same band as the list: the preview starts one
        // row under the first option, not under the whole list.
        assert_eq!(
            preview_row,
            option_row + 1,
            "the preview must sit beside the options:\n{rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("Preview")),
            "the preview pane is not labelled:\n{rows:?}"
        );
    }

    #[test]
    fn long_option_labels_keep_their_distinguishing_text_beside_the_preview() {
        let dialog = dialog_with(vec![
            "Apply this configuration for all sessions with alpha routing",
            "Apply this configuration for all sessions with bravo routing",
        ]);
        let rows = paint_rows(&dialog, Some("PREVIEW-BODY"), 80, 24);
        assert!(
            rows.iter().any(|row| row.contains("alpha routing")),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("bravo routing")),
            "{rows:?}"
        );
    }

    #[test]
    fn a_short_dialog_scrolls_to_the_selected_option() {
        let mut dialog = dialog_with(vec!["zero", "one", "two", "three", "four", "last choice"]);
        dialog.selected = 5;
        let rows = paint_rows(&dialog, Some("PREVIEW-BODY"), 80, 11);
        assert!(
            rows.iter().any(|row| row.contains("[6] last choice")),
            "{rows:?}"
        );
    }

    #[test]
    fn a_selected_option_can_use_every_available_row() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut term = Terminal::new(TestBackend::new(30, 3)).unwrap();
        term.draw(|frame| {
            render_options(
                frame,
                vec![
                    Line::raw("previous option"),
                    Line::raw("selected first line"),
                    Line::raw("selected second line"),
                    Line::raw("selected distinguishing end"),
                    Line::raw("next option"),
                ],
                1..4,
                frame.area(),
            );
        })
        .unwrap();
        let screen = term.backend().buffer();
        let last_line: String = (0..30).map(|x| screen[(x, 2)].symbol()).collect();
        assert_eq!(last_line.trim_end(), "selected distinguishing end");
    }

    /// A narrow terminal has no room for two columns: the preview moves under
    /// the options. The highlighted choice does not move with it.
    #[test]
    fn a_narrow_dialog_stacks_the_preview_under_the_options() {
        let dialog = dialog_with(vec!["alpha", "bravo", "charlie"]);
        let rows = paint_rows(&dialog, Some("PREVIEW-BODY"), 60, 30);
        let option_row = rows
            .iter()
            .position(|row| row.contains("[1] alpha"))
            .expect("first option");
        let preview_row = rows
            .iter()
            .position(|row| row.contains("PREVIEW-BODY"))
            .expect("preview body");
        // Under the options means after the last option and the pane label.
        assert_eq!(
            preview_row,
            option_row + 4,
            "the preview must be stacked under the options:\n{rows:?}"
        );
    }

    /// A preview that does not fit says so. A silent cut would read as
    /// "this is the whole preview".
    #[test]
    fn a_preview_that_does_not_fit_is_clipped_and_says_so() {
        let dialog = dialog_with(vec!["alpha", "bravo", "charlie"]);
        let long = (1..=20)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let rows = paint_rows(&dialog, Some(&long), 60, 24);
        let screen = rows.join("\n");
        assert!(
            screen.contains("more line"),
            "a clipped preview must say that it is clipped:\n{screen}"
        );
    }

    /// The preview is server text shown in the user's terminal: it must not
    /// be able to act on the screen.
    #[test]
    fn a_preview_cannot_act_on_the_terminal() {
        let dialog = dialog_with(vec!["alpha"]);
        let hostile = "\u{1b}[31mred\u{1b}[0m\u{7}bell\u{202e}";
        let screen = paint_rows(&dialog, Some(hostile), 60, 24).join("\n");
        assert!(
            !screen.contains('\u{1b}') && !screen.contains('\u{7}'),
            "the preview kept a terminal control character:\n{screen:?}"
        );
        assert!(
            !screen.contains('\u{202e}'),
            "the preview kept a direction override:\n{screen:?}"
        );
    }

    /// A question without a preview keeps the plain overlay: no empty pane,
    /// no reserved rows.
    #[test]
    fn a_question_without_a_preview_has_no_preview_pane() {
        let dialog = dialog_with(vec!["alpha"]);
        let screen = paint(&dialog, 60, 24);
        assert!(
            !screen.contains("Preview"),
            "an empty preview pane was drawn:\n{screen}"
        );
    }
}
