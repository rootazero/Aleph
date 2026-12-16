//! Presentation and scoped RPCs for the Core-owned thinking preference.
use crate::tui::{
    app::{AppState, Focus},
    rpc_jobs::{RpcJobs, RpcResult, RpcScope, RpcTag},
};
use aleph_client::AlephClient;
use aleph_protocol::thinking::{ThinkingOperation as Op, ThinkingView};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use serde_json::{json, Value};
use shared_ui_logic::transcript::Locale;

#[derive(Debug, Default)]
pub(crate) struct Picker {
    context: Option<(RpcScope, String, Option<String>)>,
    ticket: u64,
    inflight: Option<RpcTag>,
    refresh: bool,
    view: Option<ThinkingView>,
    pending: Option<Op>,
    resume: Option<(String, bool)>,
    pub open: bool,
    cursor: usize,
    rows: Rect,
    save_button: Rect,
    first: usize,
    error: Option<String>,
    preview: Option<String>,
}

impl Picker {
    pub fn available(&self) -> Option<&ThinkingView> {
        self.view.as_ref().filter(|v| !v.choices.is_empty())
    }
    pub fn invalidate(&mut self) {
        self.refresh = true;
    }
    fn selected(&self) -> Option<&str> {
        self.cursor
            .checked_sub(1)
            .and_then(|i| self.available()?.choices.get(i))
            .map(String::as_str)
    }
    fn accept(&mut self, view: ThinkingView) {
        self.cursor = view
            .choices
            .iter()
            .position(|v| Some(v) == view.effective.as_ref())
            .map_or(0, |i| i + 1);
        self.open &= !view.choices.is_empty();
        self.view = Some(view);
    }
    fn request(&self, key: &str) -> Option<(&'static str, Value)> {
        if let Some(op) = &self.pending {
            if key.is_empty() {
                return Some(("session.create", json!({})));
            }
            if let Some(v) = self.available() {
                let method = if matches!(op, Op::SaveDefault(_)) {
                    "thinking.set"
                } else {
                    "sessions.patch"
                };
                return Some((
                    method,
                    json!({"session_key":key,"revision":v.revision.as_ref()?,"model_key":v.model_key,"operation":op}),
                ));
            }
        }
        (self.refresh || self.resume.is_some()).then(|| {
            (
                "thinking.get",
                if key.is_empty() {
                    json!({})
                } else {
                    json!({"session_key": key})
                },
            )
        })
    }
}

fn idle(s: &AppState) -> bool {
    s.is_connected && s.current_run.is_none() && s.focus == Focus::Input && s.palette.is_none()
}

fn sync_context(s: &mut AppState, scope: &RpcScope) -> bool {
    let ctx = (
        scope.clone(),
        s.model_name.clone(),
        s.session_knobs().model_pin.map(str::to_owned),
    );
    if !s.is_connected || !s.gateway_commands.iter().any(|c| c.name == "thinking") {
        // Binding a new key temporarily empties the command catalog. Suspend
        // the user's confirmation until the bound catalog authorizes it.
        if s.is_connected
            && s.gateway_commands.is_empty()
            && s.thinking.pending.is_some()
            && s.thinking.context.as_ref() == Some(&ctx)
        {
            return false;
        }
        s.thinking = Picker {
            ticket: s.thinking.ticket,
            ..Default::default()
        };
        return false;
    }
    let input = idle(s);
    let p = &mut s.thinking;
    if p.context.as_ref() != Some(&ctx) {
        *p = Picker {
            context: Some(ctx),
            refresh: true,
            ticket: p.ticket,
            ..Default::default()
        };
    }
    if !input {
        p.open = false;
    }
    p.inflight.is_none()
}

pub(crate) fn poll<'a>(
    s: &mut AppState,
    client: &'a AlephClient,
    jobs: &mut RpcJobs<'a>,
    scope: &RpcScope,
) {
    if !sync_context(s, scope) {
        return;
    }
    let p = &mut s.thinking;
    if let Some((method, params)) = p.request(&scope.session_key) {
        p.ticket += 1;
        let tag = RpcTag {
            scope: scope.clone(),
            method,
            identity: format!("thinking-{}", p.ticket),
        };
        if jobs.enqueue(client, tag.clone(), Some(params)) {
            p.inflight = Some(tag);
            p.refresh = false;
        }
    }
}

