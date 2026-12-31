// Chat area widget: renders the scrollable message list with support for
// user messages, assistant messages (with reasoning, tool blocks, markdown),
// system messages, and streaming assistant content.

use std::collections::{HashMap, HashSet};

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
    Frame,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use shared_ui_logic::transcript::DiffViewMode;
use shared_ui_logic::transcript::{
    fmt_duration_ms, group_tool_rows, step_headline, turn_summary_text, DetailLevel, Locale,
    Modality, RowBody, RowStatus, StepEntry, StepStatus, StepTool, ToolRow, TranscriptEntry,
    TuiAttachment,
};

use crate::tui::app::AppState;
use crate::tui::markdown::{
    markdown_to_lines, markdown_to_lines_incremental, StreamLines, StreamPrefix,
};
use crate::tui::regions::RegionKind;
use crate::tui::theme::theme;

use super::header::{self, header_lines};
#[cfg(test)]
use super::tool_row::KEY_MODALITY;
use super::tool_row::{render_tool_group, render_tool_row};
use crate::tui::slash::ToolProgressMode;

/// A click target the current frame actually painted, in rows from the top of
/// the visible window.
///
/// Row indices rather than `Rect`s because this is produced by the line
/// builder, which knows nothing about where on the screen the window lands —
/// that translation happens once, in `render_chat_area`.
struct VisibleToggle {
    out_row: usize,
    row_id: String,
}

use super::chat_reveal::{RowReveal, RowRevealPhase};

/// Per-message rendered-line cache, owned by `AppState` across frames.
/// Changes from the reducer explicitly evict affected Step rows; global
/// changes to palette, detail and highlighting also invalidate rendered lines.

#[derive(Debug, Default)]
pub struct LineCache {
    pub(crate) reveal: RowReveal,
    last_live_layout: Option<LiveLayout>,
    entries: HashMap<usize, CachedEntry>,
    theme_name: Option<String>,
    /// Fine-grained incremental cache for the ONE currently-streaming
    /// message's markdown conversion (see `markdown_to_lines_incremental`).
    /// Distinct from `entries` above: that whole-message cache deliberately
    /// never caches a streaming message (its content grows every tick), so
    /// this is the only cache the streaming message gets, and it caches at
    /// the safe-prefix-offset granularity rather than the whole message.
    /// The `Rc`-shared prefix lines are reused across frames with zero deep
    /// copies; a mid-stream resize invalidates via `StreamPrefix::width`.
    streaming_markdown_cache: Option<StreamPrefix>,
    /// The message index this `streaming_markdown_cache` belongs to. Reset
    /// (along with the cache above) whenever the streaming message changes
    /// — e.g. a new turn starts streaming — so the new message doesn't
    /// inherit a stale safe-offset from the previous one.
    streaming_message_idx: Option<usize>,
}

#[derive(Debug)]
struct LiveLayout {
    width: u16,
    total: usize,
    offset: usize,
    top: Option<(String, usize)>,
}

fn entry_key(entry: &TranscriptEntry) -> Option<&str> {
    match entry {
        TranscriptEntry::UserText { id, .. }
        | TranscriptEntry::AssistantText { id, .. }
        | TranscriptEntry::Reasoning { id, .. }
        | TranscriptEntry::SystemNotice { id, .. } => Some(id),
        TranscriptEntry::Step(step) => Some(&step.id),
        TranscriptEntry::Tool(tool) => Some(&tool.id),
        TranscriptEntry::ToolGroup(group) => group.rows.first().map(|tool| tool.id.as_str()),
        TranscriptEntry::TurnSummary(_) => None,
    }
}

#[derive(Debug)]
struct CachedEntry {
    kind: MessageKind,
    /// Full fingerprint for legacy text rows (see [`content_fingerprint`]);
    /// Step rows use identity/status plus explicit reducer invalidation.
    /// Length alone cannot detect a same-size replacement.
    fingerprint: u64,
    width: u16,
    /// Which syntax-highlighting generation these lines were built with.
    ///
    /// Not derivable from the message: `syntect` loads on a background
    /// thread, so the same content at the same width renders plain before the
    /// load lands and coloured after. Without this key the transcript keeps
    /// whichever state each message happened to be rendered in, and a reader
    /// gets a mix of highlighted and plain code blocks that never converges.
    highlight_generation: u64,
    partial: bool,
    lines: Vec<Line<'static>>,
    /// Offsets into `lines` that toggle this entry's fold, from the renderer
    /// that emitted them. Cached beside the lines because they are only true
    /// of *these* lines: a cache hit that re-derived them would be re-deriving
    /// them from content that is no longer what was drawn.
    toggles: Vec<(usize, String)>,
}

impl LineCache {
    pub fn invalidate_changes(
        &mut self,
        changes: &[shared_ui_logic::transcript::Change],
        messages: &[TranscriptEntry],
    ) {
        use shared_ui_logic::transcript::Change;
        for change in changes {
            match change {
                Change::NeedsResync => {}
                Change::Inserted(id) | Change::Removed(id) | Change::Updated(id) => {
                    let index = messages.iter().position(|m| match m {
                        TranscriptEntry::Step(s) => {
                            s.id == *id || s.tools.iter().any(|r| r.id == *id)
                        }
                        TranscriptEntry::Tool(r) => r.id == *id,
                        TranscriptEntry::UserText { id: entry, .. }
                        | TranscriptEntry::AssistantText { id: entry, .. }
                        | TranscriptEntry::Reasoning { id: entry, .. }
                        | TranscriptEntry::SystemNotice { id: entry, .. } => entry == id,
                        _ => false,
                    });
                    if let Some(index) = index {
                        if matches!(change, Change::Inserted(_) | Change::Removed(_)) {
                            self.entries.retain(|&key, _| key < index);
                        } else {
                            self.entries.remove(&index);
                        }
                    } else {
                        self.entries.clear();
                    }
                    self.streaming_markdown_cache = None;
                    self.streaming_message_idx = None;
                }
            }
        }
    }
}

/// Cheap discriminant for a `TranscriptEntry`, used only to invalidate the
/// cache safely across `messages.insert(at, ...)` (peer messages can be
/// inserted before the streaming tail, shifting its index — see
/// `app/events.rs::StreamEvent::...` peer-message handling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageKind {
    User,
    Assistant,
    Reasoning,
    Tool,
    ToolGroup,
    Step,
    TurnSummary,
    System,
}

/// Full content fingerprint for legacy text cache validation.
///
/// Sampling only the ends misses a same-length edit in the middle. Legacy
/// text rows therefore hash their bytes; settled Step bodies rely on reducer
/// change invalidation instead. No runtime throughput claim is made here.
fn content_fingerprint(content: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut h);
    h.finish()
}

