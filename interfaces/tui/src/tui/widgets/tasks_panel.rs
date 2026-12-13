use aleph_protocol::plan::{PlanItemStatus, PlanSnapshot};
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
    let total = plan.total();
    let count = if expanded { total } else { total.min(4) };
    let rows = count.saturating_add(1 + usize::from(total > 4));
    budget.min(u16::try_from(rows).unwrap_or(u16::MAX))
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
    let pinned = indices
        .first()
        .is_some_and(|&i| plan.items[i].status == PlanItemStatus::InProgress);
    let control = rows.total() > 4 && area.height >= 3;
    let inline = control && area.height == 3;
    let available = usize::from(area.height) - 1 - usize::from(control && !inline);
    let fixed = usize::from(pinned).min(available);
    if panel.expanded && available > fixed {
        panel.max_offset = indices.len().saturating_sub(available);
    }
    panel.offset = panel.offset.min(panel.max_offset);

    let colors = theme();
    let muted = Style::default().fg(colors.muted);
    let title = Style::default()
        .fg(colors.primary)
        .add_modifier(Modifier::BOLD);
    let mut header = format!("  Todos ({}/{})", rows.done_count(), rows.total());
    if let Some(objective) = &plan.objective {
        header.push_str(" · ");
        header.push_str(objective);
    }
    let line = |text, style| fit_line(Line::from(Span::styled(text, style)), area.width.into());
    let mut lines = vec![line(header, title)];
    let visible = indices[..fixed]
        .iter()
        .chain(indices[fixed..].iter().skip(panel.offset))
        .take(available);
    for (position, &source) in visible.enumerate() {
        let item = &plan.items[source];
        let (glyph, style) = match item.status {
            PlanItemStatus::Completed => ("✓", muted.add_modifier(Modifier::DIM)),
            PlanItemStatus::InProgress => ("◐", title.fg(colors.tool_running)),
            PlanItemStatus::Pending => ("○", Style::default().fg(colors.primary)),
        };
        let guide = if position + 1 == available {
            "└"
        } else {
            "├"
        };
        lines.push(line(
            format!("  {guide} {glyph} #{} {}", rows.number(source), item.text),
            style,
        ));
    }
    if control {
        use aleph_protocol::terminate::UiLocale;
        let caption = match (UiLocale::from_env(), panel.expanded) {
            (UiLocale::Zh, true) => "  收起".to_owned(),
            (UiLocale::En, true) => "  collapse".to_owned(),
            (UiLocale::Zh, false) => format!("  more {} 条", rows.total() - available),
            (UiLocale::En, false) => format!("  more {}", rows.total() - available),
        };
        let button = line(caption, title);
        let y = if inline { area.y } else { area.bottom() - 1 };
        panel.control = Rect::new(area.x, y, button.width() as u16, 1);
        if inline {
            let mut header = std::mem::replace(&mut lines[0], button);
            lines[0].spans.append(&mut header.spans);
        } else {
            lines.push(button);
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
        for (n, height) in [(1, 2), (4, 5), (5, 6), (12, 6)] {
            plan.items.resize(
                n,
                PlanItem {
                    text: "step".into(),
                    number: None,
                    status: PlanItemStatus::Completed,
                },
            );
            assert_eq!(tasks_panel_height(Some(&plan), true, false, 9), height);
        }
        assert_eq!(tasks_panel_height(Some(&plan), true, true, 9), 9);
        assert_eq!(tasks_panel_height(Some(&plan), false, true, 9), 0);
    }
}