pub(crate) fn finish(s: &mut AppState, completed: RpcResult) {
    let p = &mut s.thinking;
    if p.inflight.as_ref() != Some(&completed.tag) {
        return;
    }
    p.inflight = None;
    let method = completed.tag.method;
    if method == "session.create" {
        if let Ok(value) = &completed.result {
            if let Some(key) = value["session_key"].as_str().filter(|v| !v.is_empty()) {
                s.adopt_canonical_session_key(key);
                if let Some((scope, _, _)) = &mut s.thinking.context {
                    scope.session_key = key.into();
                    scope.generation = scope.generation.wrapping_add(1);
                }
                s.thinking.preview = s.thinking.view.take().map(|v| v.model_key);
                s.thinking.refresh = true;
                return;
            }
        }
    }
    match completed
        .result
        .map_err(|e| e.to_string())
        .and_then(|v| serde_json::from_value::<ThinkingView>(v).map_err(|e| e.to_string()))
    {
        Ok(v) => {
            if method != "thinking.get" {
                p.pending = None;
                p.open = false;
                p.error = None;
            }
            if p.pending.is_some()
                && (v.revision.is_none()
                    || v.choices.is_empty()
                    || p.preview.take().is_some_and(|key| key != v.model_key)
                    || (matches!(p.pending, Some(Op::SaveDefault(_))) && !v.can_save))
            {
                p.pending = None;
                p.accept(v);
                s.add_system_message(
                    "/thinking: model or permissions changed. Confirm again.".into(),
                );
                return;
            }
            p.accept(v);
            if let Some((value, legacy)) = p.resume.take() {
                open_or_apply(s, &value, legacy);
            }
        }
        Err(err) => {
            p.pending = None;
            let requested = p.resume.take().is_some();
            p.refresh = method != "thinking.get";
            if !p.refresh {
                p.view = None;
                p.open = false;
            }
            if p.refresh || requested {
                let msg = format!("/thinking: {err}");
                p.error = Some(msg.clone());
                s.add_system_message(msg);
            }
        }
    }
}

pub(crate) fn command(s: &mut AppState, value: &str, legacy: bool) {
    if !idle(s)
        || !s
            .gateway_commands
            .iter()
            .any(|c| c.name == if legacy { "think" } else { "thinking" })
    {
        s.add_system_message("/thinking unavailable".into());
        return;
    }
    if s.thinking.pending.is_none() {
        s.thinking.resume = Some((value.into(), legacy));
    }
}

fn open_or_apply(s: &mut AppState, value: &str, legacy: bool) {
    if !idle(s) {
        return;
    }
    let p = &mut s.thinking;
    let Some(v) = p.available() else {
        s.add_system_message("No available thinking levels".into());
        return;
    };
    if value.is_empty() {
        p.open = true;
        p.error = None;
        s.ctrl_c_count = 0;
    } else if legacy {
        p.pending = Some(Op::LegacySession(value.into()));
    } else if v.choices.iter().any(|c| c == value) {
        p.pending = Some(Op::SetSession(value.into()));
    } else {
        let msg = format!("Available levels: {}", v.choices.join(", "));
        s.add_system_message(msg);
    }
}

fn select(p: &mut Picker, save: bool) {
    if p.pending.is_some() || p.inflight.is_some() {
        return;
    }
    let value = p.selected().map(str::to_owned);
    p.pending = match (save, value) {
        (true, Some(level)) if p.available().is_some_and(|v| v.can_save) => {
            Some(Op::SaveDefault(level))
        }
        (true, _) => {
            p.error = Some("Select an allowed default level".into());
            None
        }
        (false, Some(level)) => Some(Op::SetSession(level)),
        (false, None) => Some(Op::ClearSession),
    };
}

