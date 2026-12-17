//! Publish bounded, pre-scrub Shell output using original byte coordinates.

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::pii::engine::PiiEngine;
use crate::sandbox::{live_tail::LiveSnapshot, scrub::scrub_and_gate_output, SandboxOutput};
use crate::secrets::leak_detector::{default_patterns_bytes, is_block_class_secret};
use crate::tool_output::sanitize::sanitize_command_output;

/// The mounted privacy engine is optional. The Shell secret floor always runs.
#[derive(Clone, Copy)]
pub(crate) enum PublicationPolicy<'a> {
    SecretFloor,
    Pii(&'a PiiEngine),
}

impl<'a> PublicationPolicy<'a> {
    pub(crate) fn with_pii(engine: &'a PiiEngine) -> Self {
        Self::Pii(engine)
    }

    fn requires_whole_output(self) -> bool {
        match self {
            Self::SecretFloor => false,
            Self::Pii(engine) => engine.requires_whole_output(),
        }
    }
}

pub(crate) fn with_global_policy<T>(publish: impl FnOnce(PublicationPolicy<'_>) -> T) -> T {
    let Some(engine) = PiiEngine::global() else {
        return publish(PublicationPolicy::SecretFloor);
    };
    let engine = engine.read().unwrap_or_else(|error| error.into_inner());
    publish(PublicationPolicy::with_pii(&engine))
}

pub(crate) fn publish_bounded(
    bytes: &[u8],
    incomplete: bool,
    policy: PublicationPolicy<'_>,
) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if incomplete {
        return WITHHELD_NOTE.to_owned();
    }
    sanitize_output(bytes, policy).unwrap_or_else(|_| WITHHELD_NOTE.to_owned())
}

/// A content safety failure. Error details never carry command output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PublicationError;

/// What a live partial snapshot is allowed to show.
pub(crate) enum PartialView {
    Empty,
    Text { stdout: String, stderr: String },
    Withheld,
}

pub(crate) const WITHHELD_NOTE: &str = "[output withheld: the content safety check found sensitive material or lacked complete source context]";

fn blocked(bytes: &[u8]) -> bool {
    default_patterns_bytes()
        .iter()
        .any(|(name, pattern)| is_block_class_secret(name) && pattern.is_match(bytes))
}

/// Sanitize a complete bounded source unit. Callers choose its boundaries
/// before filtering, since replacements cannot be mapped back to raw bytes.
pub(crate) fn sanitize_output(
    bytes: &[u8],
    policy: PublicationPolicy<'_>,
) -> Result<String, PublicationError> {
    let text = sanitize_secret_floor(bytes)?;
    let PublicationPolicy::Pii(engine) = policy else {
        return Ok(text);
    };
    let result = engine.filter(&text);
    if result.skipped_count != 0 {
        return Err(PublicationError);
    }
    if result.text == text {
        return Ok(text);
    }
    sanitize_secret_floor(result.text.as_bytes())
}

fn sanitize_secret_floor(bytes: &[u8]) -> Result<String, PublicationError> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    fn scrub(bytes: &[u8]) -> Result<Vec<u8>, PublicationError> {
        let mut probe = SandboxOutput {
            stdout: bytes.to_vec(),
            ..Default::default()
        };
        if !scrub_and_gate_output(&mut probe).is_empty() {
            return Err(PublicationError);
        }
        Ok(probe.stdout)
    }

    let scrubbed = scrub(bytes)?;
    let text = String::from_utf8_lossy(&scrubbed);
    // A replacement may consume an ANSI terminator, invalidating the original
    // framing. Refuse escape forms the shared sanitizer cannot verify.
    if (bytes.contains(&0x1b) && scrubbed != bytes) || !supported_terminal_controls(&text) {
        return Err(PublicationError);
    }
    let normalized = sanitize_command_output(&text);
    // Unicode/control removal or UTF-8 repair can create a new match.
    if scrubbed == bytes
        && matches!(text, Cow::Borrowed(_))
        && matches!(normalized, Cow::Borrowed(_))
    {
        return Ok(text.into_owned());
    }
    Ok(String::from_utf8_lossy(&scrub(normalized.as_bytes())?).into_owned())
}