/// A tool row's rendered appearance changes without its text changing — the
/// status settles, a duration arrives, a body is replaced by a diff — so its
/// fingerprint has to cover those, not just a string.
fn tool_fingerprint(row: &ToolRow) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    row.id.hash(&mut h);
    row.summary.display_name.hash(&mut h);
    row.summary.args_text.hash(&mut h);
    row.expanded.hash(&mut h);
    match &row.status {
        RowStatus::Pending => 0u8.hash(&mut h),
        RowStatus::Running { .. } => 1u8.hash(&mut h),
        RowStatus::Ok { duration_ms } => {
            2u8.hash(&mut h);
            duration_ms.hash(&mut h);
        }
        RowStatus::Err {
            duration_ms,
            message,
        } => {
            3u8.hash(&mut h);
            duration_ms.hash(&mut h);
            message.hash(&mut h);
        }
    }
    match &row.body {
        RowBody::None => 0u8.hash(&mut h),
        RowBody::Text(t) => {
            1u8.hash(&mut h);
            content_fingerprint(t).hash(&mut h);
        }
        RowBody::FileChanges(c) => {
            2u8.hash(&mut h);
            c.len().hash(&mut h);
            for change in c {
                change.path.hash(&mut h);
                change.added.hash(&mut h);
                change.removed.hash(&mut h);
                change.unavailable.hash(&mut h);
                change.hunks.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn message_kind_and_fingerprint(message: &TranscriptEntry) -> (MessageKind, u64) {
    match message {
        TranscriptEntry::UserText { text, .. } => (MessageKind::User, content_fingerprint(text)),
        TranscriptEntry::AssistantText { markdown, .. } => {
            (MessageKind::Assistant, content_fingerprint(markdown))
        }
        TranscriptEntry::Reasoning { text, .. } => {
            (MessageKind::Reasoning, content_fingerprint(text))
        }
        // A RUNNING row is deliberately never cached by the caller (its
        // spinner is a function of the clock), so this fingerprint only has to
        // be right for settled ones.
        TranscriptEntry::Tool(row) => (MessageKind::Tool, tool_fingerprint(row)),
        TranscriptEntry::ToolGroup(g) => {
            let mut acc = 0u64;
            for r in &g.rows {
                acc = acc.rotate_left(7) ^ tool_fingerprint(r);
            }
            (MessageKind::ToolGroup, acc)
        }
        TranscriptEntry::Step(s) => {
            // Reducer Change ids evict changed entries as frames arrive;
            // settled historical Steps never rehash their full bodies per frame.
            let mut fingerprint = content_fingerprint(&s.id);
            fingerprint ^= match s.status {
                StepStatus::Live => 1,
                StepStatus::Settled => 2,
                StepStatus::Pending => 3,
            };
            fingerprint ^= s.ended_ms.unwrap_or(0).rotate_left(9);
            (MessageKind::Step, fingerprint)
        }
        TranscriptEntry::TurnSummary(s) => (
            MessageKind::TurnSummary,
            content_fingerprint(&turn_summary_text(s)),
        ),
        TranscriptEntry::SystemNotice { text, .. } => {
            (MessageKind::System, content_fingerprint(text))
        }
    }
}

/// The docked control that undoes a scroll-up, and the key that does the same.
///
/// One string so the button and the key binding cannot drift apart — the
/// label is the only place a reader is told which key this is (判据 §1).
pub(crate) const BACK_TO_BOTTOM: &str = " \u{2193} Back to bottom \u{b7} ctrl+end ";

#[cfg(test)]
#[path = "sticky_render_tests.rs"]
mod sticky_render_tests;
/// Its wording when rows landed below the reader while they were scrolled up.
const BACK_TO_BOTTOM_UNSEEN: &str = " \u{2193} New output \u{b7} ctrl+end ";

/// Render the chat area with all messages, handling scrolling.
pub fn render_chat_area(frame: &mut Frame, state: &mut AppState, area: Rect) {
    // The welcome hero can shrink to one identity row. Clear the whole pane,
    // including its gutters, before painting the shorter transcript.
    frame.render_widget(Clear, area);
    let colors = theme();
    frame.buffer_mut().set_style(
        area,
        Style::default().fg(colors.primary).bg(colors.background),
    );

    // The transcript is an open reading surface. Keep a single-column gutter
    // without spending rows or columns on a titled rectangle.
    let inner = area.inner(ratatui::layout::Margin {
        horizontal: 1,
        vertical: 0,
    });

    // Rebuilt from scratch every frame, because the transcript reflows every
    // frame — see `regions.rs` for why a maintained table would be the copy
    // that lies.
    state.regions.clear();

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let content_width = inner.width;
    let visible_height = inner.height as usize;

    // Render only the visible window: pass 1 ensures every message's lines
    // exist (settled ones in the per-message cache, the streaming one via
    // its incremental prefix cache) and records line counts; pass 2 clones
    // out just the rows the window intersects. The previous implementation
    // assembled the FULL transcript (`entry.lines.clone()` per message,
    // then `visible_lines.to_vec()` on top) on every frame — O(transcript)
    // deep copies per draw, 20x/s while a spinner runs.
    let modality = state.modality();
    let verbose = state.verbose;
    let scroll_offset = state.scroll_offset;
    // Built before the cache is borrowed mutably, and owned, so nothing of
    // `state` stays borrowed across the call.
    let header = header_lines(
        header::VERSION,
        &state.model_name,
        state.directory.label(),
        content_width,
        !state
            .messages
            .iter()
            .any(|entry| !matches!(entry, TranscriptEntry::SystemNotice { .. }))
            && visible_height >= 12,
    );
    let viewport = build_visible_lines_anchored(
        &header,
        &state.messages,
        verbose,
        now_ms(),
        content_width,
        &mut state.chat_line_cache,
        modality,
        scroll_offset,
        visible_height,
        state.detail,
        state.diff_view_mode,
        state.tool_progress_mode,
        &state.step_overrides,
        Some((&mut state.sticky_user, &state.session_key)),
    );
    let total_lines = viewport.total;
    let visible = viewport.lines;
    let hits = viewport.hits;
    state.scroll_offset = viewport.offset;
    // Write the offset back clamped to what the transcript can actually
    // reach. `visible_window` already clamps for its own arithmetic, so the
    // frame would look right either way; what this buys is the NEXT
    // keystroke. `Home` maps to `usize::MAX / 2`, and without this an
    // unreachable offset makes every following `scroll_down` a no-op the
    // reader sees nothing change from, and gives the scrollbar a position
    // nobody is at.
    //
    // Once, here, from the heights this frame measured. A pre-pass clamp
    // against the cache's last-known heights was written first and deleted:
    // a mutation run left it green with the guard removed, which is the
    // tell for a second derivation that can never be the one that fires
    // (判据 §2, §12).
    state.scroll_offset = state
        .scroll_offset
        .min(total_lines.saturating_sub(visible_height));

    // One row per line, no wrapping. `build_visible_lines` counts logical
    // lines and sized this window in them, so a line that wrapped to two rows
    // would push the newest content off the bottom and shift every click
    // target below it by one.
    let rows: Vec<Line<'static>> = visible
        .into_iter()
        .map(|line| clip_to_width(line, content_width))
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);

    for hit in hits {
        let Ok(dy) = u16::try_from(hit.out_row) else {
            continue;
        };
        if dy >= inner.height {
            continue;
        }
        state.regions.push(
            Rect {
                x: inner.x,
                y: inner.y + dy,
                width: inner.width,
                height: 1,
            },
            RegionKind::ToggleRow,
            hit.row_id,
        );
    }

    render_back_to_bottom(frame, state, inner);
    render_sticky_user(frame, state, inner, total_lines, &viewport.user_rows);
}

fn render_sticky_user(
    frame: &mut Frame,
    state: &mut AppState,
    inner: Rect,
    total: usize,
    user_rows: &[(String, super::sticky_user::UserPlacement)],
) {
    let (_, viewport_end) = visible_window(total, usize::from(inner.height), state.scroll_offset);
    let Some(id) = super::sticky_user::select_user_id(user_rows, viewport_end) else {
        return;
    };
    let Some(message_text) = state.messages.iter().find_map(|entry| match entry {
        TranscriptEntry::UserText {
            id: entry_id, text, ..
        } if entry_id == id => Some(text.as_str()),
        _ => None,
    }) else {
        return;
    };
    // A compact floating chip, always painted at the top of the chat area.
    let Some(text) = super::sticky_user::label(message_text, inner.width.min(48), inner.height)
    else {
        return;
    };
    let text_width = UnicodeWidthStr::width(text.as_str()) as u16;
    let chip = Rect {
        width: text_width,
        height: 1,
        ..inner
    };
    // Paint the whole top row with the user surface so the sticky context does
    // not leave a stale/reset strip over the transcript row beneath it. The
    // visible text remains compact (capped by `label`), while only the chip
    // itself is registered as the clickable shield.
    let style = Style::default().fg(theme().muted).bg(theme().user_bg);
    let paint = Rect {
        width: inner.width,
        ..chip
    };
    frame.render_widget(Paragraph::new(text).style(style), paint);
    let label_width = UnicodeWidthStr::width(super::sticky_user::JUMP_LABEL) as u16;
    let action = Rect {
        x: inner.x + text_width.saturating_sub(label_width),
        width: label_width,
        ..chip
    };
    frame.render_widget(
        Paragraph::new(super::sticky_user::JUMP_LABEL).style(style.fg(theme().primary)),
        action,
    );
    state
        .regions
        .push(chip, RegionKind::StickyUserShield, String::new());
    state.regions.push_jump(
        action,
        crate::tui::regions::JumpTarget {
            session_key: state.session_key.clone(),
            generation: state.transcript_generation,
            entry_id: id.to_owned(),
        },
    );
}

/// Truncate a line to `width` columns, marking the cut with `…`.
///
/// # Why every row is clipped, rather than each producer wrapping
///
/// This widget counts *logical* lines to size its scroll window and paints
/// one row per line. A line wider than the pane would wrap to two rows, and
/// then the count and the paint disagree: the transcript's newest row falls
/// off the bottom, and every click target below the wrap sits one row from
/// where it was drawn.
///
/// Most producers already wrap to width on their own — markdown,
/// `render_system_message`, `render_reasoning`. Three do not, for reasons
/// that are theirs rather than oversights: a tool header is one unbreakable
/// `Bash(cargo test …)`, a diff row would have to re-emit its gutter on a
/// continuation to stay readable, and a turn summary is a single sentence
/// that simply gets long. Rather than ask each of them to remember, the
/// invariant is enforced once, here, at the only place that knows both the
/// line and the pane it is about to be painted into (判据 §12). For the
/// producers that already fit, this is a measurement and nothing else.
fn clip_to_width(line: Line<'static>, width: u16) -> Line<'static> {
    let budget = width as usize;
    if budget == 0 {
        return Line::default();
    }
    let total: usize = line
        .spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    if total <= budget {
        return line;
    }
    // One column goes to the ellipsis that says a cut happened: a reader who
    // cannot see the cut reads a truncated path as the whole path.
    let keep = budget - 1;
    let style = line.style;
    let alignment = line.alignment;
    let mut used = 0usize;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 1);
    for span in line.spans {
        let w = UnicodeWidthStr::width(span.content.as_ref());
        if used + w <= keep {
            used += w;
            spans.push(span);
            continue;
        }
        // Split inside this span, by accumulated COLUMNS and on a char
        // boundary — a byte split would panic on the first CJK row, and a
        // char count would under-fill a line of them by half.
        let mut text = String::new();
        for ch in span.content.chars() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > keep {
                break;
            }
            used += cw;
            text.push(ch);
        }
        if !text.is_empty() {
            spans.push(Span::styled(text, span.style));
        }
        break;
    }
    spans.push(Span::styled(
        "\u{2026}".to_string(),
        Style::default().fg(theme().muted),
    ));
    let mut clipped = Line::from(spans).style(style);
    clipped.alignment = alignment;
    clipped
}

/// The docked `[ ↓ Back to bottom ]` control, shown only while the reader is
/// somewhere else.
///
/// Painted over the transcript's last row rather than in a reserved row of
/// its own: a row reserved for it would change the transcript's height every
/// time the user scrolled, reflowing the thing they are trying to read.
fn render_back_to_bottom(frame: &mut Frame, state: &mut AppState, inner: Rect) {
    if state.scroll_offset == 0 {
        return;
    }
    let label = if state.unseen_below {
        BACK_TO_BOTTOM_UNSEEN
    } else {
        BACK_TO_BOTTOM
    };
    let Ok(label_width) = u16::try_from(UnicodeWidthStr::width(label)) else {
        return;
    };
    if label_width > inner.width || inner.height == 0 {
        return;
    }
    let rect = Rect {
        x: inner.x + inner.width - label_width,
        y: inner.y + inner.height - 1,
        width: label_width,
        height: 1,
    };
    let style = if state.unseen_below {
        Style::default()
            .fg(theme().primary)
            .bg(theme().status_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme().status_fg).bg(theme().status_bg)
    };
    frame.render_widget(Paragraph::new(Line::from(Span::styled(label, style))), rect);
    state
        .regions
        .push(rect, RegionKind::BackToBottom, String::new());
}

/// Build all rendered lines from the message history.
///
/// Uncached: `render_chat_area` uses [`build_visible_lines`] instead. This
/// is kept as the reference implementation the cache/windowing is checked
/// against (see `build_all_lines_cached_matches_uncached_output`) and for
/// tests that don't care about caching — hence `#[cfg(test)]` rather than
/// dead-code warnings.
#[cfg(test)]
fn build_all_lines(state: &AppState, width: u16) -> Vec<Line<'static>> {
    build_all_lines_at(state, width, 0)
}

#[cfg(test)]
fn build_all_lines_at(state: &AppState, width: u16, now_ms: u64) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for message in state.messages.iter() {
        render_settled_message(
            message,
            state.verbose,
            now_ms,
            width,
            KEY_MODALITY,
            &mut lines,
        );
        // Add a blank line between messages
        lines.push(Line::default());
    }
    lines
}

/// Cached full-transcript build for tests: a window tall enough to cover
/// everything (`usize::MAX`) makes [`build_visible_lines`] return the whole
/// transcript, exercising the same cache machinery the production path uses.
#[cfg(test)]
fn build_all_lines_cached(
    messages: &[TranscriptEntry],
    verbose: bool,
    now_ms: u64,
    width: u16,
    cache: &mut LineCache,
) -> Vec<Line<'static>> {
    let (_total, lines, _) = build_visible_lines(
        &[],
        messages,
        verbose,
        now_ms,
        width,
        cache,
        KEY_MODALITY,
        0,
        usize::MAX,
    );
    lines
}

