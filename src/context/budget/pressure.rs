//! Content-aware token-ratio detection for context-pressure estimation.

use crate::providers::message::{dispatch_content_block, value_as_model_text, UnifiedMessage};

// =============================================================================
// Content-aware ratio detection
// =============================================================================

/// Returns true if the character is in a CJK Unicode range.
const fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}'   // CJK Unified Ideographs
        | '\u{3400}'..='\u{4DBF}' // CJK Extension A
        | '\u{20000}'..='\u{2A6DF}' // CJK Extension B
        | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
        | '\u{2F800}'..='\u{2FA1F}' // CJK Compatibility Supplement
        | '\u{3000}'..='\u{303F}' // CJK Symbols and Punctuation
        | '\u{FF00}'..='\u{FFEF}' // Halfwidth/Fullwidth Forms
        | '\u{3040}'..='\u{309F}' // Hiragana
        | '\u{30A0}'..='\u{30FF}' // Katakana
        | '\u{AC00}'..='\u{D7AF}' // Hangul Syllables
    )
}

/// Heuristic code detection.
///
/// Samples the first 20 lines, checks for language keywords/operators,
/// and returns true if more than 40% of lines look like code.
fn looks_like_code(text: &str) -> bool {
    let code_indicators = [
        "fn ",
        "let ",
        "mut ",
        "pub ",
        "impl ",
        "struct ",
        "enum ",
        "trait ", // Rust
        "def ",
        "class ",
        "import ",
        "from ",
        "return ",
        "if ",
        "else:",
        "for ", // Python
        "function ",
        "const ",
        "var ",
        "=>",
        "===",
        "!==", // JS/TS
        "int ",
        "void ",
        "return;",
        "#include",
        "using namespace", // C/C++
        "func ",
        "package ",
        "interface ",
        "go ", // Go
        "{",
        "}",
        "//",
        "/*",
        "*/", // Common
        "->",
        "::",
        "&&",
        "||",
        "!=",
        "==",
        "<=",
        ">=", // Operators
    ];

    let mut line_count = 0usize;
    let mut indicator_count = 0usize;
    for line in text.lines().take(20) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        line_count += 1;
        if code_indicators
            .iter()
            .any(|indicator| trimmed.contains(indicator))
        {
            indicator_count += 1;
        }
    }

    if line_count == 0 {
        return false;
    }

    (indicator_count as f64 / line_count as f64) > 0.40
}

/// Default chars-per-token ratio for English prose. Used as the prose anchor by
/// `detect_content_ratio` and as the implicit baseline for [`estimate_tokens_smart`].
pub const DEFAULT_PROSE_RATIO: f64 = 3.5;
/// Chars-per-token ratio for CJK-dominant text (denser per character).
const CJK_RATIO: f64 = 1.5;
/// Chars-per-token ratio for source code (symbol-dense, denser than prose).
const CODE_RATIO: f64 = 2.5;