pub(crate) fn key(s: &mut AppState, k: KeyEvent) -> bool {
    if !idle(s) {
        return false;
    }
    let p = &mut s.thinking;
    if k.kind != crossterm::event::KeyEventKind::Press {
        return p.open
            || (p.available().is_some() && matches!(k.code, KeyCode::BackTab | KeyCode::Tab));
    }
    if p.pending.is_some() && p.open {
        return true;
    }
    let Some(v) = p.available() else {
        return p.pending.is_some() && k.code == KeyCode::Enter;
    };
    let count = v.choices.len();
    let ctrl = k.modifiers == KeyModifiers::CONTROL;
    if !p.open {
        if (k.code == KeyCode::BackTab
            && (k.modifiers.is_empty() || k.modifiers == KeyModifiers::SHIFT))
            || (k.code == KeyCode::Tab && k.modifiers == KeyModifiers::SHIFT)
        {
            if p.pending.is_none() && p.inflight.is_none() {
                let i = v
                    .choices
                    .iter()
                    .position(|x| Some(x) == v.effective.as_ref())
                    .map_or(0, |i| (i + 1) % count);
                p.pending = Some(Op::SetSession(v.choices[i].clone()));
            }
            return true;
        }
        return p.pending.is_some() && k.code == KeyCode::Enter;
    }
    match k.code {
        KeyCode::Esc => p.open = false,
        KeyCode::Char('c') if ctrl => p.open = false,
        KeyCode::Up => p.cursor = (p.cursor + count) % (count + 1),
        KeyCode::Down => p.cursor = (p.cursor + 1) % (count + 1),
        KeyCode::Enter => select(p, false),
        KeyCode::Char('s') if ctrl => select(p, true),
        _ => {}
    }
    true
}

pub(crate) fn mouse(p: &mut Picker, m: MouseEvent) -> bool {
    if !p.open {
        return false;
    }
    if p.pending.is_none() && m.kind == MouseEventKind::Down(MouseButton::Left) {
        if p.save_button.contains((m.column, m.row).into()) {
            select(p, true);
        } else if p.rows.contains((m.column, m.row).into()) {
            p.cursor = p.first + usize::from(m.row - p.rows.y);
            select(p, false);
        } else {
            p.open = false;
        }
    }
    true
}

pub(crate) fn summary(v: &ThinkingView, locale: Locale) -> String {
    let level = v.effective.as_deref().unwrap_or("—");
    let reason = match (locale, v.reason.as_deref()) {
        (_, None) => return level.into(),
        (Locale::Zh, Some("output_limit")) => "输出限制",
        (Locale::Zh, _) => "档位不可用",
        (_, Some("output_limit")) => "output limit",
        _ => "unavailable",
    };
    format!("{}→{level} ({reason})", v.requested)
}