fn supported_terminal_controls(text: &str) -> bool {
    // String introducers and CSI also have C1 encodings. The shared sanitizer
    // drops those controls without interpreting their payloads.
    if text.contains([
        '\u{0090}', '\u{0098}', '\u{009b}', '\u{009d}', '\u{009e}', '\u{009f}',
    ]) {
        return false;
    }
    if !text.contains('\x1b') {
        return true;
    }
    static SUPPORTED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x1b\x07]*(?:\x07|\x1b\\))")
            .expect("static terminal escape pattern compiles")
    });
    !SUPPORTED.replace_all(text, "").contains('\x1b')
}

/// Legacy running view. Supply the untrimmed source snapshot to all views.
pub(crate) fn gate(snapshot: &LiveSnapshot) -> PartialView {
    with_global_policy(|policy| gate_with_policy(snapshot, false, policy))
}

pub(crate) fn gate_with_policy(
    snapshot: &LiveSnapshot,
    terminal: bool,
    policy: PublicationPolicy<'_>,
) -> PartialView {
    if snapshot.withhold {
        return PartialView::Withheld;
    }
    if snapshot.stdout_total == 0 && snapshot.stderr_total == 0 {
        return PartialView::Empty;
    }
    let project =
        |bytes, total| project_cursor_stream_with_policy(bytes, total, 0, terminal, false, policy);
    let stdout = project(&snapshot.stdout, snapshot.stdout_total);
    let stderr = project(&snapshot.stderr, snapshot.stderr_total);
    if stdout.lost.is_some()
        || stderr.lost.is_some()
        || !stdout.withheld.is_empty()
        || !stderr.withheld.is_empty()
    {
        return PartialView::Withheld;
    }
    if stdout.text.is_empty() && stderr.text.is_empty() && (stdout.pending || stderr.pending) {
        return PartialView::Withheld;
    }
    PartialView::Text {
        stdout: stdout.text,
        stderr: stderr.text,
    }
}

/// One stream's projection in source-byte coordinates.
#[derive(Default, serde::Serialize)]
pub(crate) struct CursorStream {
    pub text: String,
    pub lost: Option<[u64; 2]>,
    pub withheld: Vec<[u64; 2]>,
    pub pending: bool,
    #[serde(skip)]
    pub next: u64,
}

impl CursorStream {
    fn withhold_through(&mut self, end: u64) {
        if self.next < end {
            self.withheld.push([self.next, end]);
            self.next = end;
        }
    }
}

pub(crate) fn project_cursor_stream(
    bytes: &[u8],
    total: u64,
    offset: u64,
    terminal: bool,
    withhold: bool,
) -> CursorStream {
    with_global_policy(|policy| {
        project_cursor_stream_with_policy(bytes, total, offset, terminal, withhold, policy)
    })
}

pub(crate) fn project_cursor_stream_with_policy(
    bytes: &[u8],
    total: u64,
    offset: u64,
    terminal: bool,
    withhold: bool,
    policy: PublicationPolicy<'_>,
) -> CursorStream {
    let mut view = CursorStream {
        next: offset,
        ..Default::default()
    };
    let Some(retained_start) = total.checked_sub(bytes.len() as u64) else {
        view.withhold_through(total);
        return view;
    };
    if view.next < retained_start {
        view.lost = Some([view.next, retained_start]);
        view.next = retained_start;
    }
    if view.next >= total {
        return view;
    }
    // The unknown prefix could include the opening of a multiline regex or
    // ANSI string. A visible newline is insufficient to recover that context.
    // Never repair an invalid byte inside a publishable frame. A trailing
    // partial code point can still be completed by the next read.
    if withhold
        || retained_start != 0
        || blocked(bytes)
        || std::str::from_utf8(bytes).is_err_and(|error| error.error_len().is_some())
    {
        view.withhold_through(total);
        return view;
    }
    let result = if policy.requires_whole_output() {
        project_remainder(&mut view, bytes, 0, total, terminal, policy)
    } else {
        project_lines(&mut view, bytes, total, terminal, policy)
    };
    if result.is_err() {
        view.text.clear();
        view.withheld.clear();
        view.next = offset;
        view.withhold_through(total);
    }
    view
}