/// Content-aware chars-per-token ratio, using `prose_ratio` as the baseline for
/// ordinary (non-CJK, non-code) text.
///
/// Rather than flipping the *entire* text to one ratio at a 30%-CJK threshold,
/// this charges each character class at its own density and folds the result
/// back into a single effective chars-per-token ratio:
///
/// - CJK characters are charged at [`CJK_RATIO`] (token-dense).
/// - The remaining (Latin/symbol) characters are charged at [`CODE_RATIO`] when
///   the text looks like source, otherwise at the caller's `prose_ratio`.
///
/// The proportional blend matters for *mixed* content — bilingual CN/EN prose,
/// or code with CJK comments — which the old hard threshold mis-sized: a 40%
/// CJK / 60% Latin message was charged entirely at the CJK ratio, over-counting
/// the Latin portion ~2.3× and inflating the budget so compaction / session
/// split fired early and shed context prematurely. Pure-content inputs are
/// unchanged: pure CJK still collapses to [`CJK_RATIO`], pure code to
/// [`CODE_RATIO`], and pure prose to `prose_ratio`, so every caller stays
/// byte-identical at the extremes while the mixed case gets the accurate
/// estimate. The budget's EWMA calibration then refines whatever residual error
/// remains. Keeping the caller's `prose_ratio` as the Latin/prose anchor means a
/// configured estimate ratio still governs ordinary text.
#[must_use]
pub(crate) fn content_ratio_with_baseline(text: &str, prose_ratio: f64) -> f64 {
    if text.is_empty() {
        return prose_ratio;
    }

    // Single pass: total chars and the CJK subset (avoids the prior two scans).
    let mut total_chars = 0usize;
    let mut cjk_count = 0usize;
    for c in text.chars() {
        total_chars += 1;
        if is_cjk(c) {
            cjk_count += 1;
        }
    }
    let non_cjk_count = total_chars - cjk_count;

    // Code detection is whole-text (sampled), so the non-CJK class gets one
    // density: the code ratio when the text looks like source, else the prose
    // anchor supplied by the caller.
    let non_cjk_ratio = if looks_like_code(text) {
        CODE_RATIO
    } else {
        prose_ratio
    };

    // Tokens contributed by each class. A non-positive `non_cjk_ratio` (only
    // reachable via an explicit `0.0` anchor) makes the non-CJK class infinite,
    // collapsing the effective ratio to `0.0` so the estimators' `ratio <= 0.0`
    // zero-guard fires — preserving the prior contract.
    let cjk_tokens = cjk_count as f64 / CJK_RATIO;
    let non_cjk_tokens = if non_cjk_count == 0 {
        0.0
    } else if non_cjk_ratio > 0.0 {
        non_cjk_count as f64 / non_cjk_ratio
    } else {
        f64::INFINITY
    };

    let total_tokens = cjk_tokens + non_cjk_tokens;
    if total_tokens <= 0.0 {
        return prose_ratio;
    }
    total_chars as f64 / total_tokens
}

/// Detects the content type and returns an effective chars-per-token ratio.
///
/// Charges CJK characters at `1.5`, source-code characters at `2.5`, and prose
/// at `3.5`, blending proportionally for mixed content (see
/// [`content_ratio_with_baseline`]). Pure CJK collapses to `1.5`, pure code to
/// `2.5`, and pure English prose to `3.5`.
///
/// This is [`content_ratio_with_baseline`] anchored at [`DEFAULT_PROSE_RATIO`].
#[must_use]
pub(crate) fn detect_content_ratio(text: &str) -> f64 {
    content_ratio_with_baseline(text, DEFAULT_PROSE_RATIO)
}

/// Estimates token count using content-aware ratio detection.
#[must_use]
pub fn estimate_tokens_smart(content: &str) -> usize {
    estimate_tokens_aware(content, DEFAULT_PROSE_RATIO)
}

/// How many characters of text shaped like `sample` fit in `budget_tokens` —
/// the inverse of [`estimate_tokens_smart`].
///
/// Producers that must *emit* text under a token budget (a windowed file read,
/// a head/tail truncation) need this direction, and doing the arithmetic at the
/// call site is how char and byte units get mixed up. Content-aware by
/// construction: the same budget buys ~2.5× more characters of source than of
/// CJK prose, which is exactly why a fixed "50 KB per read" limit cannot honour
/// a token budget for both.
#[must_use]
pub fn chars_for_token_budget(sample: &str, budget_tokens: usize) -> usize {
    let ratio = detect_content_ratio(sample).max(1.0);
    ((budget_tokens as f64) * ratio) as usize
}

/// How many characters of *tool-result payload* fit in `budget_tokens` once the
/// result has been flattened to JSON.
///
/// A tool producer that must size its own output against the result budget has
/// to measure the string the budget is actually enforced against, and that is
/// **not** its own payload: `Value::to_string()` emits compact single-line JSON,
/// so `looks_like_code` sees one line containing `{`, scores a 1.0 indicator
/// ratio, and charges `CODE_RATIO` — *unconditionally, whatever the payload
/// is*. Sizing a window with [`chars_for_token_budget`] on the raw content
/// therefore over-allocates by 1.4x for prose or CSV (3.5 vs 2.5) and the
/// enforcement step downstream then cuts the difference out of the middle.
///
/// Callers should still leave a margin on top of this for the escaping
/// (`\n` -> `\\n`, `"` -> `\\"`) and the surrounding envelope fields.
#[must_use]
pub fn chars_for_result_token_budget(budget_tokens: usize) -> usize {
    ((budget_tokens as f64) * CODE_RATIO) as usize
}