pub(crate) fn render(frame: &mut Frame, s: &mut AppState, input: Rect) {
    let locale = s.locale();
    let zh = locale == Locale::Zh;
    let p = &mut s.thinking;
    if !p.open {
        return;
    }
    let Some(v) = p.view.as_ref() else {
        return;
    };
    let height = input.y.min(v.choices.len() as u16 + 4);
    p.save_button = Rect::default();
    p.rows = Rect::default();
    if height < 4 || input.width < 3 {
        p.open = false;
        return;
    }
    let area = Rect::new(input.x, input.y - height, input.width.min(78), height);
    super::clear_overlay(frame, area);
    let title = if zh { "推理" } else { "Reasoning" };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {title} · {} ", summary(v, locale)));
    p.rows = block.inner(area);
    p.rows.height -= 1;
    p.first = (p.cursor + 1).saturating_sub(p.rows.height.into());
    let mut lines = Vec::new();
    for i in p.first..p.first + usize::from(p.rows.height) {
        let cursor = if p.cursor == i { "▸" } else { " " };
        let current = if i == 0 {
            v.source != "session"
        } else {
            v.source == "session" && v.requested == v.choices[i - 1]
        };
        let check = if current { "✓" } else { " " };
        let text = if i == 0 {
            let follow = if zh { "跟随默认" } else { "Follow default" };
            format!(
                "{follow} · {}",
                v.default_level
                    .as_deref()
                    .unwrap_or(if zh { "内置" } else { "builtin" })
            )
        } else {
            let level = &v.choices[i - 1];
            let default = if Some(level) == v.default_level.as_ref() {
                if zh {
                    " 默认"
                } else {
                    " default"
                }
            } else {
                ""
            };
            let budget = v
                .budgets
                .get(level)
                .map(|v| format!(" · {v} tokens"))
                .unwrap_or_default();
            let (cn, en) = match level.as_str() {
                "off" => ("关闭推理", "No extended reasoning"),
                "minimal" => ("简短推理", "Brief"),
                "low" => ("轻量推理", "Light"),
                "medium" => ("均衡推理", "Balanced"),
                "high" => ("深度推理", "Deep"),
                "xhigh" => ("超高强度", "Extra high"),
                "max" => ("最高强度", "Maximum"),
                _ => ("", ""),
            };
            format!("{level}{default}{budget} · {}", if zh { cn } else { en })
        };
        let mut line = Line::from(format!("{cursor} {check} {text}"));
        if i == p.cursor {
            line = line.style(Style::default().add_modifier(Modifier::REVERSED));
        }
        lines.push(line);
    }
    let enter = if zh {
        "Enter 会话 · "
    } else {
        "Enter session · "
    };
    let save = if zh {
        "Ctrl+S 设为默认"
    } else {
        "Ctrl+S set default"
    };
    let cancel = if zh {
        "Esc/Ctrl+C 取消"
    } else {
        "Esc/Ctrl+C cancel"
    };
    let footer = if let Some(message) = &p.error {
        message.clone()
    } else if v.can_save {
        let offset = Line::from(enter).width() as u16;
        p.save_button = Rect::new(
            p.rows.x + offset,
            p.rows.bottom(),
            (Line::from(save).width() as u16).min(p.rows.width.saturating_sub(offset)),
            1,
        );
        format!("{enter}{save} · {cancel}")
    } else {
        format!("{enter}{cancel}")
    };
    lines.push(Line::from(footer));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn state() -> AppState {
        let mut s = AppState::new("s".into(), "model".into());
        s.gateway_commands = crate::tui::command_tree::CommandEntry::parse_from_json(
            &json!({"commands":[{"name":"thinking","source_type":"builtin","internal_id":"thinking.select"}]}),
        );
        s.thinking.accept(serde_json::from_value(json!({"choices":["low","high"],"requested":"high","effective":"high","source":"session","default_level":"low","can_save":true,"revision":"r","model_key":"m","budgets":{"high":8192}})).unwrap());
        s
    }
    fn press(s: &mut AppState, code: KeyCode, mods: KeyModifiers) -> bool {
        key(s, KeyEvent::new(code, mods))
    }
    #[test]
    fn thinking_picker_commands_and_wrap() {
        let mut s = state();
        open_or_apply(&mut s, "invalid", false);
        assert!(s.thinking.pending.is_none());
        open_or_apply(&mut s, "high", false);
        let (method, params) = s.thinking.request("s").unwrap();
        assert_eq!(method, "sessions.patch");
        assert_eq!(
            params,
            json!({"session_key":"s","model_key":"m","revision":"r","operation":{"set_session":"high"}})
        );
        for code in [KeyCode::BackTab, KeyCode::Tab] {
            s.thinking.pending = None;
            assert!(press(&mut s, code, KeyModifiers::SHIFT));
            assert_eq!(
                s.thinking.request("s").unwrap().1["operation"]["set_session"],
                "low"
            );
        }
        s.current_run = Some("busy".into());
        assert!(!press(&mut s, KeyCode::BackTab, KeyModifiers::NONE));
        s.current_run = None;
        s.focus = Focus::Chat;
        assert!(!press(&mut s, KeyCode::BackTab, KeyModifiers::NONE));
    }
    #[test]
    fn thinking_picker_enter_follow_cancel_and_duplicate_save() {
        let mut s = state();
        for (code, mods) in [
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            open_or_apply(&mut s, "", false);
            assert!(press(&mut s, code, mods));
            assert!(!s.thinking.open && s.thinking.pending.is_none());
            assert_eq!(s.focus, Focus::Input);
            assert_eq!(s.ctrl_c_count, 0);
        }
        open_or_apply(&mut s, "", false);
        press(&mut s, KeyCode::Down, KeyModifiers::NONE);
        press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            s.thinking.request("s").unwrap().1["operation"],
            "clear_session"
        );
        for source in ["default", "session"] {
            let mut s = state();
            s.thinking.view.as_mut().unwrap().source = source.into();
            open_or_apply(&mut s, "", false);
            press(&mut s, KeyCode::Up, KeyModifiers::NONE);
            press(&mut s, KeyCode::Char('s'), KeyModifiers::CONTROL);
            let (method, params) = s.thinking.request("s").unwrap();
            assert_eq!(method, "thinking.set");
            assert_eq!(params["operation"], json!({"save_default":"low"}));
            press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(s.thinking.request("s").unwrap().0, "thinking.set");
            assert_eq!(s.thinking.available().unwrap().requested, "high");
        }
    }
    #[test]
    fn thinking_picker_stale_denied_and_model_change() {
        let mut s = state();
        let mut v = s.thinking.view.clone().unwrap();
        v.can_save = false;
        s.thinking.accept(v.clone());
        open_or_apply(&mut s, "", false);
        press(&mut s, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(s.thinking.pending.is_none());
        v.effective = Some("low".into());
        v.reason = Some("level_unavailable".into());
        v.choices.pop();
        s.thinking.accept(v.clone());
        assert!(summary(s.thinking.available().unwrap(), Locale::En).contains("high→low"));
        v.choices.clear();
        s.thinking.accept(v);
        assert!(s.thinking.available().is_none() && !s.thinking.open);
        let old = state().thinking.view.unwrap();
        finish(
            &mut s,
            RpcResult {
                tag: RpcTag {
                    scope: RpcScope {
                        session_key: "old".into(),
                        generation: 0,
                    },
                    method: "thinking.get",
                    identity: "old".into(),
                },
                result: Ok(json!(old)),
            },
        );
        assert!(s.thinking.available().is_none());
        s.thinking.accept(old);
        assert_eq!(
            s.thinking.available().unwrap().effective.as_deref(),
            Some("high")
        );
    }
    #[test]
    fn thinking_picker_binding_survives_catalog_refresh_only_in_original_context() {
        let mut s = state();
        let scope = RpcScope {
            session_key: "s".into(),
            generation: 1,
        };
        let view = s.thinking.view.take().unwrap();
        assert!(sync_context(&mut s, &scope));
        s.thinking.accept(view);
        select(&mut s.thinking, true);
        let commands = std::mem::take(&mut s.gateway_commands);
        assert!(!sync_context(&mut s, &scope));
        s.gateway_commands = commands;
        assert!(sync_context(&mut s, &scope));
        assert_eq!(s.thinking.request("s").unwrap().0, "thinking.set");
        s.gateway_commands.clear();
        s.model_name = "changed".into();
        assert!(!sync_context(&mut s, &scope));
        assert!(s.thinking.pending.is_none());
    }

    #[test]
    fn thinking_picker_click_default_and_ignore_releases() {
        let mut s = state();
        open_or_apply(&mut s, "", false);
        let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
        term.draw(|f| render(f, &mut s, Rect::new(0, 17, 100, 3)))
            .unwrap();
        assert!(key(
            &mut s,
            KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                crossterm::event::KeyEventKind::Release
            )
        ));
        assert!(s.thinking.pending.is_none());
        let row = s.thinking.rows.bottom();
        assert!(mouse(
            &mut s.thinking,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 19,
                row,
                modifiers: KeyModifiers::NONE
            }
        ));
        assert_eq!(
            s.thinking.request("s").unwrap().1["operation"]["save_default"],
            "high"
        );
    }

    #[test]
    fn thinking_picker_renders_real_frame_and_mouse_selects() {
        let mut s = state();
        open_or_apply(&mut s, "", false);
        press(&mut s, KeyCode::Up, KeyModifiers::NONE);
        for width in [100, 38] {
            let mut term = Terminal::new(TestBackend::new(width, 20)).unwrap();
            term.draw(|f| render(f, &mut s, Rect::new(0, 17, width, 3)))
                .unwrap();
            let lines = term
                .backend()
                .buffer()
                .content
                .chunks(width.into())
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                lines.contains("8192 tokens") && lines.contains("▸") && lines.contains("✓"),
                "{lines}"
            );
        }
        let row = s.thinking.rows.y + 1;
        assert!(mouse(
            &mut s.thinking,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 3,
                row,
                modifiers: KeyModifiers::NONE
            }
        ));
        assert_eq!(
            s.thinking.request("s").unwrap().1["operation"]["set_session"],
            "low"
        );
    }
}
