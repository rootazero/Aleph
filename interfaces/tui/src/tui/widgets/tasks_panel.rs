use aleph_protocol::plan::{PlanItemStatus, PlanSnapshot};
use aleph_protocol::terminate::UiLocale;
use ratatui::{
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use shared_ui_logic::session_plan::PlanView;

use super::compact::fit_line;
use crate::tui::theme::theme;

#[derive(Debug, Default)]
pub struct TasksPanel {
    pub expanded: bool,
    pub offset: usize,
    pub area: Rect,
    control: Rect,
    max_offset: usize,
}

impl TasksPanel {
    pub fn expand(&mut self, expanded: bool) {
        self.expanded = expanded;
        if !expanded {
            self.offset = 0;
        }
    }

    pub fn scroll(&mut self, delta: isize) {
        if self.expanded {
            self.offset = self
                .offset
                .saturating_add_signed(delta)
                .min(self.max_offset);
        }
    }

    pub fn click(&mut self, point: Position) {
        if self.control.contains(point) {
            self.expand(!self.expanded);
        }
    }
}

#[must_use]
pub fn tasks_panel_height(
    plan: Option<&PlanSnapshot>,
    visible: bool,
    expanded: bool,
    budget: u16,
) -> u16 {
    let Some(plan) = plan.filter(|p| visible && p.has_content()) else {
        return 0;
    };
    let items = if expanded { plan.total() } else { 0 };
    budget.min(u16::try_from(items.saturating_add(1)).unwrap_or(u16::MAX))
}

pub fn render_tasks_panel(frame: &mut Frame, view: &PlanView, panel: &mut TasksPanel, area: Rect) {
    panel.area = area;
    panel.control = Rect::default();
    panel.max_offset = 0;
    let Some(plan) = view.snapshot().filter(|_| !area.is_empty()) else {
        panel.offset = 0;
        return;
    };
    let rows = view.rows();
    let indices = rows.visible(panel.expanded);
    let available = usize::from(area.height - 1);
    if panel.expanded && available > 0 {
        panel.max_offset = indices.len().saturating_sub(available);
    }
    panel.offset = panel.offset.min(panel.max_offset);

    let colors = theme();
    let muted = Style::default().fg(colors.muted);
    let title = Style::default()
        .fg(colors.primary)
        .add_modifier(Modifier::BOLD);
    let width = usize::from(area.width);
    if plan.items.is_empty() {
        if let Some(objective) = &plan.objective {
            let line = Line::from(Span::styled(objective.clone(), title));
            frame.render_widget(Paragraph::new(fit_line(line, width)), area);
        }
        return;
    }
    let task = |source: usize| {
        let item = &plan.items[source];
        let (glyph, style) = match item.status {
            PlanItemStatus::Completed => ("✓", muted.add_modifier(Modifier::DIM)),
            PlanItemStatus::InProgress => ("◐", title.fg(colors.tool_running)),
            PlanItemStatus::Pending => ("○", Style::default().fg(colors.primary)),
        };
        Span::styled(
            format!("{glyph} #{} {}", rows.number(source), item.text),
            style,
        )
    };
    let mut header = Line::from(Span::styled(
        format!("{}/{}", rows.done_count(), rows.total()),
        title,
    ));
    let button = if panel.expanded {
        let label = match UiLocale::from_env() {
            UiLocale::Zh => "收起",
            UiLocale::En => "Collapse",
        };
        Some(Span::styled(label, title))
    } else {
        if let Some(&active) = indices.first() {
            header.push_span("  ");
            header.push_span(task(active));
        }
        let more = rows.total() - indices.len();
        (more > 0).then(|| Span::styled(format!("{more} more"), title))
    };
    if let Some(button) = button {
        header = fit_line(header, width.saturating_sub(2 + button.width()));
        header.push_span("  ");
        panel.control = Rect::new(
            area.x + header.width() as u16,
            area.y,
            button.width() as u16,
            1,
        );
        header.push_span(button);
    } else {
        header = fit_line(header, width);
        if !indices.is_empty() {
            panel.control = Rect::new(area.x, area.y, header.width() as u16, 1);
        }
    }
    let mut lines = vec![header];
    if panel.expanded {
        for &source in indices.iter().skip(panel.offset).take(available) {
            lines.push(fit_line(Line::from(task(source)), width));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::plan::PlanItem;

    #[test]
    fn tasks_panel_reserves_only_the_rows_it_can_use() {
        let mut plan = PlanSnapshot::default();
        assert_eq!(tasks_panel_height(None, true, true, 9), 0);
        assert_eq!(tasks_panel_height(Some(&plan), true, true, 9), 0);
        plan.objective = Some("ship it".into());
        assert_eq!(tasks_panel_height(Some(&plan), true, false, 9), 1);
        for (n, height) in [(1, 2), (4, 5), (5, 6), (12, 9)] {
            plan.items.resize(
                n,
                PlanItem {
                    text: "step".into(),
                    number: None,
                    status: PlanItemStatus::Completed,
                },
            );
            assert_eq!(tasks_panel_height(Some(&plan), true, false, 9), 1);
            assert_eq!(tasks_panel_height(Some(&plan), true, true, 9), height);
        }
        assert_eq!(tasks_panel_height(Some(&plan), false, true, 9), 0);
    }
}