/// Exit alone cannot close the last frame. If the drain is inconclusive,
/// preserve complete lines and account for the unpublishable suffix once.
pub(crate) fn project_pty(
    snapshot: &LiveSnapshot,
    offset: u64,
    settled: bool,
    drained: bool,
) -> CursorStream {
    let total = snapshot.stdout_total;
    let complete = settled && drained && std::str::from_utf8(&snapshot.stdout).is_ok();
    let mut view =
        project_cursor_stream(&snapshot.stdout, total, offset, complete, snapshot.withhold);
    if settled && view.pending {
        view.pending = false;
        view.withhold_through(total);
    }
    view
}

/// Ignore any second copy supplied by the transport, including diagnostics.
/// This same sanitized envelope goes to poll, wait and the durable journal.
pub(crate) fn settle_pty(
    output: &mut super::code_exec::CodeExecOutput,
    snapshot: &LiveSnapshot,
    drained: bool,
) {
    let view = project_pty(snapshot, 0, true, drained);
    output.stdout = view.text;
    if !view.withheld.is_empty() {
        output.stdout.push_str(WITHHELD_NOTE);
    }
    output.stderr.clear();
    output.language = "shell".into();
    output.stdout_truncated_bytes = snapshot
        .stdout_total
        .saturating_sub(snapshot.stdout.len() as u64)
        .saturating_add(output.stdout_truncated_bytes);
    output.stderr_truncated_bytes = 0;
    output.truncated = (output.stdout_truncated_bytes > 0 || !drained).then_some(true);
    output.advisory = Some(
        if drained {
            "Merged PTY output is in stdout."
        } else {
            output.success = false;
            output.exit_code = -1;
            "Merged PTY output is incomplete. The result is unknown."
        }
        .into(),
    );
}

fn project_lines(
    view: &mut CursorStream,
    bytes: &[u8],
    total: u64,
    terminal: bool,
    policy: PublicationPolicy<'_>,
) -> Result<(), PublicationError> {
    let mut start = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        let (start_here, end) = (start, start + line.len());
        start = end;
        let Some(body) = line
            .strip_suffix(b"\n")
            .filter(|body| line_scoped_ansi(body))
        else {
            return project_remainder(
                view,
                &bytes[start_here..],
                start_here as u64,
                total,
                terminal,
                policy,
            );
        };
        if view.next == start_here as u64 {
            // An unsafe, independently framed line need not discard a later
            // safe tail. Whole-output policies never enter this branch.
            if let Ok(text) = sanitize_output(body, policy) {
                view.text.push_str(&text);
                view.text.push('\n');
                view.next = end as u64;
            } else {
                view.withhold_through(end as u64);
            }
        } else {
            // A cursor inside a frame has no trustworthy text offset, including
            // when the supplied offset cuts a UTF-8 code point or replacement.
            view.withhold_through(end as u64);
        }
    }
    Ok(())
}

/// Complete SGR (color/style) escapes cannot carry state across a newline.
/// Other escapes require the remainder's complete context before publication.
fn line_scoped_ansi(bytes: &[u8]) -> bool {
    bytes.split(|&b| b == 0x1b).skip(1).all(|escape| {
        escape.strip_prefix(b"[").is_some_and(|parameters| {
            parameters
                .iter()
                .copied()
                .find(|b| !b.is_ascii_digit() && !matches!(b, b';' | b':'))
                == Some(b'm')
        })
    })
}