/// Render only the lines inside the current scroll window.
///
/// Returns `(total_lines, visible_lines)`. Pass 1 materializes every
/// message's rendered lines exactly once per change (settled messages hit
/// the per-message [`LineCache`] entry, the streaming message reuses its
/// `Rc`-shared frozen prefix and re-renders only the unfrozen tail) and
/// records per-message heights; pass 2 walks the cumulative offsets and
/// clones out ONLY the rows the window intersects — per-frame cost is
/// O(messages) pointer arithmetic plus O(visible rows) of cloning, never
/// O(transcript).
///
/// Each message occupies `rendered_lines + 1` rows: the blank separator the
/// old `build_all_lines` pushed after every message is folded into the
/// height so window arithmetic stays exact.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_visible_lines(
    header: &[Line<'static>],
    messages: &[TranscriptEntry],
    verbose: bool,
    now_ms: u64,
    width: u16,
    cache: &mut LineCache,
    modality: Modality,
    scroll_offset: usize,
    visible_height: usize,
) -> (usize, Vec<Line<'static>>, Vec<VisibleToggle>) {
    build_visible_lines_detail(
        header,
        messages,
        verbose,
        now_ms,
        width,
        cache,
        modality,
        scroll_offset,
        visible_height,
        DetailLevel::Brief,
        &HashSet::new(),
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_visible_lines_detail(
    header: &[Line<'static>],
    messages: &[TranscriptEntry],
    verbose: bool,
    now_ms: u64,
    width: u16,
    cache: &mut LineCache,
    modality: Modality,
    scroll_offset: usize,
    visible_height: usize,
    detail: DetailLevel,
    step_overrides: &HashSet<String>,
) -> (usize, Vec<Line<'static>>, Vec<VisibleToggle>) {
    let viewport = build_visible_lines_anchored(
        header,
        messages,
        verbose,
        now_ms,
        width,
        cache,
        modality,
        scroll_offset,
        visible_height,
        detail,
        DiffViewMode::Auto,
        ToolProgressMode::All,
        step_overrides,
        None,
    );
    (viewport.total, viewport.lines, viewport.hits)
}

fn visible_tool_content(
    entry: &TranscriptEntry,
    mode: ToolProgressMode,
) -> Option<std::borrow::Cow<'_, TranscriptEntry>> {
    use std::borrow::Cow;
    use TranscriptEntry::{Step, Tool, ToolGroup};
    let updating = |row: &ToolRow| {
        matches!(row.status, RowStatus::Running { .. }) && matches!(row.body, RowBody::Text(_))
    };
    match (mode, entry) {
        (ToolProgressMode::Off, Tool(_) | ToolGroup(_)) => None,
        (ToolProgressMode::Off, Step(step)) if !step.tools.is_empty() => {
            let mut visible = step.clone();
            visible.tools.clear();
            (!visible.is_empty()).then(|| Cow::Owned(Step(visible)))
        }
        (ToolProgressMode::New, Tool(row)) if updating(row) => {
            let mut visible = row.clone();
            visible.body = RowBody::None;
            Some(Cow::Owned(Tool(visible)))
        }
        (ToolProgressMode::New, Step(step)) if step.tools.iter().any(updating) => {
            let mut visible = step.clone();
            for row in &mut visible.tools {
                if updating(row) {
                    row.body = RowBody::None;
                }
            }
            Some(Cow::Owned(Step(visible)))
        }
        _ => Some(Cow::Borrowed(entry)),
    }
}

struct ViewportLines {
    total: usize,
    lines: Vec<Line<'static>>,
    hits: Vec<VisibleToggle>,
    user_rows: Vec<(String, super::sticky_user::UserPlacement)>,
    offset: usize,
}

#[allow(clippy::too_many_arguments)]
fn build_visible_lines_anchored(
    header: &[Line<'static>],
    messages: &[TranscriptEntry],
    verbose: bool,
    now_ms: u64,
    width: u16,
    cache: &mut LineCache,
    modality: Modality,
    scroll_offset: usize,
    visible_height: usize,
    detail: DetailLevel,
    diff_mode: DiffViewMode,
    tool_mode: ToolProgressMode,
    step_overrides: &HashSet<String>,
    anchor: Option<(&mut super::sticky_user::StickyUserState, &str)>,
) -> ViewportLines {
    // The header is a transcript entry in every way that matters here — it
    // occupies rows at the top, it scrolls away, and everything below it is
    // offset by its height — but it is not IN `messages`: it is derived from
    // the state it describes on every frame, so a `/session` switch or a model
    // change moves it instead of leaving a stale first row (判据 §1).
    let theme_name = crate::tui::theme::current_theme_name();
    if cache.theme_name.as_ref() != Some(&theme_name) {
        cache.entries.clear();
        cache.streaming_markdown_cache = None;
        cache.theme_name = Some(theme_name);
    }
    let header_height = if header.is_empty() {
        0
    } else {
        header.len() + 1
    };
    let streaming_idx = messages.iter().position(|m| {
        matches!(
            m,
            TranscriptEntry::AssistantText {
                streaming: true,
                ..
            }
        )
    });
    if cache.streaming_message_idx != streaming_idx {
        cache.streaming_markdown_cache = None;
        cache.streaming_message_idx = streaming_idx;
    }

    let now = std::time::Instant::now();
    let live_idx = messages.last().and_then(|message| match message {
        TranscriptEntry::AssistantText {
            streaming: true, ..
        } => Some(messages.len() - 1),
        TranscriptEntry::Step(step)
            if step.status == StepStatus::Live && step.text.is_some() && step.tools.is_empty() =>
        {
            Some(messages.len() - 1)
        }
        _ => None,
    });
    let settling_id = cache.reveal.id().to_owned();
    let settling = cache.reveal.is_settling(&settling_id);
    let previous_layout = cache.last_live_layout.take();
    let following = scroll_offset == 0;
    if live_idx.is_none() && !settling {
        cache.reveal.flush();
    }
    // Pass 1: ensure lines exist, record heights (rendered lines + 1 blank
    // separator per message).
    let mut heights: Vec<usize> = Vec::with_capacity(messages.len());
    let mut streaming_content: Option<StreamLines> = None;
    for (idx, message) in messages.iter().enumerate() {
        if Some(idx) == streaming_idx {
            // The streaming entry's text grows every tick, so it is never in
            // `entries`; its markdown still gets the incremental prefix cache.
            // It no longer carries a "head" — reasoning and tool rows are
            // their own entries, each cached or re-rendered on its own terms.
            cache.entries.remove(&idx);
            if let TranscriptEntry::AssistantText { id, markdown, .. } = message {
                if !markdown.is_empty() {
                    streaming_content = Some(markdown_to_lines_incremental(
                        markdown,
                        width,
                        &mut cache.streaming_markdown_cache,
                    ));
                }
                let content_rows = streaming_content
                    .as_ref()
                    .map_or(0, StreamLines::line_count);
                let content_rows = if Some(idx) == live_idx {
                    cache.reveal.advance(
                        id,
                        width,
                        content_rows,
                        if following {
                            RowRevealPhase::Live
                        } else {
                            RowRevealPhase::Immediate
                        },
                        now,
                    )
                } else {
                    content_rows
                };
                // +1 blank separator; streaming content has no transient rail
                // or cursor glyph.
                heights.push(content_rows + 1);
            }
        } else {
            // A running row's glyph is a function of the clock, so its cached
            // lines are stale the moment they are stored — drop the entry and
            // let the miss below re-render it. Settled rows cache normally,
            // which is what keeps a long tool-heavy transcript cheap.
            if matches!(
                message,
                TranscriptEntry::Tool(row) if matches!(row.status, RowStatus::Running { .. })
            ) || matches!(message, TranscriptEntry::Step(s) if s.status == StepStatus::Live)
            {
                cache.entries.remove(&idx);
            }
            let reveal = match message {
                TranscriptEntry::Step(step) if Some(idx) == live_idx => {
                    Some((step.id.as_str(), RowRevealPhase::Live))
                }
                TranscriptEntry::AssistantText { id, .. } if settling && id == &settling_id => {
                    Some((id.as_str(), RowRevealPhase::Succeeded))
                }
                _ => None,
            };
            if reveal.is_some() {
                cache.entries.remove(&idx);
            }
            let (kind, mut fingerprint) = message_kind_and_fingerprint(message);
            if matches!(
                message,
                TranscriptEntry::Tool(_) | TranscriptEntry::ToolGroup(_) | TranscriptEntry::Step(_)
            ) {
                fingerprint ^=
                    (diff_mode as u64).rotate_left(17) ^ (tool_mode as u64).rotate_left(21);
            }
            if let TranscriptEntry::Step(step) = message {
                fingerprint ^= u64::from(detail == DetailLevel::Full).rotate_left(3);
                fingerprint ^= u64::from(step_overrides.contains(&step.id)).rotate_left(5);
            }
            let generation = crate::tui::highlight::generation();
            let hit = cache.entries.get(&idx).filter(|e| {
                !e.partial
                    && e.kind == kind
                    && e.fingerprint == fingerprint
                    && e.width == width
                    && e.highlight_generation == generation
            });
            match hit {
                Some(entry) => heights.push(entry.lines.len() + 1),
                None => {
                    let mut buf = Vec::new();
                    let Some(visible) = visible_tool_content(message, tool_mode) else {
                        heights.push(0);
                        cache.entries.remove(&idx);
                        continue;
                    };
                    let toggles = render_settled_message_detail(
                        &visible,
                        verbose,
                        now_ms,
                        width,
                        modality,
                        detail,
                        diff_mode,
                        step_overrides,
                        reveal.map(|(id, phase)| {
                            (
                                &mut cache.reveal,
                                id,
                                if following {
                                    phase
                                } else {
                                    RowRevealPhase::Immediate
                                },
                                now,
                            )
                        }),
                        &mut buf,
                    );
                    heights.push(buf.len() + 1);
                    cache.entries.insert(
                        idx,
                        CachedEntry {
                            kind,
                            fingerprint,
                            width,
                            highlight_generation: generation,
                            partial: reveal.is_some() && cache.reveal.pending(),
                            lines: buf,
                            toggles,
                        },
                    );
                }
            }
        }
    }
    // Drop cache entries for indices beyond the current message count (a
    // conversation switch or `.clear()` shrinks the vec).
    cache.entries.retain(|idx, _| *idx < messages.len());

    let total_lines: usize = header_height + heights.iter().sum::<usize>();
    let parked = previous_layout
        .as_ref()
        .filter(|last| !following && last.width == width);
    let saved_top = parked
        .filter(|last| last.offset == scroll_offset)
        .and_then(|last| last.top.as_ref());
    let mut resolved_top = None;
    let mut pos = header_height;
    let mut user_rows = Vec::new();
    for (entry, height) in messages.iter().zip(&heights) {
        if let TranscriptEntry::UserText { id, .. } = entry {
            user_rows.push((
                id.clone(),
                super::sticky_user::UserPlacement {
                    start: pos,
                    end: pos + height.saturating_sub(1),
                },
            ));
        }
        if let Some((key, intra)) = saved_top {
            if entry_key(entry) == Some(key.as_str()) {
                resolved_top = Some(pos + (*intra).min(height.saturating_sub(1)));
            }
        }
        pos += height;
    }
    let scroll_offset = parked.map_or(scroll_offset, |last| {
        resolved_top.map_or_else(
            // Apply a fresh scroll input against the extent the reader just saw.
            || {
                scroll_offset
                    .saturating_add(total_lines)
                    .saturating_sub(last.total)
            },
            |top| {
                total_lines
                    .saturating_sub(visible_height)
                    .saturating_sub(top)
            },
        )
    });
    let scroll_offset = anchor
        .and_then(|(anchor, session)| {
            anchor.anchored_offset(session, &user_rows, total_lines, visible_height)
        })
        .unwrap_or(scroll_offset)
        .min(total_lines.saturating_sub(visible_height));
    let (start, end) = visible_window(total_lines, visible_height, scroll_offset);

    // Pass 2: clone out only the intersecting rows.
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut hits: Vec<VisibleToggle> = Vec::new();
    let mut pos = 0usize;
    let mut top = None;
    // Same slice arithmetic as the message loop below, on a block that starts
    // at row 0: body rows occupy [0, header_height-1), the blank separator
    // sits at header_height-1.
    if header_height > start && end > 0 {
        let hi = end.min(header_height);
        let body_hi = hi.min(header_height - 1);
        if start < body_hi {
            if let Some(slice) = header.get(start..body_hi) {
                out.extend(slice.iter().cloned());
            }
        }
        if hi == header_height {
            out.push(Line::default());
        }
    }
    pos += header_height;
    for (idx, message) in messages.iter().enumerate() {
        let height = heights.get(idx).copied().unwrap_or(0);
        let mstart = pos;
        pos += height;
        if height == 0 || pos <= start || mstart >= end {
            continue;
        }
        let lo = start.saturating_sub(mstart);
        if mstart <= start && (live_idx.is_some() || settling) {
            top = entry_key(message).map(|key| (key.to_owned(), lo));
        }
        let hi = (end - mstart).min(height);
        // Body rows occupy [0, height-1); the blank separator sits at
        // height-1.
        let body_hi = hi.min(height - 1);
        if lo < body_hi {
            if Some(idx) == streaming_idx {
                copy_streaming_slice(streaming_content.as_ref(), lo, body_hi, &mut out);
            } else if let Some(entry) = cache.entries.get(&idx) {
                if let Some(slice) = entry.lines.get(lo..body_hi) {
                    out.extend(slice.iter().cloned());
                }
                // Rows [lo, body_hi) of this message land at out-indices
                // `mstart + i - start`; a toggle outside that slice is
                // scrolled off and has no cell to be clicked in.
                for (t, id) in &entry.toggles {
                    if *t >= lo && *t < body_hi {
                        hits.push(VisibleToggle {
                            out_row: mstart + *t - start,
                            row_id: id.clone(),
                        });
                    }
                }
            }
        }
        if hi == height {
            out.push(Line::default());
        }
    }
    if live_idx.is_some() || settling {
        cache.last_live_layout = Some(LiveLayout {
            width,
            total: total_lines,
            offset: scroll_offset,
            top,
        });
    }
    ViewportLines {
        total: total_lines,
        lines: out,
        hits,
        user_rows,
        offset: scroll_offset,
    }
}

/// The `[start, end)` row range the viewport shows.
///
/// One branch, not two: the old `auto_scroll == true` branch computed exactly
/// `(total - height, total)`, which is what the offset branch already yields
/// at `scroll_offset == 0` — the bool was a weakened second spelling of
/// "parked at the bottom" (判据 §1), and it is gone.
fn visible_window(
    total_lines: usize,
    visible_height: usize,
    scroll_offset: usize,
) -> (usize, usize) {
    // Clamp a large offset (a held PageUp, or a stale offset after the
    // transcript shrank) so it can never push the whole window off-screen and
    // blank the chat.
    let max_offset = total_lines.saturating_sub(visible_height);
    let offset = scroll_offset.min(max_offset);
    let end = total_lines.saturating_sub(offset);
    (end.saturating_sub(visible_height), end)
}

/// Copy the `[lo, hi)` slice of the streaming entry's rows into `out`.
///
/// There is no "head" any more: reasoning and tool rows used to be rendered
/// above the streaming message because they lived inside it, and they are
/// separate entries now — each windowed, cached and invalidated on its own.
fn copy_streaming_slice(
    content: Option<&StreamLines>,
    lo: usize,
    hi: usize,
    out: &mut Vec<Line<'static>>,
) {
    let content_len = content.map_or(0, StreamLines::line_count);

    let c_lo = lo.min(content_len);
    let c_hi = hi.min(content_len);
    if let Some(sl) = content {
        for i in c_lo..c_hi {
            if let Some(line) = sl.get(i) {
                out.push(line.clone());
            }
        }
    }
}

/// Wall clock in unix ms — the unit the shared spinner and duration helpers
/// take. A pre-1970 clock yields 0 rather than a panic.
fn now_ms() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}

/// Render a settled (non-streaming) entry into `out`.
///
/// Tool rows are NOT prefixed with an assistant speaker rail: they are peers
/// of the text now, not decoration inside a message, and indenting them under
/// a bar would put back the visual nesting the model change removed.
#[cfg(test)]
fn render_settled_message(
    message: &TranscriptEntry,
    verbose: bool,
    now_ms: u64,
    width: u16,
    modality: Modality,
    out: &mut Vec<Line<'static>>,
) -> Vec<(usize, String)> {
    render_settled_message_detail(
        message,
        verbose,
        now_ms,
        width,
        modality,
        DetailLevel::Brief,
        DiffViewMode::Auto,
        &HashSet::new(),
        None,
        out,
    )
}

type RevealRows<'a> = (
    &'a mut RowReveal,
    &'a str,
    RowRevealPhase,
    std::time::Instant,
);

#[allow(clippy::too_many_arguments)]
fn render_settled_message_detail(
    message: &TranscriptEntry,
    verbose: bool,
    now_ms: u64,
    width: u16,
    modality: Modality,
    detail: DetailLevel,
    diff_mode: DiffViewMode,
    step_overrides: &HashSet<String>,
    reveal: Option<RevealRows<'_>>,
    out: &mut Vec<Line<'static>>,
) -> Vec<(usize, String)> {
    let base = out.len();
    match message {
        TranscriptEntry::UserText {
            text, attachments, ..
        } => {
            render_user_message(text, attachments, width, out);
        }
        TranscriptEntry::AssistantText { markdown, .. } => {
            if !markdown.is_empty() {
                let mut lines = markdown_to_lines(markdown, width);
                if let Some((reveal, id, phase, now)) = reveal {
                    lines.truncate(reveal.advance(id, width, lines.len(), phase, now));
                }
                out.extend(lines);
            }
        }
        TranscriptEntry::Reasoning { text, .. } => {
            if verbose {
                render_reasoning(text, width, out);
            }
        }
        TranscriptEntry::Tool(row) => {
            let rendered = render_tool_row(row, now_ms, width, modality, diff_mode);
            out.extend(rendered.lines);
            return rendered
                .toggles
                .into_iter()
                .map(|t| (base + t, row.id.clone()))
                .collect();
        }
        TranscriptEntry::ToolGroup(group) => {
            out.extend(render_tool_group(group, now_ms, width, modality, diff_mode));
        }
        TranscriptEntry::Step(step) => {
            return render_step(
                step,
                now_ms,
                width,
                modality,
                detail,
                diff_mode,
                step_overrides,
                reveal,
                out,
            );
        }
        TranscriptEntry::TurnSummary(summary) => {
            out.push(Line::from(Span::styled(
                turn_summary_text(summary),
                Style::default().fg(theme().muted),
            )));
        }
        TranscriptEntry::SystemNotice { text, .. } => {
            render_system_message(text, width, out);
        }
    }
    Vec::new()
}

/// Render one reducer iteration. Tool rows remain independently toggleable
/// even when nested under an open step; grouping is a paint-time projection.
#[allow(clippy::too_many_arguments)]
fn render_step(
    step: &StepEntry,
    now_ms: u64,
    width: u16,
    modality: Modality,
    detail: DetailLevel,
    diff_mode: DiffViewMode,
    overrides: &HashSet<String>,
    reveal: Option<RevealRows<'_>>,
    out: &mut Vec<Line<'static>>,
) -> Vec<(usize, String)> {
    if step.is_empty() {
        return Vec::new();
    }
    let base = out.len();
    let live = step.status == StepStatus::Live;
    let open = live
        || (step.tools.iter().any(|row| row.expanded) || detail.default_open())
            ^ overrides.contains(&step.id);
    let headline = step_headline(step, width.saturating_sub(14));
    let title = headline.map_or_else(
        || {
            if live {
                shared_ui_logic::transcript::verb(Locale::En, now_ms / 7_000).to_owned()
            } else {
                "Process notes".to_owned()
            }
        },
        |h| h.text,
    );
    let state = match step.status {
        StepStatus::Live => shared_ui_logic::transcript::spinner_frame(now_ms).to_string(),
        StepStatus::Settled => "◆".to_owned(),
        StepStatus::Pending => "?".to_owned(),
    };
    let duration = step
        .started_ms
        .and_then(|start| {
            step.ended_ms
                .or(live.then_some(now_ms))
                .map(|end| end.saturating_sub(start))
        })
        .map_or_else(String::new, |ms| format!(" · {}", fmt_duration_ms(ms)));
    out.push(Line::from(Span::styled(
        format!("{state} {title}{duration}"),
        Style::default().fg(theme().muted),
    )));
    let mut toggles = vec![(base, step.id.clone())];
    if !open {
        return toggles;
    }
    if let Some(thinking) = &step.thinking {
        let lines = markdown_to_lines(&thinking.text, width.saturating_sub(2));
        let start = if live {
            lines.len().saturating_sub(2)
        } else {
            0
        };
        for line in lines.into_iter().skip(start) {
            let mut spans = vec![Span::raw("  ")];
            spans.extend(line.spans);
            out.push(Line::from(spans));
        }
    }
    if let Some(text) = &step.text {
        let mut lines = markdown_to_lines(text, width.saturating_sub(2));
        if let Some((reveal, id, phase, now)) = reveal {
            lines.truncate(reveal.advance(id, width, lines.len(), phase, now));
        }
        for line in lines {
            let mut spans = vec![Span::raw("  ")];
            spans.extend(line.spans);
            out.push(Line::from(spans));
        }
    }
    for tool in group_tool_rows(&step.tools) {
        match tool {
            StepTool::Row(row) => {
                let start = out.len();
                let rendered =
                    render_tool_row(&row, now_ms, width.saturating_sub(2), modality, diff_mode);
                for line in rendered.lines {
                    let line_style = line.style;
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(line.spans);
                    out.push(Line::from(spans).style(line_style));
                }
                toggles.extend(
                    rendered
                        .toggles
                        .into_iter()
                        .map(|t| (start + t, row.id.clone())),
                );
            }
            StepTool::Group(mut group) => {
                group.expanded = group.rows.iter().any(|row| row.expanded);
                out.extend(render_tool_group(
                    &group,
                    now_ms,
                    width.saturating_sub(2),
                    modality,
                    diff_mode,
                ));
            }
        }
    }
    for note in &step.notes {
        out.push(Line::from(Span::styled(
            format!("  {}", note.text),
            Style::default().fg(theme().muted),
        )));
    }
    toggles
}

/// Render a user message as a full-width highlighted block.
fn render_user_message(
    content: &str,
    attachments: &[TuiAttachment],
    width: u16,
    lines: &mut Vec<Line<'static>>,
) {
    let start = lines.len();
    let user_bg = theme().user_bg;

    // User rows use the line background as the only speaker affordance. The
    // timestamp remains in the transcript model for history and sorting, but
    // is deliberately not painted here.
    let md_lines = markdown_to_lines(content, width);
    lines.extend(md_lines);

    // Attachment chips occupy the same highlighted block as the text. They
    // are intentionally unindented: the background, rather than a colored
    // rail, is the boundary of the user message.
    for att in attachments {
        lines.push(Line::from(vec![
            Span::styled("\u{1F4CE} ".to_string(), Style::default().fg(theme().muted)),
            Span::styled(att.name.clone(), Style::default().fg(theme().muted)),
            Span::styled(
                format!(" ({})", att.mime),
                Style::default().fg(theme().muted),
            ),
        ]));
    }

    // Keep an empty user turn addressable and visible without reintroducing a
    // metadata-only timestamp row.
    if lines.len() == start {
        lines.push(Line::default());
    }
    let slice = lines.get_mut(start..).unwrap_or(&mut []);
    for line in slice {
        // Keep the line style for Paragraph and put the same background on
        // every emitted span, so markdown foregrounds cannot erase the user
        // surface. Explicitly fill trailing cells because a line's style is
        // not a substitute for materialized width on every terminal backend.
        line.style = line.style.bg(user_bg);
        for span in &mut line.spans {
            span.style = span.style.bg(user_bg);
        }
        let used = line.width();
        if used < usize::from(width) {
            line.spans.push(Span::styled(
                " ".repeat(usize::from(width) - used),
                Style::default().bg(user_bg),
            ));
        }
    }
}

/// A reasoning entry, shown only under `/verbose`.
///
/// Its own entry now rather than a field on the assistant message, so it
/// renders where it happened instead of always above the whole turn.
fn render_reasoning(text: &str, width: u16, lines: &mut Vec<Line<'static>>) {
    let reasoning_style = Style::default().fg(theme().reasoning);
    let reasoning_prefix = Style::default().fg(theme().muted);
    let content_width = width.saturating_sub(2); // account for the indentation

    for reason_line in text.lines() {
        if reason_line.is_empty() {
            lines.push(Line::from(Span::styled("  ", reasoning_prefix)));
            continue;
        }
        for wrapped_line in textwrap::wrap(reason_line, content_width as usize) {
            lines.push(Line::from(vec![
                Span::styled("  ", reasoning_prefix),
                Span::styled(wrapped_line.into_owned(), reasoning_style),
            ]));
        }
    }
}

/// Render a system message with yellow text and indentation.
///
/// System content is frequently multi-line (e.g. `/help`, `/usage`, `/replay`
/// output joined with `\n`) and individual lines may be wider than the pane.
/// ratatui does not treat an embedded `\n` inside a `Span` as a row break, and
/// the chat scroll window counts *logical* `Line`s — so emitting the whole
/// message as one `Span` both mis-renders it and desyncs the scroll height from
/// the physical rows, which clips the newest content off-screen. Split on `\n`
/// and wrap each physical line to the content width so every emitted `Line` is
/// `<= width` and the logical-line window matches the rendered rows.
fn render_system_message(content: &str, width: u16, lines: &mut Vec<Line<'static>>) {
    let style = Style::default().fg(theme().system);
    let content_width = (width.saturating_sub(2)).max(1) as usize; // account for "  " indent
    for raw_line in content.split('\n') {
        if raw_line.is_empty() {
            lines.push(Line::from(vec![Span::styled("  ", style)]));
            continue;
        }
        for wrapped in textwrap::wrap(raw_line, content_width) {
            lines.push(Line::from(vec![
                Span::styled("  ", style),
                Span::styled(wrapped.into_owned(), style),
            ]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_and_manual_scrollback_preserve_viewport_and_hit_rows() {
        let mut messages: Vec<_> = (0..20)
            .map(|index| TranscriptEntry::SystemNotice {
                id: format!("notice-{index}"),
                text: format!("History marker {index}"),
            })
            .collect();
        let step = |repeat| {
            TranscriptEntry::Step(StepEntry {
                id: "live-step".into(),
                iteration: Some(0),
                thinking: None,
                text: Some("这是需要重新换行的正文。\n\n".repeat(repeat)),
                tools: vec![],
                notes: vec![],
                status: StepStatus::Live,
                started_ms: None,
                ended_ms: None,
            })
        };
        let mut cache = LineCache::default();
        let draw = |messages: &[TranscriptEntry], cache: &mut LineCache, width, offset, height| {
            build_visible_lines_anchored(
                &[],
                messages,
                false,
                0,
                width,
                cache,
                KEY_MODALITY,
                offset,
                height,
                DetailLevel::Brief,
                DiffViewMode::Auto,
                ToolProgressMode::All,
                &HashSet::new(),
                None,
            )
        };
        messages.push(step(6));
        let first = draw(&messages, &mut cache, 36, 0, 8);
        assert!(first.hits.iter().any(|hit| hit.row_id == "live-step"));
        assert!(cache.reveal.pending());
        let parked = draw(&messages, &mut cache, 36, 7, 8);
        assert!(!cache.reveal.pending());
        *messages.last_mut().unwrap() = step(12);
        let grown = draw(&messages, &mut cache, 36, parked.offset, 8);
        assert_eq!(parked.lines, grown.lines);
        let resized = draw(&messages, &mut cache, 17, 0, 100);
        assert!(resized.total > grown.total);
        let hit = resized
            .hits
            .iter()
            .find(|hit| hit.row_id == "live-step")
            .unwrap();
        assert!(!resized.lines[hit.out_row].spans.is_empty());
        assert!(!cache.reveal.pending());
    }

    #[test]
    fn welcome_to_first_message_clears_hero_without_a_scrollbar() {
        use ratatui::{backend::TestBackend, Terminal};

        let mut state = AppState::new("test".into(), "claude".into());
        state.messages.clear();
        let mut terminal = Terminal::new(TestBackend::new(84, 24)).unwrap();
        let area = Rect::new(2, 1, 80, 20);
        terminal
            .draw(|frame| render_chat_area(frame, &mut state, area))
            .unwrap();
        let welcome = terminal.backend().buffer().clone();
        let hero_right = area.right() - 2;
        assert_eq!(welcome[(hero_right, area.y + 5)].symbol(), "│");

        state.add_user_message("Hello".into(), vec![]);
        state.append_assistant_content("First reply");
        terminal
            .draw(|frame| {
                // Terminal normally resets its next buffer. Retain the welcome
                // explicitly so this catches a Paragraph-only repaint, rather
                // than passing because Terminal already erased the old cells.
                *frame.buffer_mut() = welcome.clone();
                frame.buffer_mut()[(area.x, area.y + 5)].set_symbol("│");
                render_chat_area(frame, &mut state, area);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (area.y..area.bottom())
            .map(|y| {
                (area.x..area.right())
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect();
        let text = rows.join("\n");
        assert!(
            text.contains("Hello") && text.contains("First reply"),
            "{text}"
        );
        assert!(!text.contains("Welcome to Aleph"), "{text}");
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let cell = &buffer[(x, y)];
                assert!(
                    !matches!(
                        cell.symbol(),
                        "│" | "┃" | "║" | "╭" | "╮" | "╰" | "╯" | "█" | "░"
                    ),
                    "hero border or transcript scrollbar at ({x}, {y}): {text}"
                );
            }
            for x in [area.x, hero_right, area.right() - 1] {
                assert_eq!(buffer[(x, y)].symbol(), " ", "stale pane edge: {text}");
            }
            for x in [area.x, area.right() - 1] {
                assert_eq!(buffer[(x, y)].bg, theme().background);
            }
        }
        assert_eq!(buffer[(0, 0)], welcome[(0, 0)], "outside the pane changed");
        assert_eq!(state.scroll_offset, 0);
    }

    #[test]
    fn build_lines_with_system_message() {
        let mut state = AppState::new("test".into(), "claude".into());
        // A fresh state's transcript is empty now (the header is derived, not
        // stored), so this supplies the notice it used to get for free.
        state.add_system_message("a notice".into());
        let lines = build_all_lines(&state, 80);
        // The notice plus its blank separator.
        assert!(lines.len() >= 2, "{lines:?}");
    }

    #[test]
    fn build_lines_with_user_and_assistant() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.add_user_message("Hello".into(), vec![]);
        state.ensure_assistant_message();
        if let TranscriptEntry::AssistantText {
            markdown: content, ..
        } = state.current_assistant_mut()
        {
            content.push_str("Hi there!");
        }

        let lines = build_all_lines(&state, 80);
        // The user block has no metadata row and streaming has no transient
        // cursor row: user + separator + assistant + separator.
        assert!(lines.len() >= 4);

        let has_you = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("You"))
        });
        assert!(!has_you, "User messages should not repeat a 'You' label");

        let has_reply = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("Hi there!"))
        });
        assert!(has_reply, "the assistant's text must be rendered");
    }

    #[test]
    fn step_headline_keeps_title_and_toggle_without_numeric_step_label() {
        let step = StepEntry {
            id: "step-1".into(),
            iteration: Some(0),
            thinking: None,
            text: Some("Inspect the repository".into()),
            tools: vec![],
            notes: vec![],
            status: StepStatus::Settled,
            started_ms: None,
            ended_ms: None,
        };
        let mut lines = Vec::new();
        let toggles = render_step(
            &step,
            0,
            80,
            KEY_MODALITY,
            DetailLevel::Brief,
            DiffViewMode::Auto,
            &HashSet::new(),
            None,
            &mut lines,
        );
        let rendered: String = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(rendered.contains("Inspect the repository"), "{rendered}");
        assert!(!rendered.contains("Step 0:"), "{rendered}");
        assert_eq!(toggles, vec![(0, "step-1".into())]);
    }

    #[test]
    fn user_rows_have_no_gutter_or_timestamp_and_keep_their_background() {
        let message = TranscriptEntry::UserText {
            id: "u1".into(),
            text: "Hello".into(),
            // This timestamp is intentionally supplied to prove rendering does
            // not leak history metadata back into the user row.
            at_ms: Some(1_767_225_600_000), // 2026-01-01 00:00 UTC
            attachments: vec![],
        };
        let mut lines = Vec::new();
        render_settled_message(&message, false, 0, 20, KEY_MODALITY, &mut lines);

        assert_eq!(lines.len(), 1, "metadata must not consume a display row");
        let text: String = lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text.trim_end(), "Hello");
        assert!(
            !text.contains('\u{2503}'),
            "user rows must not have a gutter"
        );
        assert!(!text.contains("00:00"), "user timestamps are not painted");
        assert_eq!(lines[0].style.bg, Some(theme().user_bg));
        assert_eq!(lines[0].width(), 20, "the user surface fills the row");
        assert!(
            lines.iter().all(|line| line.width() <= 20),
            "user rendering must not emit an over-wide logical row: {lines:?}"
        );
    }

    /// The whole point of the model change: a tool row sits where it ran.
    ///
    /// # When this goes red
    ///
    /// It could not even be written before — tools lived inside
    /// `ChatMessage::Assistant`, so every one of a turn's calls rendered above
    /// all of that turn's text and this ordering was unrepresentable. Put the
    /// rows back under the message and the second text lands above the tool.
    #[test]
    fn a_tool_row_renders_between_the_texts_that_surround_it() {
        use serde_json::json;
        let mut state = AppState::new("test".into(), "claude".into());
        state.messages.clear();

        state.append_assistant_content("before the call");
        state.start_tool_execution("c1".into(), "file_read".into(), &json!({"path": "a.rs"}));
        state.append_assistant_content("after the call");

        let rendered: Vec<String> = build_all_lines(&state, 80)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let idx = |needle: &str| {
            rendered
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("{needle} not rendered: {rendered:?}"))
        };
        assert!(
            idx("before the call") < idx("Read(a.rs)"),
            "text that preceded the call must render above it: {rendered:?}"
        );
        assert!(
            idx("Read(a.rs)") < idx("after the call"),
            "text that followed the call must render below it: {rendered:?}"
        );
    }

    #[test]
    fn assistant_rows_have_no_speaker_rail_and_keep_text() {
        let message = TranscriptEntry::AssistantText {
            id: "a1".into(),
            markdown: "The answer is still here".into(),
            streaming: false,
        };
        let mut lines = Vec::new();
        render_settled_message(&message, false, 0, 80, KEY_MODALITY, &mut lines);

        let rendered: String = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(rendered.contains("The answer is still here"));
        assert!(
            lines.iter().all(|line| {
                !line
                    .spans
                    .iter()
                    .any(|span| span.content.as_ref().contains('\u{2503}'))
            }),
            "assistant markdown must not paint the speaker rail: {lines:?}"
        );
    }

    #[test]
    fn streaming_message_keeps_text_without_any_vertical_rail() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.ensure_assistant_message();
        state.append_assistant_content("partial answer");

        let lines = build_all_lines(&state, 80);
        let rendered: String = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(rendered.contains("partial answer"));
        assert!(
            lines.iter().all(|line| {
                !line.spans.iter().any(|span| {
                    span.content
                        .as_ref()
                        .chars()
                        .any(|c| matches!(c, '\u{2503}' | '\u{258d}' | '\u{2502}'))
                })
            }),
            "streaming assistant content must not paint any vertical rail: {lines:?}"
        );
    }

    #[test]
    fn non_streaming_message_no_cursor() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.ensure_assistant_message();
        if let TranscriptEntry::AssistantText {
            streaming: is_streaming,
            ..
        } = state.current_assistant_mut()
        {
            *is_streaming = false;
        }

        let lines = build_all_lines(&state, 80);
        let has_cursor = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains('\u{258d}'))
        });
        assert!(!has_cursor, "Non-streaming message should not show cursor");
    }

    #[test]
    fn zero_width_area_does_not_panic() {
        let state = AppState::new("test".into(), "claude".into());
        let lines = build_all_lines(&state, 0);
        // Should not panic, may produce empty or minimal output
        let _ = lines;
    }

    #[test]
    fn system_message_splits_and_wraps() {
        let mut state = AppState::new("test".into(), "claude".into());
        // Multi-line content with a line wider than the pane.
        let long = "x".repeat(60);
        state.add_system_message(format!("line one\n{long}"));

        let mut lines = Vec::new();
        // Render just the system messages via build_all_lines at a narrow width.
        let all = build_all_lines(&state, 20);
        lines.extend(all);

        // No rendered Line may contain an embedded newline (would mis-render and
        // desync the scroll height).
        for line in &lines {
            for span in &line.spans {
                assert!(
                    !span.content.as_ref().contains('\n'),
                    "system message span must not contain an embedded newline"
                );
            }
        }
        // The 60-char line at width 20 must have wrapped to multiple rows.
        let x_rows = lines
            .iter()
            .filter(|l| l.spans.iter().any(|s| s.content.as_ref().contains('x')))
            .count();
        assert!(x_rows > 1, "long system line should wrap to > 1 row");
    }

    /// A user message that carries attachments must render each one as a
    /// chip line below the text. The chip carries the attachment name AND
    /// its MIME type so a glance at the transcript answers both "what file
    /// was this" and "what kind".
    ///
    /// Without this, a user who sends three files only ever sees the text
    /// they typed — the files vanish from history the moment they are sent.
    /// The Panel renders the same data as visual chips; the TUI parity is
    /// what this test pins.
    #[test]
    fn user_text_transcript_entry_can_carry_attachments() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.add_user_message(
            "see attached".into(),
            vec![TuiAttachment {
                name: "photo.png".into(),
                mime: "image/png".into(),
            }],
        );

        let lines = build_all_lines(&state, 80);

        // The rendered text must still be present (we did not accidentally
        // replace it with the chips).
        let has_text = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("see attached"))
        });
        assert!(has_text, "the user text must still render");

        // The chip: the file name AND the MIME both appear on at least one
        // rendered line. Asserting on each separately catches a render that
        // accidentally drops one half of the chip.
        let has_name = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("photo.png"))
        });
        assert!(has_name, "the attachment chip must show the file name");

        let has_mime = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("image/png"))
        });
        assert!(
            has_mime,
            "the attachment chip must show the MIME type so the user \
             knows what they sent"
        );
    }

    #[test]
    fn reasoning_shown_only_in_verbose() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.messages.push(TranscriptEntry::Reasoning {
            id: "r1".into(),
            text: "thinking...".into(),
            collapsed: true,
        });

        // Non-verbose: reasoning should not appear
        let lines = build_all_lines(&state, 80);
        let has_thinking = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("thinking"))
        });
        assert!(
            !has_thinking,
            "Reasoning should not show in non-verbose mode"
        );

        // Verbose: reasoning should appear
        state.verbose = true;
        let lines = build_all_lines(&state, 80);
        let has_thinking = lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("thinking"))
        });
        assert!(has_thinking, "Reasoning should show in verbose mode");
    }

    #[test]
    fn build_all_lines_reuses_cached_lines_for_unchanged_messages() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.add_user_message("Hello".into(), vec![]);
        state.ensure_assistant_message();
        if let TranscriptEntry::AssistantText {
            markdown,
            streaming,
            ..
        } = state.current_assistant_mut()
        {
            markdown.push_str("Hi there!");
            *streaming = false;
        }

        let mut cache = LineCache::default();
        let first = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        let second = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        assert_eq!(first, second);
        // Cache must actually have been populated, not silently bypassed.
        assert!(!cache.entries.is_empty());
    }

    #[test]
    fn build_all_lines_invalidates_on_content_change() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.ensure_assistant_message();
        if let TranscriptEntry::AssistantText {
            streaming: is_streaming,
            ..
        } = state.current_assistant_mut()
        {
            // Must be non-streaming: `build_all_lines_cached` never caches a
            // streaming message (its spinner/tool content can change every
            // tick without `content_len` changing), so a still-streaming
            // message here would make the first call below a no-op cache
            // insert and the test would pass regardless of whether
            // `content_len` invalidation actually works.
            *is_streaming = false;
        }
        let mut cache = LineCache::default();
        let _first = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        assert!(
            !cache.entries.is_empty(),
            "the message must actually be cached before we test invalidation"
        );
        if let TranscriptEntry::AssistantText {
            markdown: content, ..
        } = state.current_assistant_mut()
        {
            content.push_str("new text");
        }
        let updated = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        let has_new_text = updated.iter().any(|line| {
            line.spans
                .iter()
                .any(|s| s.content.as_ref().contains("new text"))
        });
        assert!(
            has_new_text,
            "changed content must not serve a stale cache entry"
        );
    }

    #[test]
    fn build_all_lines_invalidates_on_width_change() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.add_system_message("x".repeat(60));
        let mut cache = LineCache::default();
        let wide = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        let narrow = build_all_lines_cached(&state.messages, state.verbose, 0, 20, &mut cache);
        assert_ne!(
            wide.len(),
            narrow.len(),
            "resize must reformat, not reuse the wide cache"
        );
    }

    #[test]
    fn build_all_lines_cached_matches_uncached_output() {
        let mut state = AppState::new("test".into(), "claude".into());
        state.add_user_message("Hello".into(), vec![]);
        state.ensure_assistant_message();
        if let TranscriptEntry::AssistantText {
            markdown: content, ..
        } = state.current_assistant_mut()
        {
            content.push_str("Hi there!");
        }
        let mut cache = LineCache::default();
        let cached = build_all_lines_cached(&state.messages, state.verbose, 0, 80, &mut cache);
        let uncached = build_all_lines(&state, 80);
        assert_eq!(cached, uncached, "caching must not change what's rendered");
    }

    #[test]
    fn build_visible_lines_window_matches_the_full_build_sliced() {
        // The windowed production path must be byte-identical to slicing the
        // full reference build — for both scroll modes and for a window that
        // cuts through the middle of a message (the blank-separator and
        // streaming-content boundary cases live in that cut).
        let mut state = AppState::new("test".into(), "claude".into());
        for i in 0..6 {
            state.add_user_message(format!("question {i}"), vec![]);
            state.ensure_assistant_message();
            if let TranscriptEntry::AssistantText {
                markdown,
                streaming,
                ..
            } = state.current_assistant_mut()
            {
                markdown.push_str(&format!("answer {i}\nwith a second line"));
                *streaming = i == 5; // only the last one stays streaming
            }
        }
        let full = build_all_lines(&state, 80);
        let mut cache = LineCache::default();

        // Bottom window (offset 0).
        let height = 7;
        let (total, visible, _) = build_visible_lines(
            &[],
            &state.messages,
            state.verbose,
            0,
            80,
            &mut cache,
            KEY_MODALITY,
            0,
            height,
        );
        assert_eq!(total, full.len());
        assert_eq!(visible, full[full.len() - height..].to_vec());

        // Scrolled-up window (offset from the bottom).
        let (_total, visible, _) = build_visible_lines(
            &[],
            &state.messages,
            state.verbose,
            0,
            80,
            &mut cache,
            KEY_MODALITY,
            10,
            height,
        );
        let end = full.len() - 10;
        assert_eq!(visible, full[end - height..end].to_vec());

        // A second call with unchanged state must serve the same window from
        // cache (this is the per-frame steady state).
        let (_total, visible2, _) = build_visible_lines(
            &[],
            &state.messages,
            state.verbose,
            0,
            80,
            &mut cache,
            KEY_MODALITY,
            10,
            height,
        );
        assert_eq!(visible, visible2);
    }
}