/// The inverse of [`chars_for_result_token_budget`]: the token budget whose
/// result-space character allowance is `chars`. For a caller whose limit is
/// stated in characters but whose sizing helper takes a token budget — handing
/// it the character count instead reads the limit 2.5× too generously.
#[must_use]
pub fn result_tokens_for_chars(chars: usize) -> usize {
    ((chars as f64) / CODE_RATIO) as usize
}

/// Estimates token count using content-aware ratio detection with an explicit
/// prose baseline.
///
/// Like [`estimate_tokens_smart`] but lets the caller supply the prose
/// chars-per-token anchor (e.g. a configured `token_estimate_ratio`), while CJK
/// and code content still override with their denser ratios. Counts Unicode
/// scalar values, not UTF-8 bytes, so CJK text is not over-counted ~3×.
#[must_use]
pub fn estimate_tokens_aware(content: &str, prose_ratio: f64) -> usize {
    let ratio = content_ratio_with_baseline(content, prose_ratio);
    if ratio <= 0.0 {
        return 0;
    }
    // ratio = chars per token, so tokens = chars / ratio
    let chars = content.chars().count();
    ((chars as f64) / ratio).ceil() as usize
}

/// Charge each exposed field separately, including JSON escaping and per-field rounding.
#[must_use]
pub fn tool_schema_tokens(tools: &[crate::tool_metadata::ToolDefinition], ratio: f64) -> usize {
    tools
        .iter()
        .map(|t| {
            estimate_tokens_aware(&t.name, ratio)
                + estimate_tokens_aware(&t.description, ratio)
                + estimate_tokens_aware(&t.parameters.to_string(), ratio)
        })
        .sum()
}

/// Estimated provider-side token cost of a single inline image block.
///
/// Matches Anthropic's tile-based image pricing and the Hermes constant. This
/// is the single source of truth shared by the budget sensor (which must count
/// images toward pressure) and the historical-image-stripping preflight stage
/// (which frees exactly this many tokens per image it drops) — so the sensor
/// and the stripper agree on what an image costs.
pub(crate) const IMAGE_TOKENS_ESTIMATE: usize = 1500;

/// Append `part` to `buf`, space-separating from any prior content. Mirrors
/// `UnifiedMessage::text_content`'s `parts.join(" ")` for non-empty parts, so a
/// single-class message stays byte-identical to the old flattened estimate.
fn push_part(buf: &mut String, part: &str) {
    if !buf.is_empty() {
        buf.push(' ');
    }
    buf.push_str(part);
}