fn project_remainder(
    view: &mut CursorStream,
    bytes: &[u8],
    start: u64,
    total: u64,
    terminal: bool,
    policy: PublicationPolicy<'_>,
) -> Result<(), PublicationError> {
    if !terminal {
        view.pending = true;
    } else if view.next == start {
        view.text.push_str(&sanitize_output(bytes, policy)?);
        view.next = total;
    } else {
        view.withhold_through(total);
    }
    Ok(())
}

pub(crate) fn durable_text(snapshot: &LiveSnapshot) -> Option<String> {
    with_global_policy(|policy| durable_text_with_policy(snapshot, false, policy))
}

pub(crate) fn durable_text_with_policy(
    snapshot: &LiveSnapshot,
    terminal: bool,
    policy: PublicationPolicy<'_>,
) -> Option<String> {
    match gate_with_policy(snapshot, terminal, policy) {
        PartialView::Empty => None,
        PartialView::Withheld => Some(WITHHELD_NOTE.to_string()),
        PartialView::Text { stdout, stderr } => {
            let mut out = String::new();
            for (label, body) in [("stdout", &stdout), ("stderr", &stderr)] {
                if body.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("[{label}]\n{body}"));
            }
            (!out.is_empty()).then_some(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CustomPiiRule, CustomPiiSeverity, PiiAction, PrivacyConfig};

    fn snap(stdout: &str, stderr: &str) -> LiveSnapshot {
        LiveSnapshot {
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            stdout_total: stdout.len() as u64,
            stderr_total: stderr.len() as u64,
            withhold: false,
        }
    }

    #[test]
    fn an_untouched_snapshot_has_nothing_to_persist() {
        assert!(durable_text(&snap("", "")).is_none());
        assert!(matches!(gate(&snap("", "")), PartialView::Empty));
    }

    #[test]
    fn both_streams_are_labelled_in_the_durable_block() {
        let text = durable_text(&snap("compiling\n", "warning: unused\n")).expect("some output");
        assert!(text.contains("[stdout]\ncompiling"), "got: {text}");
        assert!(text.contains("[stderr]\nwarning: unused"), "got: {text}");
    }

    /// The whole reason this module exists: what gets persisted is what `poll`
    /// would already have shown, never more. A block-class hit is refused on
    /// BOTH surfaces, so a restart cannot become a way around the poll refusal.
    #[test]
    fn block_class_material_is_withheld_from_the_durable_text_too() {
        // A private key header is the canonical block-class trigger: the
        // finished path fails the entire call on it.
        let raw = snap(
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n",
            "",
        );
        assert!(
            matches!(gate(&raw), PartialView::Withheld),
            "the render surface must refuse this"
        );
        let text = durable_text(&raw).expect("a refusal is still a statement");
        assert_eq!(text, WITHHELD_NOTE);
        assert!(
            !text.contains("MIIEowIBAAKCAQEA"),
            "the durable copy must not carry what the render surface refused"
        );
    }

    /// ANSI escapes and control bytes are stripped on the way out, so a stored
    /// capture cannot repaint a later terminal that renders it.
    #[test]
    fn cursor_waits_at_open_frame_then_advances_over_redacted_source_bytes() {
        let token = format!("ghp_{}", "a".repeat(36));
        let stdout = format!("ready\n{token}\nnext");
        let start = "ready\n".len() as u64;
        let end = start + token.len() as u64 + 1;
        for split in start as usize + 1..end as usize {
            let view = project_cursor_stream(
                &stdout.as_bytes()[..split],
                split as u64,
                start,
                false,
                false,
            );
            assert!(view.pending, "at split {split}");
            assert_eq!(view.next, start);
            assert!(view.text.is_empty());
        }
        let view =
            project_cursor_stream(stdout.as_bytes(), stdout.len() as u64, start, false, false);
        assert!(view.pending);
        assert_eq!(view.next, end);
        assert!(view.withheld.is_empty());
        assert_eq!(view.text, "[REDACTED:github_pat]\n");
        let view = project_cursor_stream(stdout.as_bytes(), stdout.len() as u64, end, true, false);
        assert!(!view.pending);
        assert_eq!(view.next, stdout.len() as u64);
        assert_eq!(view.text, "next");
    }

    #[test]
    fn every_utf8_split_is_held_and_an_interior_cursor_omits_its_frame() {
        let source = "🧪测试\nnext\n";
        let first = "🧪测试\n".len();
        for split in 1..first {
            let live =
                project_cursor_stream(&source.as_bytes()[..split], split as u64, 0, false, false);
            assert!(live.pending, "at split {split}");
            assert_eq!(live.next, 0);
            assert!(live.text.is_empty());
            let forged = project_cursor_stream(
                source.as_bytes(),
                source.len() as u64,
                split as u64,
                false,
                false,
            );
            assert_eq!(forged.withheld, [[split as u64, first as u64]]);
            assert_eq!(forged.text, "next\n");
            assert_eq!(forged.next, source.len() as u64);
        }
        let live = project_cursor_stream(source.as_bytes(), source.len() as u64, 0, false, false);
        assert_eq!(live.text, source);
        let terminal = project_cursor_stream(b"done\xf0\x9f", 6, 0, true, false);
        assert_eq!(terminal.text, "done\u{fffd}");
        assert_eq!(terminal.next, 6);
    }

    #[test]
    fn durable_and_live_wait_for_osc_and_omit_clipped_context() {
        let initial = "ready\n\x1b]0;fixture-opaque\n";
        let complete = format!("{initial}fixture-continuation\x1b\\\ndone\n");
        let ready = "ready\n".len() as u64;
        let total = complete.len() as u64;
        let live = project_cursor_stream(complete.as_bytes(), total, 0, false, false);
        assert_eq!(live.text, "ready\n");
        assert!(live.pending);
        assert_eq!(live.next, ready);
        let terminal = project_cursor_stream(complete.as_bytes(), total, ready, true, false);
        assert_eq!(terminal.text, "\ndone\n");
        assert_eq!(terminal.next, total);
        assert!(terminal.withheld.is_empty());
        assert_eq!(
            durable_text(&snap(&complete, "")).unwrap(),
            "[stdout]\nready\n"
        );
        let cut = initial.len();
        let retained = &complete.as_bytes()[cut..];
        let clipped = project_cursor_stream(retained, total, ready, true, false);
        assert_eq!(clipped.lost, Some([ready, cut as u64]));
        assert_eq!(clipped.withheld, [[cut as u64, total]]);
        assert_eq!(clipped.next, total);
        assert!(clipped.text.is_empty());
        let mut snapshot = snap(&complete[cut..], "");
        snapshot.stdout_total = total;
        assert_eq!(durable_text(&snapshot).as_deref(), Some(WITHHELD_NOTE));
        for unknown in [
            "\x1bPfixture-opaque\x1b\\",
            "\u{009d}fixture-opaque",
            "\x1b]fixture-opaque",
        ] {
            let view =
                project_cursor_stream(unknown.as_bytes(), unknown.len() as u64, 0, true, false);
            assert!(view.text.is_empty());
            assert_eq!(view.withheld, [[0, unknown.len() as u64]]);
        }
    }

    #[test]
    fn removing_controls_cannot_reveal_a_new_secret_match() {
        for control in ["\x08", "\u{202e}"] {
            let source = format!("ghp{control}_{}\n", "a".repeat(36));
            let view =
                project_cursor_stream(source.as_bytes(), source.len() as u64, 0, false, false);
            assert_eq!(view.text, "[REDACTED:github_pat]\n");
            assert_eq!(view.next, source.len() as u64);
        }
    }

    #[test]
    fn pii_policy_redacts_block_matches_and_preserves_warn_policy() {
        let source = "fixture@aleph-fixture.internal\n";
        let snapshot = snap(source, "");
        for (action, visible) in [(PiiAction::Block, "[EMAIL]\n"), (PiiAction::Warn, source)] {
            let engine = PiiEngine::new(PrivacyConfig {
                email: action,
                api_key: PiiAction::Off,
                ssh_key: PiiAction::Off,
                phone: PiiAction::Off,
                ..PrivacyConfig::default()
            });
            let policy = PublicationPolicy::with_pii(&engine);
            let view = project_cursor_stream_with_policy(
                source.as_bytes(),
                source.len() as u64,
                0,
                false,
                false,
                policy,
            );
            assert!(view.pending);
            assert!(view.text.is_empty());
            assert_eq!(view.next, 0);
            let view = project_cursor_stream_with_policy(
                source.as_bytes(),
                source.len() as u64,
                0,
                true,
                false,
                policy,
            );
            assert_eq!(view.text, visible);
            assert_eq!(view.next, source.len() as u64);
            assert_eq!(
                durable_text_with_policy(&snapshot, true, policy).unwrap(),
                format!("[stdout]\n{visible}")
            );
        }
    }

    #[test]
    fn built_in_bearer_rule_keeps_its_multiline_context() {
        let engine = PiiEngine::new(PrivacyConfig::default());
        let policy = PublicationPolicy::with_pii(&engine);
        let source = format!("Bearer\n{}", "fixture".repeat(4));
        let total = source.len() as u64;
        let running =
            project_cursor_stream_with_policy(source.as_bytes(), total, 0, false, false, policy);
        assert!(running.pending);
        assert_eq!(running.next, 0);
        assert!(running.text.is_empty());
        let terminal =
            project_cursor_stream_with_policy(source.as_bytes(), total, 0, true, false, policy);
        assert_eq!(terminal.text, "[REDACTED]");
        assert_eq!(terminal.next, total);
    }

    #[test]
    fn multiline_custom_pii_never_publishes_an_unverified_prefix() {
        let engine = PiiEngine::new(PrivacyConfig {
            custom_rules: vec![CustomPiiRule {
                name: "fixture_multiline".into(),
                pattern: r"(?s)^fixture-alpha\n.+fixture-beta$".into(),
                placeholder: "[FIXTURE]".into(),
                severity: CustomPiiSeverity::High,
                action: PiiAction::Block,
            }],
            ..PrivacyConfig::default()
        });
        let policy = PublicationPolicy::with_pii(&engine);
        let source = "fixture-alpha\nvisible context fixture-beta";
        for split in 1..=source.len() {
            let view = project_cursor_stream_with_policy(
                &source.as_bytes()[..split],
                split as u64,
                0,
                false,
                false,
                policy,
            );
            assert!(view.pending, "at split {split}");
            assert_eq!(view.next, 0);
            assert!(view.text.is_empty());
        }
        let snapshot = snap(source, "");
        assert_eq!(
            durable_text_with_policy(&snapshot, false, policy).as_deref(),
            Some(WITHHELD_NOTE)
        );
        assert_eq!(
            durable_text_with_policy(&snapshot, true, policy).as_deref(),
            Some("[stdout]\n[FIXTURE]")
        );
        let total = source.len() as u64;
        let terminal =
            project_cursor_stream_with_policy(source.as_bytes(), total, 0, true, false, policy);
        assert_eq!(terminal.text, "[FIXTURE]");
        assert_eq!(terminal.next, total);
        let clipped = project_cursor_stream_with_policy(
            &source.as_bytes()[1..],
            total,
            0,
            true,
            false,
            policy,
        );
        assert_eq!(clipped.lost, Some([0, 1]));
        assert_eq!(clipped.withheld, [[1, total]]);
        assert!(clipped.text.is_empty());
    }

    #[test]
    fn control_bytes_are_neutralised_before_the_text_is_handed_over() {
        let text = durable_text(&snap("\u{1b}[31mred\u{1b}[0m\n", "")).expect("some output");
        assert!(!text.contains('\u{1b}'), "got: {text:?}");
        assert!(text.contains("red"));
    }
}