#[cfg(test)]
mod click_tests {
    use super::*;
    use crate::tui::regions::RegionKind;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;
    use shared_ui_logic::transcript::ToolRow;

    const W: u16 = 60;
    const H: u16 = 24;

    /// A state holding one finished shell call with far more output than a
    /// folded row shows — i.e. a row that has a hint.
    fn state_with_a_folded_call() -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        state.messages.clear();
        let mut row = ToolRow::new("c1", "bash", &json!({ "command": "ls" }));
        row.start(0);
        row.finish(
            &aleph_protocol::ToolResult::success("line of output\n".repeat(40)),
            10,
            10,
        );
        state.messages.push(TranscriptEntry::Tool(row));
        state
    }

    fn draw(state: &mut AppState) -> Vec<String> {
        let backend = TestBackend::new(W, H);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render_chat_area(f, state, f.area())).unwrap();
        let buf = term.backend().buffer().clone();
        (0..H)
            .map(|y| {
                (0..W)
                    .map(|x| buf.cell((x, y)).map_or(" ", |c| c.symbol()).to_string())
                    .collect()
            })
            .collect()
    }

    fn row_containing(rows: &[String], needle: &str) -> u16 {
        let idx = rows
            .iter()
            .position(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} never painted:\n{}", rows.join("\n")));
        u16::try_from(idx).expect("a screen row fits u16")
    }

    /// The wire: the row a hint is *painted* on is the row a click on it is
    /// *hit-tested* to.
    ///
    /// # When this goes red
    ///
    /// Any drift between the line builder's offsets and the painter — a
    /// re-introduced `Wrap`, an off-by-one in the window→screen translation,
    /// a cache hit that serves lines without their toggles. Each of those is
    /// invisible to a test that only checks the region table's own arithmetic,
    /// because both halves would agree with each other and disagree with the
    /// screen (判据 §10).
    #[test]
    fn the_hint_a_frame_painted_is_the_row_a_click_lands_on() {
        let mut state = state_with_a_folded_call();
        state.mouse = true;
        let rows = draw(&mut state);

        let hint_y = row_containing(&rows, "to expand");
        let hit = state
            .regions
            .hit(6, hint_y)
            .unwrap_or_else(|| panic!("no region on the hint row:\n{}", rows.join("\n")));
        assert_eq!(hit.kind, RegionKind::ToggleRow);
        assert_eq!(hit.row_id, "c1");

        // And the header, which is what makes folding again reachable.
        let header_y = row_containing(&rows, "Bash(ls)");
        let hit = state.regions.hit(2, header_y).expect("no region on header");
        assert_eq!(hit.row_id, "c1");
    }

    /// Clicking that hint really unfolds the row, and the gesture that undoes
    /// it is reachable from where the unfolding left the reader.
    #[test]
    fn clicking_the_hint_unfolds_and_the_closing_hint_folds_again() {
        let mut state = state_with_a_folded_call();
        state.mouse = true;
        let rows = draw(&mut state);
        let hint_y = row_containing(&rows, "to expand");
        let id = state.regions.hit(6, hint_y).unwrap().row_id.clone();

        state.toggle_tool_expanded(&id);
        let rows = draw(&mut state);
        assert!(
            !rows.iter().any(|r| r.contains("to expand")),
            "still folded:\n{}",
            rows.join("\n")
        );

        // The way back is on screen without scrolling — the header is off the
        // top by now, which is the whole reason the closing hint exists.
        assert!(
            !rows.iter().any(|r| r.contains("Bash(ls)")),
            "this fixture is supposed to overflow the viewport:\n{}",
            rows.join("\n")
        );
        let collapse_y = row_containing(&rows, "to collapse");
        let id = state
            .regions
            .hit(6, collapse_y)
            .expect("no target on the collapse row")
            .row_id
            .clone();
        state.toggle_tool_expanded(&id);
        let rows = draw(&mut state);
        assert!(
            rows.iter().any(|r| r.contains("to expand")),
            "never refolded"
        );
    }

    /// The guard the plan names: with capture off, the hint has to say
    /// `ctrl+o`, because nothing is listening for a click.
    ///
    /// This is the fail-closed branch of spec §8, otherwise reachable only on
    /// a terminal nobody tests on.
    #[test]
    fn with_mouse_capture_off_the_hint_names_the_key() {
        let mut off = state_with_a_folded_call();
        off.mouse = false;
        let rows = draw(&mut off);
        let hint = rows[row_containing(&rows, "to expand") as usize].clone();
        assert!(hint.contains("ctrl+o to expand"), "{hint:?}");

        let mut on = state_with_a_folded_call();
        on.mouse = true;
        let rows = draw(&mut on);
        let hint = rows[row_containing(&rows, "to expand") as usize].clone();
        assert!(hint.contains("click to expand"), "{hint:?}");
    }

    /// Ctrl+O reaches every folded row, not just one — which is what makes
    /// the hint on *every* row true.
    #[test]
    fn the_expand_all_toggle_unfolds_then_refolds_every_row() {
        let mut state = state_with_a_folded_call();
        let mut second = ToolRow::new("c2", "bash", &json!({ "command": "pwd" }));
        second.start(0);
        second.finish(
            &aleph_protocol::ToolResult::success("more\n".repeat(40)),
            10,
            10,
        );
        state.messages.push(TranscriptEntry::Tool(second));

        let hints = |s: &mut AppState| draw(s).iter().filter(|r| r.contains("to expand")).count();
        assert_eq!(hints(&mut state), 2);
        state.toggle_expand_all();
        assert_eq!(hints(&mut state), 0);
        state.toggle_expand_all();
        assert_eq!(hints(&mut state), 2);
    }

    /// The docked control appears only while the reader is somewhere else,
    /// and it wins the transcript row it covers.
    #[test]
    fn the_back_to_bottom_control_is_docked_only_while_scrolled_up() {
        let mut state = state_with_a_folded_call();
        // Enough rows that there is something to scroll.
        for i in 0..30 {
            state.add_system_message(format!("row {i}"));
        }
        let rows = draw(&mut state);
        assert!(
            !rows.iter().any(|r| r.contains("Back to bottom")),
            "docked while already at the bottom:\n{}",
            rows.join("\n")
        );

        state.scroll_up(5);
        let rows = draw(&mut state);
        let y = row_containing(&rows, "Back to bottom");
        let hit = state
            .regions
            .hit(W - 3, y)
            .expect("the docked control has no click target");
        assert_eq!(hit.kind, RegionKind::BackToBottom);
    }

    /// Rows that landed below the reader change its wording — otherwise
    /// `unseen_below` is a field nothing renders (判据 §17).
    #[test]
    fn unseen_rows_change_the_docked_wording() {
        let mut state = state_with_a_folded_call();
        for i in 0..30 {
            state.add_system_message(format!("row {i}"));
        }
        state.scroll_up(5);
        state.unseen_below = true;
        let rows = draw(&mut state);
        assert!(
            rows.iter().any(|r| r.contains("New output")),
            "unseen rows read the same as none:\n{}",
            rows.join("\n")
        );
    }

    /// A wild offset (`Home` maps to `usize::MAX / 2`) is clamped to
    /// something the transcript can actually reach, so the next `scroll_down`
    /// moves the screen instead of spending 10^18 keypresses.
    #[test]
    fn an_unreachable_scroll_offset_is_clamped_by_the_frame_that_paints_it() {
        let mut state = state_with_a_folded_call();
        for i in 0..30 {
            state.add_system_message(format!("row {i}"));
        }
        draw(&mut state);
        state.scroll_up(usize::MAX / 2);
        draw(&mut state);
        assert!(
            state.scroll_offset < 1_000,
            "offset left at {}",
            state.scroll_offset
        );

        let before = state.scroll_offset;
        state.scroll_down(1);
        draw(&mut state);
        assert_eq!(state.scroll_offset, before - 1);
    }

    /// The table describes the LAST painted frame and nothing else: a frame
    /// with no transcript leaves no stale targets behind.
    #[test]
    fn a_repaint_replaces_the_targets_rather_than_adding_to_them() {
        let mut state = state_with_a_folded_call();
        state.mouse = true;
        let rows = draw(&mut state);
        let hint_y = row_containing(&rows, "to expand");
        assert!(state.regions.hit(6, hint_y).is_some());

        state.messages.clear();
        draw(&mut state);
        assert!(
            state.regions.hit(6, hint_y).is_none(),
            "a target survived the row it described"
        );
    }
}