/// Content-aware token estimate for a whole message, charging each block class
/// at its own density.
///
/// Blocks split into three accounting classes instead of being flattened into
/// one prose-anchored string (the old `text_content()` path):
///
/// - **Prose** (`ContentBlock::Text` + `ContentBlock::Thinking`): estimated
///   via [`estimate_tokens_aware`] at the caller's `prose_ratio`, so CJK/code
///   density still applies inside natural-language blocks.
/// - **Tool-result text** (a `ContentBlock::Json` whose value is a string —
///   what every successful tool result is by the time it reaches the prompt):
///   charged as the text the model is sent, [`value_as_model_text`], through
///   the same content-aware [`estimate_tokens_aware`] Layer 2 measured it with
///   when the result was admitted. It is whatever the tool printed — a log, a
///   page, source, a one-line JSON envelope — so a fixed density would be
///   wrong for most of it, and the detector already picks code, CJK or prose.
///   (It used to be charged as `value.to_string()`: a quoted, escaped copy at
///   the code anchor, which is not what goes on the wire.)
/// - **Structured** (a non-string `ContentBlock::Json` + `ContentBlock::ToolCall`
///   `name`+`arguments`): estimated at the denser `CODE_RATIO` anchor. JSON is
///   symbol-dense (`{`, `"`, `:`, `,`) and tokenizes ~like source, but the old
///   path charged it at the 3.5 prose ratio — `looks_like_code` misses pure JSON
///   (braces only bookend it), so it never tripped the code ratio. Agentic loops
///   are dominated by tool calls and tool results, so this under-count made the
///   sensor systematically *under-report* pressure on exactly the tool-heavy
///   turns, firing compaction late. CJK *inside* structured values still gets
///   CJK density because the code ratio is only the non-CJK anchor.
/// - **Image** (`ContentBlock::Image`): a flat `IMAGE_TOKENS_ESTIMATE` per
///   block. `text_content()` omits images, so without this a multi-megabyte
///   screenshot counted as **zero tokens** and vision contexts under-reported
///   pressure by ~`IMAGE_TOKENS_ESTIMATE` per image.
///
/// A message with no structured or image blocks (ordinary chat: text/thinking
/// only) is byte-identical to the old
/// `estimate_tokens_aware(&msg.text_content(), prose_ratio)` — the empty
/// structured string contributes zero. The EWMA usage calibration then refines
/// whatever residual error remains; this just gives it a more accurate base so
/// it converges from the right side on tool-heavy and vision-heavy contexts.
#[must_use]
pub fn estimate_message_tokens_aware(msg: &UnifiedMessage, prose_ratio: f64) -> usize {
    estimate_message_tokens_split(msg, prose_ratio).total()
}

/// One message's estimate, split by what the tokens are.
///
/// The split is of [`estimate_message_tokens_aware`]'s own figure — it sums to
/// it exactly — so there is one estimator, and a breakdown can never disagree
/// with the gauge it breaks down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MessageTokenSplit {
    /// Everything in a tool-result message: the output text, structured
    /// output, and images it carried.
    pub tool_results: usize,
    /// Reasoning (`Thinking` blocks) in the messages as projected for the
    /// target, i.e. only what that target is sent.
    pub reasoning: usize,
    /// Everything else: user and assistant text, tool calls, user images.
    pub other: usize,
}

impl MessageTokenSplit {
    #[must_use]
    pub const fn total(&self) -> usize {
        self.tool_results + self.reasoning + self.other
    }
}

impl std::ops::AddAssign for MessageTokenSplit {
    fn add_assign(&mut self, rhs: Self) {
        self.tool_results += rhs.tool_results;
        self.reasoning += rhs.reasoning;
        self.other += rhs.other;
    }
}

/// [`estimate_message_tokens_aware`], split by kind (see [`MessageTokenSplit`]).
///
/// Reasoning is attributed as its marginal cost: the message's prose estimate
/// with the thinking blocks minus the estimate without them, both at the one
/// density detected on the combined text. Text and thinking are still estimated
/// together, so the total — and therefore every pressure figure — is unchanged
/// by the split; and because both sides use the same density, the marginal is
/// never negative (a density detected separately on the text alone can flip
/// between code and prose and saturate the reasoning to zero).
#[must_use]
pub fn estimate_message_tokens_split(msg: &UnifiedMessage, prose_ratio: f64) -> MessageTokenSplit {
    #[derive(Default)]
    struct TokenContext {
        prose: String,
        text_only: String,
        has_thinking: bool,
        structured: String,
        result_text_tokens: usize,
        image_count: usize,
    }

    let mut context = TokenContext::default();
    for block in msg.content_blocks() {
        dispatch_content_block(
            block,
            &mut context,
            |context, text, _| {
                push_part(&mut context.prose, text);
                push_part(&mut context.text_only, text);
            },
            |context, value| {
                let text = value_as_model_text(value);
                if value.is_string() {
                    context.result_text_tokens += estimate_tokens_aware(&text, prose_ratio);
                } else {
                    push_part(&mut context.structured, &text);
                }
            },
            |context, thinking, _, _| {
                push_part(&mut context.prose, thinking);
                context.has_thinking = true;
            },
            |context, _, name, arguments, _| {
                push_part(&mut context.structured, &format!("{name} {arguments}"));
            },
            |context, _, _| context.image_count += 1,
        );
    }
    let TokenContext {
        prose,
        text_only,
        has_thinking,
        structured,
        result_text_tokens,
        image_count,
    } = context;
    let prose_tokens = estimate_tokens_aware(&prose, prose_ratio);
    let reasoning = if has_thinking {
        let ratio = content_ratio_with_baseline(&prose, prose_ratio);
        let text_tokens = if ratio > 0.0 {
            ((text_only.chars().count() as f64) / ratio).ceil() as usize
        } else {
            0
        };
        prose_tokens.saturating_sub(text_tokens)
    } else {
        0
    };
    let rest = prose_tokens - reasoning
        + estimate_tokens_aware(&structured, CODE_RATIO)
        + result_text_tokens
        + image_count * IMAGE_TOKENS_ESTIMATE;
    if matches!(msg, UnifiedMessage::ToolResult { .. }) {
        MessageTokenSplit {
            tool_results: rest + reasoning,
            ..MessageTokenSplit::default()
        }
    } else {
        MessageTokenSplit {
            reasoning,
            other: rest,
            ..MessageTokenSplit::default()
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::message::ContentBlock;

    #[test]
    fn detect_ratio_pure_english() {
        let ratio = detect_content_ratio("Hello world, this is a test message.");
        assert!((ratio - 3.5).abs() < 0.01);
    }

    #[test]
    fn detect_ratio_chinese_text() {
        // CJK-dominant text with a sprinkle of Latin ("token") blends to a ratio
        // near — but, after the proportional blend, no longer pinned exactly at —
        // the pure-CJK 1.5. It stays well below the prose anchor and below 2.0.
        let ratio = detect_content_ratio("这是一段中文文本，用于测试token估算比率。");
        assert!(
            (1.5..2.0).contains(&ratio),
            "CJK-dominant mixed text should blend just above pure-CJK 1.5, got {ratio}"
        );
    }

    #[test]
    fn detect_ratio_pure_cjk_is_exactly_cjk_ratio() {
        // Pure CJK (no Latin) must still collapse to the CJK ratio exactly — the
        // blend is byte-identical at the pure-content extremes.
        let ratio = detect_content_ratio("这是一段没有任何拉丁字符的纯中文文本内容");
        assert!(
            (ratio - 1.5).abs() < 0.01,
            "pure CJK must be 1.5, got {ratio}"
        );
    }

    #[test]
    fn blend_mixed_cjk_english_between_extremes() {
        // A balanced CN/EN mix must land strictly between the CJK ratio (1.5) and
        // the prose anchor (3.5) — the core accuracy fix. The old hard threshold
        // flipped the WHOLE string to 1.5 once CJK passed 30%, over-counting the
        // English half ~2.3×.
        let mixed = "the quick brown fox 这是一段用于测试的中文内容";
        let ratio = detect_content_ratio(mixed);
        assert!(
            ratio > 1.5 && ratio < 3.5,
            "mixed CN/EN must blend between 1.5 and 3.5, got {ratio}"
        );
    }

    #[test]
    fn blend_charges_latin_fewer_tokens_than_hard_flip() {
        // Regression guard for the over-counting bug: a mixed message must
        // estimate FEWER tokens than the old "treat everything as CJK density"
        // behaviour (chars / 1.5), because its Latin half is charged at the
        // sparser prose ratio.
        let mixed = "please review this pull request 请审查这个合并请求并给出反馈意见";
        let blended = estimate_tokens_aware(mixed, DEFAULT_PROSE_RATIO);
        let hard_flip_all_cjk = (mixed.chars().count() as f64 / 1.5).ceil() as usize;
        assert!(
            blended < hard_flip_all_cjk,
            "blended estimate ({blended}) must undercut the all-CJK flip ({hard_flip_all_cjk})"
        );
    }

    #[test]
    fn detect_ratio_code_content() {
        let code = "fn main() {\n    let x = vec![1, 2, 3];\n    println!(\"{:?}\", x);\n}";
        let ratio = detect_content_ratio(code);
        assert!((ratio - 2.5).abs() < 0.01);
    }

    #[test]
    fn detect_ratio_empty_string() {
        let ratio = detect_content_ratio("");
        assert!((ratio - 3.5).abs() < 0.01);
    }

    #[test]
    fn detect_ratio_mixed_content() {
        // ~40% CJK should trigger CJK ratio
        let mixed = "Hello world 这是中文 this is mixed 混合内容测试文本比较多";
        let ratio = detect_content_ratio(mixed);
        assert!(
            ratio < 3.5,
            "mixed with >30% CJK should use lower ratio, got {ratio}"
        );
    }

    // --- content_ratio_with_baseline ---

    #[test]
    fn baseline_governs_prose_only() {
        // Prose honors the caller's anchor instead of the hardcoded 3.5.
        assert!(
            (content_ratio_with_baseline("just some plain english prose", 4.0) - 4.0).abs() < 0.01
        );
        // Empty text falls back to the supplied baseline, not 3.5.
        assert!((content_ratio_with_baseline("", 4.0) - 4.0).abs() < 0.01);
    }

    #[test]
    fn baseline_overridden_by_cjk_and_code() {
        // CJK and code override the baseline with their denser ratios regardless
        // of the caller's prose anchor.
        assert!(
            (content_ratio_with_baseline("这是一段中文文本用于测试比率检测", 4.0) - 1.5).abs()
                < 0.01
        );
        let code = "fn main() {\n    let x = vec![1, 2, 3];\n    println!(\"{:?}\", x);\n}";
        assert!((content_ratio_with_baseline(code, 4.0) - 2.5).abs() < 0.01);
    }

    #[test]
    fn detect_content_ratio_is_baseline_at_default() {
        // detect_content_ratio must remain exactly content_ratio_with_baseline @ 3.5.
        for s in [
            "Hello world",
            "这是中文文本测试内容比较多一些字符",
            "fn x() -> i32 { let y = 1; y + 2 }",
            "",
        ] {
            assert_eq!(
                detect_content_ratio(s),
                content_ratio_with_baseline(s, DEFAULT_PROSE_RATIO)
            );
        }
    }

    // --- estimate_tokens_aware ---

    #[test]
    fn estimate_tokens_smart_is_aware_at_default() {
        // estimate_tokens_smart must remain exactly estimate_tokens_aware @ 3.5.
        for s in ["Hello world", "这是中文", "fn x() {}", ""] {
            assert_eq!(
                estimate_tokens_smart(s),
                estimate_tokens_aware(s, DEFAULT_PROSE_RATIO)
            );
        }
    }

    #[test]
    fn aware_estimate_exceeds_flat_for_cjk() {
        // The core fix: a CJK message under a 3.5 prose anchor must estimate far
        // MORE tokens than a flat 3.5 ratio would — otherwise the budget sensor
        // under-counts CJK ~2.3× and overflows before compaction triggers.
        // Pure CJK (no Latin) so the blend collapses exactly to the CJK ratio.
        let cjk = "这是一段中文文本用于测试估算的比率检测逻辑是否正确工作没有拉丁字符";
        let chars = cjk.chars().count();
        let flat = (chars as f64 / 3.5).ceil() as usize; // what the old sensor did
        let aware = estimate_tokens_aware(cjk, 3.5);
        assert!(
            aware > flat,
            "content-aware ({aware}) must exceed flat-3.5 ({flat}) for CJK"
        );
        // Pure CJK ratio is 1.5, so aware == chars/1.5 exactly.
        assert_eq!(aware, (chars as f64 / 1.5).ceil() as usize);
    }

    #[test]
    fn aware_estimate_zero_ratio_guard() {
        assert_eq!(estimate_tokens_aware("hello", 0.0), 0);
    }

    // --- estimate_message_tokens_aware (image-aware per-message estimate) ---

    fn user_with_image(text: &str) -> UnifiedMessage {
        UnifiedMessage::user_with_content(vec![
            ContentBlock::Image {
                data: "ignored_base64_blob".to_string(),
                mime_type: "image/png".to_string(),
            },
            ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            },
        ])
    }

    #[test]
    fn message_estimate_matches_text_when_no_images() {
        // A text-only message must estimate exactly as the text path — the image
        // term is purely additive, so the common case stays byte-identical.
        let msg = UnifiedMessage::user("just plain english prose here");
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            estimate_tokens_aware(&msg.text_content(), DEFAULT_PROSE_RATIO)
        );
    }

    #[test]
    fn message_estimate_charges_for_image() {
        // The core fix: an image-bearing message must cost its text estimate PLUS
        // one image charge — not zero for the image (which is what the sensor saw
        // when it summed estimate_tokens_aware(text_content) and text_content
        // dropped the image block).
        let msg = user_with_image("look at this screenshot");
        let text_only = estimate_tokens_aware(&msg.text_content(), DEFAULT_PROSE_RATIO);
        let with_image = estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO);
        assert_eq!(with_image, text_only + IMAGE_TOKENS_ESTIMATE);
        assert!(
            with_image >= IMAGE_TOKENS_ESTIMATE,
            "image-bearing message must never estimate as ~0 tokens, got {with_image}"
        );
    }

    #[test]
    fn message_estimate_charges_per_image() {
        // Three images in one turn → three image charges.
        let msg = UnifiedMessage::user_with_content(vec![
            ContentBlock::Image {
                data: "a".to_string(),
                mime_type: "image/png".to_string(),
            },
            ContentBlock::Image {
                data: "b".to_string(),
                mime_type: "image/png".to_string(),
            },
            ContentBlock::Image {
                data: "c".to_string(),
                mime_type: "image/png".to_string(),
            },
        ]);
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            3 * IMAGE_TOKENS_ESTIMATE
        );
    }

    #[test]
    fn message_estimate_byte_identical_for_multi_block_chat() {
        // Text + Thinking only (no structured / image): must stay exactly the old
        // flattened text_content estimate, so ordinary conversation is untouched.
        let msg = UnifiedMessage::user_with_content(vec![
            ContentBlock::Text {
                text: "first prose block here".to_string(),
                cache_control: None,
            },
            ContentBlock::Thinking {
                thinking: "and a thinking trace block".to_string(),
                signature: None,
                earlier_turn: false,
            },
        ]);
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            estimate_tokens_aware(&msg.text_content(), DEFAULT_PROSE_RATIO),
        );
    }

    #[test]
    fn message_estimate_charges_structured_at_code_density() {
        // The fix: a JSON tool-output block flattened alongside prose used to be
        // folded through the prose anchor (3.5) — `looks_like_code` misses JSON
        // mixed into prose — under-counting the symbol-dense payload and
        // under-reporting pressure on tool-heavy turns. Now the structured block
        // is charged at the denser CODE_RATIO while the prose stays at its anchor.
        let json = serde_json::json!({
            "status": "ok",
            "items": [{"id": 1, "name": "alpha"}, {"id": 2, "name": "beta"}],
            "count": 2
        });
        let text = "Here is the tool result you asked for, summarized in prose.";
        let msg = UnifiedMessage::user_with_content(vec![
            ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            },
            ContentBlock::Json {
                value: json.clone(),
            },
        ]);
        // Exact decomposition: prose at the prose anchor + JSON at code density.
        let expected = estimate_tokens_aware(text, DEFAULT_PROSE_RATIO)
            + estimate_tokens_aware(&json.to_string(), CODE_RATIO);
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            expected
        );
        // Never cheaper than charging everything at the looser prose anchor —
        // the systematic direction of the fix (denser ⇒ ≥ tokens).
        let all_prose_anchored = estimate_tokens_aware(text, DEFAULT_PROSE_RATIO)
            + estimate_tokens_aware(&json.to_string(), DEFAULT_PROSE_RATIO);
        assert!(estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO) >= all_prose_anchored);
    }

    /// B5: a successful tool result reaches the prompt as `Json(String)` and
    /// goes on the wire unwrapped. It is charged as that text, content-aware —
    /// not as the quoted, escaped `value.to_string()` at the code anchor.
    #[test]
    fn a_string_tool_result_is_charged_as_the_text_the_model_is_sent() {
        let log = "running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\n".repeat(40);
        let msg = UnifiedMessage::tool_result_json("c1", "bash", serde_json::json!(log), false);
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            estimate_tokens_aware(&log, DEFAULT_PROSE_RATIO),
        );
        assert_ne!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            estimate_tokens_aware(&serde_json::json!(log).to_string(), CODE_RATIO),
            "the escaped copy is not what the model is sent"
        );
    }

    /// F6: prose reasoning ahead of code-like text. Detected on the text alone
    /// the answer is code (denser); detected on the combined text the leading
    /// prose wins — so two separate estimates put the combined BELOW the text
    /// alone and the reasoning saturated to zero. One density for both sides
    /// keeps the marginal positive and the total unchanged.
    ///
    /// Mutation-checked: estimating the text alone with its own density
    /// (`estimate_tokens_aware(&text_only, ..)`) turns this red.
    #[test]
    fn prose_reasoning_before_code_text_still_costs_something() {
        let thinking = "weighing the two options\n".repeat(12);
        let code = "let x = compute(a, b);\n".repeat(44);
        assert!(thinking.len() >= 290 && code.len() >= 990);
        let msg = UnifiedMessage::Assistant {
            content: vec![
                ContentBlock::Thinking {
                    thinking,
                    signature: None,
                    earlier_turn: false,
                },
                ContentBlock::Text {
                    text: code,
                    cache_control: None,
                },
            ],
        };
        let split = estimate_message_tokens_split(&msg, DEFAULT_PROSE_RATIO);
        assert!(split.reasoning > 0, "{split:?}");
        assert_eq!(
            split.total(),
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO)
        );
    }

    /// The split is of the estimator's own figure: it sums to it, tool-result
    /// messages land in one bucket, and reasoning is separated from the
    /// assistant text it rides with.
    #[test]
    fn the_split_sums_to_the_estimate_and_buckets_by_kind() {
        let result =
            UnifiedMessage::tool_result_json("c1", "bash", serde_json::json!("out"), false);
        let assistant = UnifiedMessage::Assistant {
            content: vec![
                ContentBlock::Thinking {
                    thinking: "let me reason about the next step in some detail".into(),
                    signature: Some("sig".into()),
                    earlier_turn: false,
                },
                ContentBlock::Text {
                    text: "calling a tool".into(),
                    cache_control: None,
                },
            ],
        };
        let user = UnifiedMessage::user("hello there");
        for msg in [&result, &assistant, &user] {
            let split = estimate_message_tokens_split(msg, DEFAULT_PROSE_RATIO);
            assert_eq!(
                split.total(),
                estimate_message_tokens_aware(msg, DEFAULT_PROSE_RATIO)
            );
        }
        let r = estimate_message_tokens_split(&result, DEFAULT_PROSE_RATIO);
        assert!(
            r.tool_results > 0 && r.reasoning == 0 && r.other == 0,
            "{r:?}"
        );
        let a = estimate_message_tokens_split(&assistant, DEFAULT_PROSE_RATIO);
        assert!(
            a.reasoning > 0 && a.other > 0 && a.tool_results == 0,
            "{a:?}"
        );
        let u = estimate_message_tokens_split(&user, DEFAULT_PROSE_RATIO);
        assert!(
            u.other > 0 && u.reasoning == 0 && u.tool_results == 0,
            "{u:?}"
        );
    }

    #[test]
    fn message_estimate_charges_tool_call_arguments_as_structured() {
        // A tool call's JSON arguments are structured, not prose — charged at the
        // code anchor, matching how the same bytes estimate via the code ratio.
        let arguments = serde_json::json!({"path": "/etc/hosts", "limit": 100});
        let msg = UnifiedMessage::user_with_content(vec![ContentBlock::ToolCall {
            id: "call_1".to_string(),
            name: "read_file".to_string(),
            arguments: arguments.clone(),
            thought_signature: None,
        }]);
        let flattened = format!("read_file {arguments}");
        assert_eq!(
            estimate_message_tokens_aware(&msg, DEFAULT_PROSE_RATIO),
            estimate_tokens_aware(&flattened, CODE_RATIO),
        );
    }
}