#[cfg(test)]
mod width_tests {
    use super::*;
    use aleph_protocol::file_change::{FileChange, FileChangeKind, Hunk, HunkLine, LineTag};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;
    use shared_ui_logic::transcript::{ToolRow, TurnSummaryEntry};

    /// Every producer this widget paints, in one transcript, each with content
    /// wider than any reasonable pane.
    ///
    /// Named rather than sampled: the list is the set of `TranscriptEntry`
    /// variants `render_settled_message` matches on, so a variant added
    /// without a wrap or a clip is a variant missing from here — and the
    /// `match` it is added to is the reminder.
    fn a_transcript_of_over_wide_rows() -> AppState {
        let mut state = AppState::new("s".into(), "m".into());
        state.messages.clear();
        state.verbose = true;
        let long = "verylongunbreakabletoken".repeat(20);

        state.add_user_message(long.clone(), vec![]);
        state.messages.push(TranscriptEntry::AssistantText {
            id: "a1".into(),
            markdown: long.clone(),
            streaming: false,
        });
        state.messages.push(TranscriptEntry::Reasoning {
            id: "r1".into(),
            text: long.clone(),
            collapsed: false,
        });
        state.add_system_message(long.clone());

        let mut header_heavy = ToolRow::new("c1", "bash", &json!({ "command": long.clone() }));
        header_heavy.start(0);
        header_heavy.finish(&aleph_protocol::ToolResult::success("ok\n"), 10, 10);
        state.messages.push(TranscriptEntry::Tool(header_heavy));

        let mut diff_row = ToolRow::new("c2", "apply_patch", &json!({}));
        diff_row.start(0);
        diff_row.finish(&aleph_protocol::ToolResult::success("done"), 10, 10);
        diff_row.body = RowBody::FileChanges(vec![FileChange {
            path: format!("src/deeply/nested{}/name.rs", "/x".repeat(40)),
            kind: FileChangeKind::Modified,
            added: 1,
            removed: 1,
            hunks: vec![Hunk {
                old_start: 1,
                new_start: 1,
                lines: vec![
                    HunkLine {
                        tag: LineTag::Del,
                        text: "y".repeat(300),
                    },
                    HunkLine {
                        tag: LineTag::Add,
                        text: "z".repeat(300),
                    },
                ],
            }],
            versions: None,
            unavailable: None,
        }]);
        state.messages.push(TranscriptEntry::Tool(diff_row));

        state
            .messages
            .push(TranscriptEntry::TurnSummary(TurnSummaryEntry {
                commands: 12,
                reads: 30,
                edits: 8,
                writes: 3,
                others: 5,
                failed: 2,
                duration_ms: 80_000,
            }));
        state
    }

    /// An over-wide row above a tool row does not move that row's click
    /// target — i.e. one logical line still occupies exactly one screen row.
    ///
    /// # When this goes red
    ///
    /// Losing BOTH halves of the invariant: [`clip_to_width`] at the paint
    /// site and the absence of `Wrap` on the paragraph. Either alone still
    /// holds the line — a clipped line has nothing left to wrap, and an
    /// unwrapped paragraph truncates rather than reflows — so the mutation
    /// that reddens this is removing the clip AND putting `Wrap` back, which
    /// is what was measured. Stated this way rather than as "don't re-add
    /// `Wrap`" because an assertion whose named cause does not actually
    /// redden it is worse than no assertion (判据 §2, §3).
    ///
    /// Nothing else catches it: the buffer is exactly `width` columns wide
    /// either way, and the region table would agree with the line builder
    /// while both disagreed with the screen (判据 §10).
    ///
    /// The over-wide row goes ABOVE the tool row on purpose — a wrap below it
    /// would move nothing this test can see. It is also a tool HEADER: the
    /// first fixture used a system message, which wraps itself, and stayed
    /// green under both mutations.
    #[test]
    fn an_over_wide_row_above_a_tool_row_does_not_shift_its_click_target() {
        const W: u16 = 40;
        const H: u16 = 20;
        let mut state = AppState::new("s".into(), "m".into());
        state.messages.clear();
        state.mouse = true;
        // A tool HEADER, because it is one of the producers that does not
        // wrap on its own — a system message or a markdown paragraph would
        // have wrapped itself and proved nothing.
        let mut wide = ToolRow::new("c0", "bash", &json!({ "command": "w".repeat(200) }));
        wide.start(0);
        wide.finish(&aleph_protocol::ToolResult::success("ok\n"), 10, 10);
        state.messages.push(TranscriptEntry::Tool(wide));

        let mut row = ToolRow::new("c1", "bash", &json!({ "command": "ls" }));
        row.start(0);
        row.finish(
            &aleph_protocol::ToolResult::success("out\n".repeat(40)),
            10,
            10,
        );
        state.messages.push(TranscriptEntry::Tool(row));

        let backend = TestBackend::new(W, H);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render_chat_area(f, &mut state, f.area()))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..H)
            .map(|y| {
                (0..W)
                    .map(|x| buf.cell((x, y)).map_or(" ", |c| c.symbol()).to_string())
                    .collect()
            })
            .collect();

        let hint_y = rows
            .iter()
            .position(|r| r.contains("to expand"))
            .unwrap_or_else(|| panic!("no hint painted:\n{}", rows.join("\n")));
        let hint_y = u16::try_from(hint_y).expect("a screen row fits u16");
        let hit = state.regions.hit(6, hint_y).unwrap_or_else(|| {
            panic!(
                "the hint painted at row {hint_y} has no click target there:\n{}",
                rows.join("\n")
            )
        });
        assert_eq!(hit.row_id, "c1");
    }

    /// A cut is marked, because a truncated path that looks whole reads as a
    /// whole path.
    #[test]
    fn a_clipped_row_says_it_was_clipped() {
        let backend = TestBackend::new(30, 12);
        let mut term = Terminal::new(backend).unwrap();
        let mut state = a_transcript_of_over_wide_rows();
        term.draw(|f| render_chat_area(f, &mut state, f.area()))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..12)
            .map(|y| {
                (0..30)
                    .map(|x| buf.cell((x, y)).map_or(" ", |c| c.symbol()).to_string())
                    .collect()
            })
            .collect();
        assert!(
            rows.iter().any(|r| r.contains('\u{2026}')),
            "nothing said it had been cut:\n{}",
            rows.join("\n")
        );
    }

    /// The clip splits by COLUMNS on a char boundary. A byte split would
    /// panic on the first CJK row; a char count would leave a line of them
    /// half empty.
    #[test]
    fn clipping_is_column_correct_on_wide_characters() {
        let line = Line::from(Span::raw("宽宽宽宽宽宽宽宽"));
        let clipped = clip_to_width(line, 7);
        let text: String = clipped.spans.iter().map(|s| s.content.as_ref()).collect();
        // 6 columns of CJK (3 chars) + the ellipsis = 7.
        assert_eq!(text, "宽宽宽\u{2026}");
        assert_eq!(UnicodeWidthStr::width(text.as_str()), 7);
    }
}

/// The header entry: it is painted, it is first, and everything below it
/// knows how many rows it took.
#[cfg(test)]
mod header_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;
    use shared_ui_logic::transcript::ToolRow;

    const W: u16 = 60;
    const H: u16 = 20;

    fn draw(state: &mut AppState) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(W, H)).expect("backend");
        term.draw(|f| render_chat_area(f, state, f.area()))
            .expect("draw");
        let buf = term.backend().buffer().clone();
        (0..H)
            .map(|y| {
                (0..W)
                    .map(|x| buf.cell((x, y)).map_or(" ", |c| c.symbol()).to_string())
                    .collect()
            })
            .collect()
    }

    fn short_state() -> AppState {
        let mut state = AppState::new("s".into(), "claude-opus-5".into());
        let mut row = ToolRow::new("c1", "bash", &json!({ "command": "ls" }));
        row.start(0);
        row.finish(&aleph_protocol::ToolResult::success("out"), 10, 10);
        state.messages.push(TranscriptEntry::Tool(row));
        state
    }

    /// The transcript opens on it, and it carries the model this screen is
    /// actually captioned with — not a string frozen at construction.
    #[test]
    fn the_header_is_the_first_row_of_the_transcript() {
        let mut state = short_state();
        let rows = draw(&mut state);
        // The borderless viewport starts directly with transcript content.
        assert!(rows[0].contains("\u{2135} Aleph"), "{:?}", &rows[..3]);
        assert!(rows[0].contains("claude-opus-5"), "{:?}", &rows[..3]);

        // It follows the model, because it is derived rather than stored.
        state.model_name = "gpt-5".into();
        let rows = draw(&mut state);
        assert!(rows[0].contains("gpt-5"), "{:?}", &rows[..3]);
        assert!(!rows[0].contains("claude-opus-5"), "{:?}", &rows[..3]);
    }

    #[test]
    fn cwd_command_stale_inspect_cannot_loop_or_restore_a_stale_directory() {
        let mut state = short_state();
        state.directory.invalidate(Some(9));
        let read = state.directory.refresh().unwrap();
        state.directory.finish_refresh(
            &read,
            Some(json!({"revision":8,"state":"selected","cwd":"/stale"})),
        );
        assert!(!draw(&mut state).join("\n").contains("/stale"));
        assert!(state.directory.refresh().is_none());
    }

    #[test]
    fn cwd_command_header_ignores_snapshot_root_and_stale_inspects_after_reconnect() {
        let mut state = short_state();
        state.apply_session_snapshot(aleph_protocol::SessionSnapshot {
            session_key: "s".into(),
            project_root: Some("/stale".into()),
            ..Default::default()
        });
        assert!(!draw(&mut state)[0].contains("/stale"));
        let initial = state.directory.refresh().unwrap();
        state.handle_topic_event(
            "sessions.directory.changed",
            json!({"session_key":"s","revision":3}),
        );
        let ready = json!({"revision":3,"state":"selected","cwd":"/w/proj/sub"});
        state.directory.finish_refresh(
            &initial,
            Some(json!({"revision":2,"state":"selected","cwd":"/old"})),
        );
        assert!(!draw(&mut state)[0].contains("/old"));
        let active = state.directory.refresh().unwrap();
        state.directory.finish_refresh(&active, Some(ready.clone()));
        for (key, revision) in [("other", 4), ("s", 2), ("s", 3)] {
            state.handle_topic_event(
                "sessions.directory.changed",
                json!({"session_key":key,"revision":revision}),
            );
        }
        assert!(draw(&mut state)[0].contains("Core · /w/proj/sub"));
        state.on_disconnected();
        state.begin_reattach();
        assert!(!draw(&mut state)[0].contains("/w/proj"));
        let resumed = state.directory.refresh().unwrap();
        state.directory.finish_refresh(&resumed, Some(ready));
        assert!(draw(&mut state)[0].contains("Core · /w/proj/sub"));
        state.switch_session("other");
        state.directory.finish_refresh(
            &resumed,
            Some(json!({"revision":8,"state":"selected","cwd":"/old"})),
        );
        assert!(!draw(&mut state).join("\n").contains("/old"));
    }

    /// **The rows it takes are rows everything below it moved by.**
    ///
    /// The same transcript, built with and without the header at a width and
    /// height that show all of it: the tool row lands exactly
    /// `header + blank separator` = 2 rows lower.
    ///
    /// # When this goes red
    ///
    /// Counting the header in `total_lines` but not emitting it (the paint
    /// loses two rows at the top and every click target below slides up), or
    /// emitting it without counting it (the window arithmetic overruns and
    /// the transcript's newest row falls off the bottom). Both were run.
    #[test]
    fn everything_below_the_header_moves_down_by_its_height() {
        let mut state = short_state();
        let painted = draw(&mut state);
        let with_header = painted
            .iter()
            .position(|r| r.contains("Bash("))
            .expect("the tool row is painted");

        let mut cache = LineCache::default();
        let (_total, headerless, _) = build_visible_lines(
            &[],
            &state.messages,
            state.verbose,
            0,
            W,
            &mut cache,
            KEY_MODALITY,
            0,
            H as usize,
        );
        let without_header = headerless
            .iter()
            .position(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .contains("Bash(")
            })
            .expect("the tool row is built");

        // The header and its blank separator occupy two physical rows.
        assert_eq!(with_header, without_header + 2);
    }

    /// It scrolls away like any other entry — it is a transcript row, not a
    /// pinned banner.
    #[test]
    fn the_header_scrolls_off_the_top() {
        let mut state = short_state();
        for i in 0..40 {
            state.add_system_message(format!("line {i}"));
        }
        let rows = draw(&mut state);
        assert!(
            !rows.iter().any(|r| r.contains("\u{2135} Aleph")),
            "parked at the bottom of a long transcript, the header is above the window"
        );

        state.scroll_offset = usize::MAX / 2; // Home
        let rows = draw(&mut state);
        assert!(
            rows[0].contains("\u{2135} Aleph"),
            "scrolled to the top it is the first row again: {:?}",
            &rows[..3]
        );
    }
}

#[cfg(test)]
mod theme_clipping_tests {
    use super::*;

    #[test]
    fn clipped_surface_keeps_line_background_and_alignment() {
        let surface = ratatui::style::Color::Rgb(45, 43, 34);
        let row = Line::from("long/path/to/a/tool/result")
            .style(Style::default().bg(surface))
            .alignment(ratatui::layout::Alignment::Right);
        let clipped = clip_to_width(row, 10);
        assert_eq!(clipped.style.bg, Some(surface));
        assert_eq!(clipped.alignment, Some(ratatui::layout::Alignment::Right));
        assert_eq!(clipped.width(), 10);
        assert!(clipped.spans.last().unwrap().content.ends_with('…'));
    }
}
