//! Per-run cost estimation against a static price table.
//!
//! Hermes-agent surfaces `estimated_cost_usd` + `cost_status` on every turn
//! summary. Aleph mirrors that signal with an opt-in module: callers supply
//! the cumulative [`TokenBreakdown`] for the run, plus the provider + model
//! identifiers; the table returns a USD figure annotated with how confident
//! the estimate is. Unknown models degrade to [`CostStatus::Unknown`] without
//! poisoning the rest of the outcome.
//!
//! **A missing price is never a gate — only a *measured* price accumulates
//! toward a ceiling, and [`CostStatus::Unknown`] moves no dollars.** That
//! used to be stated as "pricing is best-effort, never a gate", which
//! stopped being true the moment [`crate::spend`] started reading this
//! module's output to enforce a per-principal USD ceiling: an *estimate*
//! (turn-summary display, `cost_aware` routing) is still best-effort and
//! never blocks anything, but a `spend::Delta` derived from a `Complete` or
//! `PartialMissingPrice` estimate now can. The part that stays true, and is
//! the reason this file exists in its current shape: `Unknown` degrades to
//! a *count*, never a guessed figure — see [`crate::spend::Delta::Unpriced`],
//! which is deliberately fieldless so an unpriced call has no `usd` value to
//! carry into the ledger even if this module's price table someday grows a
//! heuristic guess for unknown models.
//! `providers::metering::MeteringProvider::record_spend_with` is the one
//! production site that performs the `CostStatus` → `Delta` mapping; a
//! source-level guard beside it (`cost_status_unknown_has_no_source_path_to_a_priced_delta`)
//! pins that `Unknown` never maps to anything but `Delta::Unpriced`.
//!
//! The price table is intentionally inline (no network lookup, no config
//! file). Prices drift; we accept that and let operators upgrade Aleph to
//! pick up new entries. The alternative — pulling live rates — would import
//! a HTTP dependency for a low-signal feature, violating R3 (Core
//! Minimalism).
//!
//! # Lookup semantics
//!
//! Model matching is **prefix-based on the canonicalised model id**.
//! `canonicalize_model` lowercases the input, strips leading provider tags
//! (`anthropic/`, `openai/`, etc.), collapses host paths and trailing date
//! stamps. The table is scanned in declaration order and the first prefix
//! match wins, so more-specific entries (e.g. `claude-opus-4`) come before
//! broader ones (`claude`). Operators bumping prices update one numeric
//! literal and recompile — there is no runtime config knob.
//!
//! The table is sectioned by **vendor**, but models are routinely served by
//! somebody other than their vendor. `lookup_rates` therefore tries the
//! provider id first and falls back to the vendor named by the *model* id,
//! tagging which one answered via [`RateBasis`]. Without that fallback every
//! aggregator, cloud reseller and private relay priced as `Unknown` — and
//! `cost_aware` routing sorts unpriced cloud candidates last, so the cheapest
//! tier on offer was reliably ranked worst.
//!
//! # Long-context tiers
//!
//! Some vendors charge a premium once a prompt crosses an input-token
//! threshold (Gemini 2.5 Pro and Claude Sonnet's 1M-context beta both step
//! up at 200K). `PRICE_TABLE` holds the base rate; the parallel
//! `TIER_TABLE` holds the >threshold overrides. [`estimate`] picks the
//! tier from the prompt's input size, so long-context runs are no longer
//! billed at the (≈2x cheaper) base rate. Flat-priced models skip the tier
//! lookup entirely and stay byte-identical.

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

use crate::config::types::provider::ModelDef;
use crate::orchestrator::dispatch::TokenBreakdown;
use crate::providers::model_catalog::prefix_matches;
use aleph_protocol::providers::catalog::RateTier;

/// Estimated USD cost for a single agent run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CostEstimate {
    /// Cost in USD. `0.0` when `status` is `Unknown`.
    pub usd: f64,
    /// Confidence band — see [`CostStatus`].
    pub status: CostStatus,
    /// Provider identifier the table was queried with (e.g. `"anthropic"`).
    pub provider: String,
    /// Model identifier the table was queried with (e.g. `"claude-sonnet-4-6"`).
    pub model: String,
    /// Which table the rates came from — see [`RateBasis`]. `None` when
    /// `status` is `Unknown` (no rates were found at all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<RateBasis>,
}

impl CostEstimate {
    /// Construct the "no entry found" estimate. Used by [`estimate`] when
    /// either provider or model misses the table.
    pub fn unknown(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            usd: 0.0,
            status: CostStatus::Unknown,
            provider: provider.into(),
            model: model.into(),
            basis: None,
        }
    }
}

pub use aleph_protocol::provider_usage::CostStatus;

/// Per-million-token USD rates for one model. `None` means "no rate
/// recorded" — the component is treated as zero by [`apply_rates`] and the
/// estimate status downgrades to `PartialMissingPrice`.
#[derive(Debug, Clone, Copy)]
struct Rates {
    /// Token id prefix this entry covers. Lowercased; matched
    /// prefix-style on the canonicalised model id.
    model_prefix: &'static str,
    input_per_mtok: Option<f64>,
    output_per_mtok: Option<f64>,
    /// Anthropic prompt-cache hit rate (much cheaper than input).
    cache_read_per_mtok: Option<f64>,
    /// Anthropic prompt-cache write rate (slight premium over input).
    cache_creation_per_mtok: Option<f64>,
    /// Reasoning tokens — only Gemini bills these separately. Anthropic
    /// already folds reasoning into `output`; `OpenAI` o-series likewise.
    reasoning_per_mtok: Option<f64>,
}

/// One long-context pricing tier on the **input-token axis**.
///
/// Several vendors charge a premium once a request's prompt crosses a
/// threshold (Gemini 2.5 Pro at 200K, Claude Sonnet's 1M-context beta at
/// 200K, …). The flat [`Rates`] entry encodes the base (below-threshold)
/// rate; a [`PriceTier`] overrides it once `min_input_tokens` is reached.
/// Components left `None` inherit the base [`Rates`] value, so a tier never
/// silently drops a rate the base had.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PriceTier {
    /// Tier applies when the prompt's input-token count is `>=` this value.
    min_input_tokens: u32,
    input_per_mtok: Option<f64>,
    output_per_mtok: Option<f64>,
    cache_read_per_mtok: Option<f64>,
    cache_creation_per_mtok: Option<f64>,
    reasoning_per_mtok: Option<f64>,
}

/// Static price table. Entries are scanned in declaration order; the first
/// `model_prefix` that prefix-matches wins. Order more-specific prefixes
/// before broader catch-alls. Sources are vendor pricing pages as of
/// 2026-07; refresh by bumping the literals here and recompiling.
static PRICE_TABLE: LazyLock<Vec<(&'static str, Vec<Rates>)>> = LazyLock::new(|| {
    vec![
        (
            "anthropic",
            vec![
                Rates {
                    // Generation-5 flagship.
                    model_prefix: "claude-fable-5",
                    input_per_mtok: Some(10.0),
                    output_per_mtok: Some(50.0),
                    cache_read_per_mtok: Some(1.0),
                    cache_creation_per_mtok: Some(12.50),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Mythos 5 shares Fable 5's rate card.
                    model_prefix: "claude-mythos-5",
                    input_per_mtok: Some(10.0),
                    output_per_mtok: Some(50.0),
                    cache_read_per_mtok: Some(1.0),
                    cache_creation_per_mtok: Some(12.50),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Opus 5 — supersedes the (now retired) Opus 4.8 at the same
                    // $5/$25 the 4.5+ line moved to.
                    model_prefix: "claude-opus-5",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(25.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                // Opus 4.5+ dropped to $5/$25; the broad `claude-opus-4`
                // fallback below keeps the 4.0/4.1-era $15/$75.
                Rates {
                    model_prefix: "claude-opus-4-8",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(25.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-opus-4-7",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(25.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-opus-4-6",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(25.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-opus-4-5",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(25.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-opus-4",
                    input_per_mtok: Some(15.0),
                    output_per_mtok: Some(75.0),
                    cache_read_per_mtok: Some(1.50),
                    cache_creation_per_mtok: Some(18.75),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Sonnet 5 (current default). $2/$10 was announced as
                    // introductory pricing through 2026-08-31; Anthropic's pricing
                    // page now states it **is the standard price** and that the
                    // scheduled 2026-09-01 rise to $3/$15 "will not occur". The
                    // row previously carried $3/$15 on the opposite reading — the
                    // premise of that comment was withdrawn by the vendor, not by
                    // us. Cache columns are the published 5m-write ($2.50) and
                    // cache-hit ($0.20) figures, not multiples of the base.
                    model_prefix: "claude-sonnet-5",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(10.0),
                    cache_read_per_mtok: Some(0.20),
                    cache_creation_per_mtok: Some(2.50),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-sonnet-4",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.30),
                    cache_creation_per_mtok: Some(3.75),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-haiku-4-5",
                    input_per_mtok: Some(1.0),
                    output_per_mtok: Some(5.0),
                    cache_read_per_mtok: Some(0.10),
                    cache_creation_per_mtok: Some(1.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "claude-haiku-4",
                    input_per_mtok: Some(0.80),
                    output_per_mtok: Some(4.0),
                    cache_read_per_mtok: Some(0.08),
                    cache_creation_per_mtok: Some(1.0),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Older 3.x rates as fallback for the family.
                    model_prefix: "claude-3",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.30),
                    cache_creation_per_mtok: Some(3.75),
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            "openai",
            vec![
                // GPT-5 family (openclaw catalog). Dotted specifics precede the
                // broad `gpt-5` fallback. 5.6 is the current default.
                //
                // The 5.6 tiers are NOT flat-rated, and they are not multiples of
                // the flagship either — each tier carries its own published quote.
                // These rows used to hold `flagship / 2` and `flagship / 5`, which
                // is where the 25% (Terra) and 5x (Luna) over-estimates came from.
                // Capabilities can share one `gpt-5.6` row because the shape is
                // identical; rates cannot, and these two must precede `gpt-5.6` or
                // they would silently bill at the flagship rate.
                // `codex-mini-latest` (OpenAI's cheapest reasoning model) — not
                // aliased to any existing prefix, so it needs its own row ahead of
                // the broad `gpt-5` fallback (which would bill it 2x high).
                Rates {
                    model_prefix: "codex-mini-latest",
                    input_per_mtok: Some(1.0),
                    output_per_mtok: Some(4.0),
                    cache_read_per_mtok: Some(0.10),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.6-terra",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(12.0),
                    cache_read_per_mtok: Some(0.20),
                    cache_creation_per_mtok: Some(2.50),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.6-luna",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: Some(0.02),
                    cache_creation_per_mtok: Some(0.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Covers plain `gpt-5.6` and the `-sol` tier, which share it.
                    model_prefix: "gpt-5.6",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(30.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: Some(6.25),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Pro SKU at 6x the flagship — without this row it fell
                    // through to `gpt-5.5` and billed $5/$30. (models.dev openai,
                    // 2026-08-15.) Retired per `LIFECYCLE_TABLE`; the row stays so
                    // historical runs still price. Must precede `gpt-5.5` (the
                    // prefix-shadow guard enforces it).
                    model_prefix: "gpt-5.5-pro",
                    input_per_mtok: Some(30.0),
                    output_per_mtok: Some(180.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.5",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(30.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Pro SKU at 12x the base — without this row it fell through
                    // to `gpt-5.4` and billed $2.50/$15. (models.dev openai,
                    // 2026-08-15.)
                    model_prefix: "gpt-5.4-pro",
                    input_per_mtok: Some(30.0),
                    output_per_mtok: Some(180.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.4-mini",
                    input_per_mtok: Some(0.75),
                    output_per_mtok: Some(4.50),
                    cache_read_per_mtok: Some(0.075),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.4-nano",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(1.25),
                    cache_read_per_mtok: Some(0.02),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-5.4",
                    input_per_mtok: Some(2.50),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.25),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // gpt-5.3-codex and gpt-5.3-chat-latest share one rate.
                    model_prefix: "gpt-5.3",
                    input_per_mtok: Some(1.75),
                    output_per_mtok: Some(14.0),
                    cache_read_per_mtok: Some(0.175),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Pro SKU at 12x the 5.2 base. (models.dev openai, 2026-08-15.)
                    model_prefix: "gpt-5.2-pro",
                    input_per_mtok: Some(21.0),
                    output_per_mtok: Some(168.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Same rate as the 5.3 codex line below it in the family.
                    model_prefix: "gpt-5.2",
                    input_per_mtok: Some(1.75),
                    output_per_mtok: Some(14.0),
                    cache_read_per_mtok: Some(0.175),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // First-gen pro SKU; without this row it fell through to the
                    // broad `gpt-5` row and billed 6x low ($2.50/$15 vs $15/$120).
                    model_prefix: "gpt-5-pro",
                    input_per_mtok: Some(15.0),
                    output_per_mtok: Some(120.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // GPT-5 / 5.1 base rate (models.dev openai, 2026-08-15). The
                    // $2.50/$15 this carried was the 5.4-era rate — 2x high for
                    // the original 5.x generation.
                    model_prefix: "gpt-5",
                    input_per_mtok: Some(1.25),
                    output_per_mtok: Some(10.0),
                    cache_read_per_mtok: Some(0.125),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Retired (see `LIFECYCLE_TABLE`); the row stays so historical
                    // runs still price. Cache reads are $0.275, not the rounded
                    // $0.28 this carried.
                    model_prefix: "o4-mini",
                    input_per_mtok: Some(1.10),
                    output_per_mtok: Some(4.40),
                    cache_read_per_mtok: Some(0.275),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "o3-mini",
                    input_per_mtok: Some(1.10),
                    output_per_mtok: Some(4.40),
                    cache_read_per_mtok: Some(0.55),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "o3-pro",
                    input_per_mtok: Some(20.0),
                    output_per_mtok: Some(80.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "o3-deep-research",
                    input_per_mtok: Some(10.0),
                    output_per_mtok: Some(40.0),
                    cache_read_per_mtok: Some(2.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // o3 base was missing entirely — estimates degraded to
                    // Unknown despite the capability table knowing the family.
                    model_prefix: "o3",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(8.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "o1-mini",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(12.0),
                    cache_read_per_mtok: Some(1.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "o1",
                    input_per_mtok: Some(15.0),
                    output_per_mtok: Some(60.0),
                    cache_read_per_mtok: Some(7.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // GPT-4.1 family (1M window, models.dev openai 2026-08-15).
                    // Without these rows every 4.1 id fell through to `gpt-4`
                    // ($30/$60) — a 15x over-estimate for 4.1, 75x for nano.
                    // nano/mini precede the family row.
                    model_prefix: "gpt-4.1-nano",
                    input_per_mtok: Some(0.10),
                    output_per_mtok: Some(0.40),
                    cache_read_per_mtok: Some(0.025),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-4.1-mini",
                    input_per_mtok: Some(0.40),
                    output_per_mtok: Some(1.60),
                    cache_read_per_mtok: Some(0.10),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-4.1",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(8.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-4o-mini",
                    input_per_mtok: Some(0.15),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: Some(0.075),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-4o",
                    input_per_mtok: Some(2.50),
                    output_per_mtok: Some(10.0),
                    cache_read_per_mtok: Some(1.25),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "gpt-4",
                    input_per_mtok: Some(30.0),
                    output_per_mtok: Some(60.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            "google",
            vec![
                Rates {
                    // Gemini 3.1 Pro (current default). $2/$12 for ≤200K input; the
                    // >200K step-up ($4/$18) now lives in `TIER_TABLE`. Must
                    // precede broad `gemini` (flash).
                    model_prefix: "gemini-3.1-pro",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(12.0),
                    cache_read_per_mtok: Some(0.20),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(12.0),
                },
                Rates {
                    // Gemini 3.1 Flash-Lite (models.dev google, 2026-08-15).
                    // Without this row it fell through to the broad `gemini`
                    // catch-all at $0.075/$0.30 — 3x/5x low.
                    model_prefix: "gemini-3.1-flash-lite",
                    input_per_mtok: Some(0.25),
                    output_per_mtok: Some(1.50),
                    cache_read_per_mtok: Some(0.025),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(1.50),
                },
                Rates {
                    // Gemini 3.7 Flash (models.dev google, 2026-08-15) — newest
                    // flash line; without this row it priced ~5x low on the broad
                    // `gemini` row.
                    model_prefix: "gemini-3.7-flash",
                    input_per_mtok: Some(0.75),
                    output_per_mtok: Some(3.75),
                    cache_read_per_mtok: Some(0.075),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(3.75),
                },
                // The Gemini 3.x **flash** tiers are ~20x the 2.0-flash rate the
                // broad `gemini` row below carries. Without these rows every 3.x
                // flash id — including the `gemini` preset's own aux model — priced
                // at $0.075/$0.30, which is not a rounding error: it is the figure
                // `cost_aware` sorts on and the one a run's cost estimate reports.
                // `-lite` must precede `-flash`, being a longer prefix of neither.
                Rates {
                    model_prefix: "gemini-3.6-flash",
                    input_per_mtok: Some(1.50),
                    output_per_mtok: Some(7.50),
                    cache_read_per_mtok: Some(0.15),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(7.50),
                },
                Rates {
                    model_prefix: "gemini-3.5-flash-lite",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(2.50),
                    cache_read_per_mtok: Some(0.03),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(2.50),
                },
                Rates {
                    model_prefix: "gemini-3.5-flash",
                    input_per_mtok: Some(1.50),
                    output_per_mtok: Some(9.0),
                    cache_read_per_mtok: Some(0.15),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(9.0),
                },
                Rates {
                    // `gemini-3-flash-preview` (the aux model). This row used to
                    // hold the 3.x *Pro* rate as a deliberate stand-in ("errs high
                    // rather than 20x low") because no separate rate was published
                    // for the preview id. One is now published, so the stand-in has
                    // nothing left to stand in for: $0.50/$3.00 with $0.05 cache
                    // reads, i.e. the row was 3x high.
                    model_prefix: "gemini-3-flash",
                    input_per_mtok: Some(0.50),
                    output_per_mtok: Some(3.0),
                    cache_read_per_mtok: Some(0.05),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(7.50),
                },
                Rates {
                    // Gemini 2.5 Flash-Lite / Flash (models.dev google,
                    // 2026-08-15). `gemini-2.5-flash` is the `gemini` preset's
                    // last fallback rung and previously fell through to the broad
                    // `gemini` row at $0.075/$0.30 — 4x/8x low. `-lite` precedes
                    // `-flash` (longer prefix of the same stem).
                    model_prefix: "gemini-2.5-flash-lite",
                    input_per_mtok: Some(0.10),
                    output_per_mtok: Some(0.40),
                    cache_read_per_mtok: Some(0.01),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(0.40),
                },
                Rates {
                    model_prefix: "gemini-2.5-flash",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(2.50),
                    cache_read_per_mtok: Some(0.03),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(2.50),
                },
                Rates {
                    model_prefix: "gemini-2.5-pro",
                    input_per_mtok: Some(1.25),
                    output_per_mtok: Some(10.0),
                    cache_read_per_mtok: Some(0.125),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(10.0),
                },
                Rates {
                    model_prefix: "gemini-2.0-flash",
                    input_per_mtok: Some(0.075),
                    output_per_mtok: Some(0.30),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(0.30),
                },
                Rates {
                    model_prefix: "gemini",
                    input_per_mtok: Some(0.075),
                    output_per_mtok: Some(0.30),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(0.30),
                },
            ],
        ),
        (
            "deepseek",
            // V4 rates from the official pricing page (RMB → USD @ ~7.2). The
            // legacy deepseek-chat / deepseek-reasoner aliases retire 2026-07-24
            // and now bill at v4-flash rates. Prior figures were stale V3 and
            // mis-scaled (v4-pro was ~4x too high, v4-flash cache_read 10x).
            vec![
                Rates {
                    // ¥3 in / ¥6 out / ¥0.025 cache-hit.
                    model_prefix: "deepseek-v4-pro",
                    input_per_mtok: Some(0.435),
                    output_per_mtok: Some(0.87),
                    cache_read_per_mtok: Some(0.003_625),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // ¥1 in / ¥2 out / ¥0.02 cache-hit.
                    model_prefix: "deepseek-v4-flash",
                    input_per_mtok: Some(0.14),
                    output_per_mtok: Some(0.28),
                    cache_read_per_mtok: Some(0.0028),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Thinking-mode alias of v4-flash; billed at v4-flash rates.
                    model_prefix: "deepseek-reasoner",
                    input_per_mtok: Some(0.14),
                    output_per_mtok: Some(0.28),
                    cache_read_per_mtok: Some(0.0028),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Broad fallback; deepseek-chat is now the v4-flash
                    // non-thinking alias → same v4-flash rates.
                    model_prefix: "deepseek",
                    input_per_mtok: Some(0.14),
                    output_per_mtok: Some(0.28),
                    cache_read_per_mtok: Some(0.0028),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            "xai",
            vec![
                // Grok 4.x generations: dotted/suffixed specifics precede the
                // `grok-4` base, which precedes the grok-3-era broad fallback.
                Rates {
                    // Grok 4.6 / 4.5 (models.dev xai, 2026-08-15). Without these
                    // rows both fell through to the broad `grok` row at
                    // $3/$15 — 1.5x/2.5x high.
                    model_prefix: "grok-4.6",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(6.0),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "grok-4.5",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(6.0),
                    cache_read_per_mtok: Some(0.30),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "grok-4.3",
                    input_per_mtok: Some(1.25),
                    output_per_mtok: Some(2.50),
                    cache_read_per_mtok: Some(0.20),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "grok-4-fast",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(0.50),
                    cache_read_per_mtok: Some(0.05),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Grok Code Fast 1 — xAI's coding-tier cheap model (pi-mono
                // 2026-09, xai + github-copilot both serve it). Same rough
                // shape as the 4-fast row but a distinct prefix: it would
                // otherwise bill at the broad `grok-4` rate (12x high). Must
                // precede `grok-4`.
                Rates {
                    model_prefix: "grok-code-fast-1",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(1.50),
                    cache_read_per_mtok: Some(0.05),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // grok-3-mini is the cheap tier, but it used to inherit the
                // broad `grok` row below — the *flagship* grok-3 rate — which
                // priced it ~5x its own primary. The cross-table drift guard
                // (`aux_model_is_not_pricier_than_the_default`) is what
                // surfaced it: xAI's preset named grok-3-mini as its cheap aux
                // model while the table billed it at $18/Mtok blended against
                // grok-4.3's $3.75. xAI's published mini rate is $0.30/$0.50.
                // Must precede the broader `grok-3` row below (which is its
                // prefix in `prefix_matches`'s dot/dash-equivalent sense).
                Rates {
                    model_prefix: "grok-3-mini",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(0.50),
                    cache_read_per_mtok: Some(0.075),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Grok 3 flagship (pi-mono 2026-09, models.dev xai):
                    // $3/$15 — same as the broad `grok` row that follows but
                    // distinct prefix so the canonicalised 3 / 3-mini ids reach
                    // the right shape. Must precede the `grok` broad row.
                    model_prefix: "grok-3",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.75),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Grok 2 Vision (pi-mono 2026-09, models.dev xai): 8K window +
                // image input, $5/$15 (same as the grok-2 base below). Must
                // precede `grok-2` so the canonicalised 2-vision id resolves
                // its own row instead of the broader grok-2 shape (which
                // happens to match here, but the vision flag is what's at
                // stake — see the capability row).
                Rates {
                    model_prefix: "grok-2-vision",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Grok 2 base (pi-mono 2026-09): 131K / 8K, $5/$15. Distinct
                // from the broad `grok` row's $3/$15 — Grok 2 was the more
                // expensive flagship. Must precede `grok`.
                Rates {
                    model_prefix: "grok-2",
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "grok",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.75),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            "mistral",
            vec![
                // Magistral reasoning family (pi-mono 2026-09, models.dev
                // mistral): $0.50/$1.50 small + $0.50/$1.80 medium on the small
                // and medium rungs; both reasoning-on and tool-capable. Must
                // precede `mistral-large-latest` below, whose $0.50/$1.50 is
                // coincidentally the same input price but only the Magistral
                // small row is vision-on.
                Rates {
                    model_prefix: "magistral-small",
                    input_per_mtok: Some(0.50),
                    output_per_mtok: Some(1.50),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "magistral",
                    input_per_mtok: Some(0.50),
                    output_per_mtok: Some(1.80),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Devstral coding family (pi-mono 2026-09): $0.20/$0.60 on the
                // 262K latest row, $0.10/$0.30 on the smaller 128K tiers. All
                // distinct prefixes that fall through to the broad `mistral`
                // rate without their own row. Must precede `mistral`.
                Rates {
                    model_prefix: "devstral",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Codestral (pi-mono 2026-09): $0.30/$0.90 text-only code model.
                // Distinct from `mistral`'s $0.20/$0.60 (output 1.5x).
                Rates {
                    model_prefix: "codestral",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(0.90),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Ministral 3B/8B (pi-mono 2026-09): $0.10/$0.10 — text-only,
                // matching the `mistral` broad row by coincidence. Pin the
                // prefix so the canonicalised id resolves the documented row
                // ahead of the broad fallback.
                Rates {
                    model_prefix: "ministral",
                    input_per_mtok: Some(0.10),
                    output_per_mtok: Some(0.10),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Pixtral vision family (pi-mono 2026-09): $0.20/$0.20 (large
                // + 12b). Distinct from the broad `mistral` row so the
                // vision-on flag and the same-cost doc row stay explicit.
                Rates {
                    model_prefix: "pixtral",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(0.20),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // Open-mixtral-8x22B / 8x7B / Open-mistral-7B (pi-mono 2026-09):
                // all legacy open-weights ids that don't share a prefix with
                // `mistral-*`. The 7B row's 8K window is the dangerous one
                // (broad `mistral` over-promises by 16x). Must precede
                // `mistral-large-latest` below — it doesn't shadow any row, but
                // listing them up here keeps the open-weights family grouped.
                Rates {
                    model_prefix: "open-mixtral-8x22b",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(6.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "open-mixtral-8x7b",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "open-mistral-7b",
                    input_per_mtok: Some(0.25),
                    output_per_mtok: Some(0.25),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // The `mistral` preset's *default* — the 2512 snapshot at
                    // $0.50/$1.50 (models.dev mistral, 2026-08-15), NOT the
                    // 2411-era $2/$6 the family row below carries. Every default
                    // run was estimated 4x high. Must precede `mistral-large`.
                    model_prefix: "mistral-large-latest",
                    input_per_mtok: Some(0.50),
                    output_per_mtok: Some(1.50),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "mistral-large",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(6.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Advertised fallback rungs of the `mistral` preset
                    // (models.dev mistral, 2026-08-15). Without these rows both
                    // fell through to the broad family row at $0.20/$0.60 —
                    // 7.5x low for medium, input-side high for small.
                    model_prefix: "mistral-medium-latest",
                    input_per_mtok: Some(1.50),
                    output_per_mtok: Some(7.50),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "mistral-small-latest",
                    input_per_mtok: Some(0.15),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "mistral",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            "moonshot",
            vec![
                // K3 flagship, published USD rates (platform.kimi.ai
                // /docs/pricing/chat-k3): $3 in / $15 out, $0.30 on a cache hit.
                // Must precede the broad `kimi` row, which would price it 5x low.
                //
                // No `TIER_TABLE` row on purpose: unlike Gemini 2.5/3.1 Pro and
                // Claude Sonnet, K3 publishes *no* long-context premium above
                // 200K — the rate is flat across the full 1,048,576-token window.
                //
                // Only the *open platform* meters tokens. The Kimi Code
                // subscription ids are excluded by `QUOTA_BILLED_MODELS` — and
                // they have to be excluded by name, because three of them
                // (`kimi-for-coding*`, `kimi-code`) would otherwise be caught by
                // the broad `kimi` row below.
                Rates {
                    model_prefix: "kimi-k3",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.30),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                // K2.5/K2.6/K2.7 published USD rates (platform.kimi.ai) differ from
                // the legacy family fallback below. K2.7-code shares K2.6's tier.
                Rates {
                    // The `-highspeed` SKU is a separate 2x rate (models.dev
                    // moonshotai, 2026-08-15); without this row it billed at the
                    // `kimi-k2.7` base — half price. Must precede it.
                    model_prefix: "kimi-k2.7-code-highspeed",
                    input_per_mtok: Some(1.90),
                    output_per_mtok: Some(8.0),
                    cache_read_per_mtok: Some(0.38),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "kimi-k2.7",
                    input_per_mtok: Some(0.95),
                    output_per_mtok: Some(4.0),
                    cache_read_per_mtok: Some(0.19),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "kimi-k2.6",
                    input_per_mtok: Some(0.95),
                    output_per_mtok: Some(4.0),
                    cache_read_per_mtok: Some(0.16),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "kimi-k2.5",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(3.0),
                    cache_read_per_mtok: Some(0.10),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "kimi",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.50),
                    cache_read_per_mtok: Some(0.15),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "moonshot",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.50),
                    cache_read_per_mtok: Some(0.15),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        // ── Zhipu / Z.AI ─────────────────────────────────────────────────────
        // Previously absent even though the alias layer and capability table
        // already knew the vendor — estimates silently degraded to Unknown.
        (
            "zai",
            vec![
                // GLM 4.x family (pi-mono 2026-09, zai catalog). All four
                // 4.x tiers are reasoning models with distinct published rates
                // (z.ai USD); the vision SKUs (`4.5v`, `4.6v`) are slightly
                // cheaper than the text siblings on output. Must precede
                // `glm-5.2-fast` below.
                Rates {
                    model_prefix: "glm-4.7-flash",
                    input_per_mtok: Some(0.10),
                    output_per_mtok: Some(1.0),
                    cache_read_per_mtok: Some(0.02),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-4.7",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.20),
                    cache_read_per_mtok: Some(0.11),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-4.6v",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(0.90),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-4.6",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.20),
                    cache_read_per_mtok: Some(0.11),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-4.5v",
                    input_per_mtok: Some(0.20),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-4.5",
                    input_per_mtok: Some(0.35),
                    output_per_mtok: Some(1.10),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // GLM-5.2-Fast — the Fireworks router (`glm-5p2-fast`, an
                    // advertised `fireworks` fallback rung) and Baseten's
                    // `GLM-5.2-Fast` both publish $2.10/$6.60 (models.dev
                    // fireworks-ai + baseten, 2026-08-15); without this row both
                    // billed at the direct-API $1.40/$4.40 below. Must precede
                    // `glm-5.2`.
                    model_prefix: "glm-5.2-fast",
                    input_per_mtok: Some(2.10),
                    output_per_mtok: Some(6.60),
                    cache_read_per_mtok: Some(0.21),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // GLM-5.2 flagship (z.ai USD). Must precede glm-5 / glm-5-turbo.
                    model_prefix: "glm-5.2",
                    input_per_mtok: Some(1.40),
                    output_per_mtok: Some(4.40),
                    cache_read_per_mtok: Some(0.26),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Correction: old row carried GLM-5-Turbo's rate; GLM-5.1 = 1.4/4.4.
                    model_prefix: "glm-5.1",
                    input_per_mtok: Some(1.40),
                    output_per_mtok: Some(4.40),
                    cache_read_per_mtok: Some(0.26),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Precede broad glm-5 so Turbo isn't under-priced at the 5 rate.
                    model_prefix: "glm-5-turbo",
                    input_per_mtok: Some(1.20),
                    output_per_mtok: Some(4.0),
                    cache_read_per_mtok: Some(0.24),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "glm-5",
                    input_per_mtok: Some(1.0),
                    output_per_mtok: Some(3.20),
                    cache_read_per_mtok: Some(0.20),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // GLM-4.x family fallback.
                    model_prefix: "glm",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.20),
                    cache_read_per_mtok: Some(0.11),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        // ── Alibaba / Qwen (DashScope) ───────────────────────────────────────
        (
            "qwen",
            vec![
                // Qwen QwQ — reasoning-tier Qwen, 131K / 16K (pi-mono 2026-09,
                // groq catalog). Must precede `qwen` so the reasoning-on flag
                // is correct on QwQ ids; broad `qwen` is reasoning-off.
                Rates {
                    model_prefix: "qwen-qwq",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(0.60),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "qwen3.6-flash",
                    input_per_mtok: Some(0.029),
                    output_per_mtok: Some(0.287),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "qwen3.6-plus",
                    input_per_mtok: Some(0.115),
                    output_per_mtok: Some(0.688),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "qwen3-max",
                    input_per_mtok: Some(0.359),
                    output_per_mtok: Some(1.434),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        // ── MiniMax ──────────────────────────────────────────────────────────
        // M2 family flat pricing (MiniMax open-platform pricing, 2026-06). The
        // `minimax` provider preset previously had no reachable rate, so its runs
        // always reported `CostStatus::Unknown`; `canonical_provider_id("minimax")`
        // now resolves, so this section is consulted.
        (
            "minimax",
            vec![
                Rates {
                    // M3 (current default) — without this row the default id
                    // reports CostStatus::Unknown. Must precede minimax-m2.
                    //
                    // The $0.60/$2.40 this used to carry is MiniMax's *over-512K*
                    // step-up, not the base rate, so every M3 run was estimated at
                    // 2x. Aleph has no tier row for it: the base is corrected here
                    // and long M3 prompts are now a documented under-estimate
                    // rather than a blanket over-estimate.
                    model_prefix: "minimax-m3",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // The `-highspeed` variants are a separate SKU at 2x the base
                    // tier, and both `minimax` presets advertise
                    // `MiniMax-M2.7-highspeed` in their chains — without this row
                    // it fell through to `minimax-m2` and billed at half. Must
                    // precede `minimax-m2`.
                    model_prefix: "minimax-m2.7-highspeed",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.40),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: Some(0.375),
                    reasoning_per_mtok: None,
                },
                Rates {
                    // M2.7 (the `minimax` presets' aux) publishes cache rates the
                    // family row below does not (models.dev minimax, 2026-08-15).
                    // Same base $0.30/$1.20, so this row exists for the cache
                    // columns. Must precede `minimax-m2`.
                    model_prefix: "minimax-m2.7",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: Some(0.375),
                    reasoning_per_mtok: None,
                },
                // MiniMax-M2.5-highspeed — 2x the M2.5 base (models.dev
                // minimax, 2026-08-15), same shape as the `-highspeed` rows
                // above. Must precede `minimax-m2.5`.
                Rates {
                    model_prefix: "minimax-m2.5-highspeed",
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.40),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: Some(0.375),
                    reasoning_per_mtok: None,
                },
                // MiniMax-M2.5 — same $0.30/$1.20 as the broad M2 row, but
                // with cache rates M2.x publishes on its newer snapshots. Must
                // precede `minimax-m2.1` and `minimax-m2` below.
                Rates {
                    model_prefix: "minimax-m2.5",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: Some(0.375),
                    reasoning_per_mtok: None,
                },
                // MiniMax-M2.1 — same rate as the broad M2 row; explicit prefix
                // so the canonicalised M2.1 id resolves the documented row
                // ahead of the broad fallback.
                Rates {
                    model_prefix: "minimax-m2.1",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: Some(0.06),
                    cache_creation_per_mtok: Some(0.375),
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "minimax-m2",
                    input_per_mtok: Some(0.30),
                    output_per_mtok: Some(1.20),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        // ── Baidu ERNIE (Qianfan) ────────────────────────────────────────────
        // Qianfan publishes in RMB; these are its own USD figures. ERNIE 5.0 (the
        // multimodal reasoning tier) costs more than 5.1, so 5.1 must precede it
        // only for readability — the prefixes do not overlap.
        (
            "baidu",
            vec![
                Rates {
                    model_prefix: "ernie-5.1",
                    input_per_mtok: Some(0.591),
                    output_per_mtok: Some(2.658),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "ernie-5.0",
                    input_per_mtok: Some(0.886),
                    output_per_mtok: Some(3.544),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        // ── Volcengine Doubao (Ark) ──────────────────────────────────────────
        // Previously ABSENT: `canonical_provider_id` had no doubao branch, so every
        // doubao run reported CostStatus::Unknown. Now wired (alias.rs) + priced.
        // RMB → USD @ ~7.2; best-effort (Doubao tiers shift often).
        (
            "doubao",
            vec![
                Rates {
                    // Seed 2.1 Pro and Seed Evolving share the top tier — 2x the
                    // Turbo rate the family row below carries, so both need to
                    // precede it.
                    model_prefix: "doubao-seed-2-1-pro",
                    input_per_mtok: Some(0.885),
                    output_per_mtok: Some(4.427),
                    cache_read_per_mtok: Some(0.177),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "doubao-seed-evolving",
                    input_per_mtok: Some(0.885),
                    output_per_mtok: Some(4.427),
                    cache_read_per_mtok: Some(0.177),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Doubao-Seed Turbo tier — the published Seed 2.1 Turbo rate,
                    // and the family default for other Seed ids.
                    model_prefix: "doubao-seed",
                    input_per_mtok: Some(0.443),
                    output_per_mtok: Some(2.214),
                    cache_read_per_mtok: Some(0.0885),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    // Legacy non-Seed fallback (doubao-1.5-pro-256k etc.).
                    model_prefix: "doubao",
                    input_per_mtok: Some(0.11),
                    output_per_mtok: Some(0.28),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            // StepFun Step-3.x Flash line. Source: openclaw `stepfun` plugin
            // catalog (2026-08). `cacheWrite: 0` there means "not billed
            // separately", recorded as None — not as free.
            "stepfun",
            vec![
                Rates {
                    model_prefix: "step-3.7-flash",
                    input_per_mtok: Some(0.2),
                    output_per_mtok: Some(1.15),
                    cache_read_per_mtok: Some(0.04),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "step-3.5-flash",
                    input_per_mtok: Some(0.1),
                    output_per_mtok: Some(0.3),
                    cache_read_per_mtok: Some(0.02),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            // Xiaomi MiMo v2.5. Source: openclaw `xiaomi` plugin catalog
            // (2026-08). The `-pro` row must precede the family row — `mimo-v2.5`
            // is a prefix of `mimo-v2.5-pro` and would otherwise underprice the
            // flagship 3x (the prefix-shadow guard enforces the order).
            "xiaomi",
            vec![
                Rates {
                    // The `-ultraspeed` SKU (beta) is 3x the pro rate (models.dev
                    // xiaomi, 2026-08-15); without this row it billed at the pro
                    // rate. Must precede `mimo-v2.5-pro`, which is its prefix.
                    model_prefix: "mimo-v2.5-pro-ultraspeed",
                    input_per_mtok: Some(1.305),
                    output_per_mtok: Some(2.61),
                    cache_read_per_mtok: Some(0.0108),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "mimo-v2.5-pro",
                    input_per_mtok: Some(0.435),
                    output_per_mtok: Some(0.87),
                    cache_read_per_mtok: Some(0.0036),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "mimo-v2.5",
                    input_per_mtok: Some(0.14),
                    output_per_mtok: Some(0.28),
                    cache_read_per_mtok: Some(0.0028),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
        (
            // Meituan LongCat. Source: openclaw `longcat` plugin catalog
            // (2026-08). Cache write is billed at the input rate.
            "meituan",
            vec![Rates {
                model_prefix: "longcat-2.0",
                input_per_mtok: Some(0.75),
                output_per_mtok: Some(2.95),
                cache_read_per_mtok: Some(0.015),
                cache_creation_per_mtok: Some(0.75),
                reasoning_per_mtok: None,
            }],
        ),
        (
            // Perplexity Sonar. Source: models.dev `perplexity` section
            // (2026-08-15) — the round-3 deferral ("no accepted source") no longer
            // holds. Longest prefixes first: bare `sonar` is a prefix of every
            // sibling and would otherwise price them all at $1/$1. Note
            // `sonar-reasoning` (an advertised fallback rung) has no upstream
            // entry of its own and resolves to the `sonar` row — recorded here so
            // the next refresh does not re-discover it.
            "perplexity",
            vec![
                Rates {
                    model_prefix: "sonar-reasoning-pro",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(8.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "sonar-deep-research",
                    input_per_mtok: Some(2.0),
                    output_per_mtok: Some(8.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "sonar-pro",
                    input_per_mtok: Some(3.0),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
                Rates {
                    model_prefix: "sonar",
                    input_per_mtok: Some(1.0),
                    output_per_mtok: Some(1.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                },
            ],
        ),
    ]
});

/// Long-context pricing tiers, parallel to [`PRICE_TABLE`] and keyed the same
/// way `(provider, model_prefix)`. Kept separate (mirroring
/// [`crate::providers::metadata`]'s sibling-table pattern) so the common
/// flat-priced models in [`PRICE_TABLE`] stay untouched — only the handful of
/// models with a published >threshold premium appear here. Tiers within an
/// entry are sorted ascending by `min_input_tokens`; the highest threshold the
/// prompt has crossed wins. Sources are vendor pricing pages as of 2026-08.
static TIER_TABLE: LazyLock<Vec<(&'static str, &'static str, Vec<PriceTier>)>> =
    LazyLock::new(|| {
        vec![
            (
                "google",
                // Gemini 3.1 Pro (current `gemini` preset default, 1M window): the base
                // row's own comment recorded the >200K step-up ($4/$18) as "left to the
                // base rate — best-effort". That note predates nothing: it just never
                // got a tier row, so every long-context run on the *current default*
                // was billed at half price. Must precede `gemini-2.5-pro` only in
                // spirit (distinct prefixes); order here is newest-first for reading.
                "gemini-3.1-pro",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(4.0),
                    output_per_mtok: Some(18.0),
                    cache_read_per_mtok: Some(0.40),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(18.0),
                }],
            ),
            (
                "google",
                // Gemini 2.5 Pro: prompts over 200K input tokens bill at ~2x.
                "gemini-2.5-pro",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(2.50),
                    output_per_mtok: Some(15.0),
                    cache_read_per_mtok: Some(0.25),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: Some(15.0),
                }],
            ),
            // ── OpenAI GPT-5.4/5.5/5.6 long-context tiers (models.dev openai,
            // 2026-08-15; recorded 2026-08-13 for this round to adopt) ─────────────
            // Every 5.4+ flagship id has a 1.05M window with a >272K step-up. The
            // per-tier rates are NOT multiples of a single base — sol/terra/luna each
            // carry their own quote, so the three 5.6 rows precede the broad one.
            (
                "openai",
                "gpt-5.6-terra",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(4.0),
                    output_per_mtok: Some(18.0),
                    cache_read_per_mtok: Some(0.40),
                    cache_creation_per_mtok: Some(5.0),
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                "gpt-5.6-luna",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(0.40),
                    output_per_mtok: Some(1.80),
                    cache_read_per_mtok: Some(0.04),
                    cache_creation_per_mtok: Some(0.50),
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                // Covers plain `gpt-5.6` and `-sol`, which share the flagship quote.
                "gpt-5.6",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(10.0),
                    output_per_mtok: Some(45.0),
                    cache_read_per_mtok: Some(1.0),
                    cache_creation_per_mtok: Some(12.50),
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                "gpt-5.5-pro",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(60.0),
                    output_per_mtok: Some(270.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                "gpt-5.5",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(10.0),
                    output_per_mtok: Some(45.0),
                    cache_read_per_mtok: Some(1.0),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                "gpt-5.4-pro",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(60.0),
                    output_per_mtok: Some(270.0),
                    cache_read_per_mtok: None,
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "openai",
                // Explicitly *not* tiered (empty slice = "flat", same convention as
                // `claude-sonnet-4-6` below): mini/nano publish no >272K premium, and
                // without these rows the broad `gpt-5.4` tier would reach them by
                // prefix and double-bill every long mini/nano prompt.
                "gpt-5.4-mini",
                vec![],
            ),
            ("openai", "gpt-5.4-nano", vec![]),
            (
                "openai",
                "gpt-5.4",
                vec![PriceTier {
                    min_input_tokens: 272_000,
                    input_per_mtok: Some(5.0),
                    output_per_mtok: Some(22.50),
                    cache_read_per_mtok: Some(0.50),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "minimax",
                // MiniMax M3: prompts over 512K input tokens bill at 2x (models.dev
                // minimax, 2026-08-15). Closes the documented under-estimate left by
                // the 2026-08-13 base-rate correction.
                "minimax-m3",
                vec![PriceTier {
                    min_input_tokens: 512_000,
                    input_per_mtok: Some(0.60),
                    output_per_mtok: Some(2.40),
                    cache_read_per_mtok: Some(0.12),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "xai",
                // Grok 4.x: prompts over 200K input tokens bill at 2x (models.dev
                // xai, 2026-08-15). 4.6/4.5 share the $4/$12 step-up; 4.3 (the
                // preset default) doubles its own base.
                "grok-4.6",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(4.0),
                    output_per_mtok: Some(12.0),
                    cache_read_per_mtok: Some(1.0),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "xai",
                "grok-4.5",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(4.0),
                    output_per_mtok: Some(12.0),
                    cache_read_per_mtok: Some(0.60),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "xai",
                "grok-4.3",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(2.50),
                    output_per_mtok: Some(5.0),
                    cache_read_per_mtok: Some(0.40),
                    cache_creation_per_mtok: None,
                    reasoning_per_mtok: None,
                }],
            ),
            (
                "anthropic",
                // Explicitly *not* tiered, and the empty slice is how that is said:
                // Anthropic's pricing page states "Claude 4.6 and later models and
                // Claude Mythos Preview include the full 1M token context window at
                // standard pricing. (A 900k-token request is billed at the same
                // per-token rate as a 9k-token request.)"
                //
                // This row exists only to keep the broad `claude-sonnet-4` beta row
                // below from reaching 4.6+ by prefix. `claude-sonnet-5` and the
                // opus/fable 1M models need no row at all — a miss already means flat.
                //
                // Prefix matching cannot say "4.6 and later", so this covers exactly
                // 4.6: a future `claude-sonnet-4-7` would fall through to the beta row
                // and silently take the 2x again. Sonnet went 4.6 → 5, so there is no
                // such id today; if one appears it needs its own line here.
                // The table previously carried a `claude-sonnet-5` tier that copied the
                // 4.x beta's 2x/1.5x multipliers onto it, which over-estimated every
                // long-context run on the current default by roughly 2x.
                "claude-sonnet-4-6",
                vec![],
            ),
            (
                "anthropic",
                // Claude Sonnet 4.x 1M-context beta: prompts over 200K input tokens
                // bill input/cache at 2x and output at 1.5x. Pre-4.6 only — see the
                // negative row above.
                "claude-sonnet-4",
                vec![PriceTier {
                    min_input_tokens: 200_000,
                    input_per_mtok: Some(6.0),
                    output_per_mtok: Some(22.50),
                    cache_read_per_mtok: Some(0.60),
                    cache_creation_per_mtok: Some(7.50),
                    reasoning_per_mtok: None,
                }],
            ),
        ]
    });

/// Lower-case the provider id and accept a few common synonyms so callers
/// can pass the raw provider name from `ProviderConfig` without tagging.
///
/// Delegates to the shared
/// [`crate::providers::model_catalog::canonical_provider_id`]; the empty
/// string preserves this module's "unknown provider" sentinel contract.
fn canonical_provider(provider: &str) -> &'static str {
    crate::providers::model_catalog::canonical_provider_id(provider).unwrap_or("")
}

/// Strip provider tags / date stamps / aliases from a model id so the
/// prefix match is stable. Lower-cases for case-insensitive lookup.
///
/// Thin alias for the shared
/// [`crate::providers::model_catalog::canonicalize_model_id`].
fn canonicalize_model(model: &str) -> String {
    crate::providers::model_catalog::canonicalize_model_id(model)
}

// `RateBasis` and `RateCard` live in `aleph_protocol::providers::catalog`: the
// Panel picker, the CLI and `list_models` all render them, and two of those
// crates cannot depend on `alephcore`. `RateCard` stays what it was — a
// serialisable projection of the matched `Rates` entry.
pub use aleph_protocol::providers::{RateBasis, RateCard};

/// A resolved price-table hit: the rates, the vendor section they came from
/// (needed for the parallel [`TIER_TABLE`] lookup) and how we got there.
#[derive(Debug, Clone, Copy)]
struct ResolvedRates {
    rates: Rates,
    vendor_key: &'static str,
    basis: RateBasis,
}

/// Model ids whose endpoint bills a **plan quota**, not tokens.
///
/// [`PRICE_TABLE`] can say "this id costs $X"; it cannot say "this id has no
/// per-token price at all", and the difference is the whole point of this
/// list. Every entry is served only by Kimi Code (`api.kimi.com/coding`),
/// whose docs quote a *consumption multiplier* against a subscription — there
/// is no USD/Mtok figure to record, and inventing one is worse than
/// [`CostStatus::Unknown`].
///
/// `k3` / `k3-256k` / `k2p5` were already unpriced, but only because no prefix
/// happened to match them. `kimi-for-coding`, `kimi-for-coding-highspeed` and
/// `kimi-code` start with `kimi`, so they landed on the open platform's K2-era
/// family row and were quoted at $0.60/$2.50 — a rate the subscriber is not
/// being charged, on an endpoint that does not meter tokens.
///
/// Matched **exactly** against the canonicalised id, so it can never shadow an
/// open-platform model: `kimi-k3` and `kimi-k2.6` are genuinely per-token and
/// stay priced. Entries are therefore written in *canonical* form, not the
/// vendor's wire spelling — see `k2.5` below and the guard that enforces it.
///
/// Deliberate consequence: these ids report [`CostStatus::Unknown`], which the
/// failover layer maps to the `u64::MAX` "unpriced cloud" sentinel, so
/// `cost_aware` ranks them last rather than ahead of a confirmable price. That
/// is the honest ordering for a cost we cannot quote, and it already applied to
/// this endpoint's default model (`k3`) before the list existed.
const QUOTA_BILLED_MODELS: &[&str] = &[
    "k3",
    "k3-256k",
    "kimi-for-coding",
    "kimi-for-coding-highspeed",
    "kimi-code",
    // `k2p5` on the wire (and in the preset chain, and in
    // `reasoning_effort::is_other_moonshot`, which normalises differently).
    // Canonicalisation restores the Fireworks-style `<digit>p<digit>` to a
    // decimal point before this list is read, so the wire spelling here would
    // be a row nothing can reach. Guarded by
    // `quota_billed_ids_are_stated_in_lookup_form`.
    "k2.5",
];

/// No verified price yet. Block broader family rates on both lookup passes.
const UNPRICED_MODEL_PREFIXES: &[&str] = &[
    "kimi-k3.1-pro",
    "minimax-m4",
    "minimax-m3.1-flash",
    "glm-5.4",
    "glm-5.3",
];

/// Find the first [`Rates`] row in `vendor`'s section that prefix-matches an
/// already-canonicalised model id.
fn rates_in(vendor: &str, canonical_model: &str) -> Option<Rates> {
    PRICE_TABLE
        .iter()
        .find(|(p, _)| *p == vendor)?
        .1
        .iter()
        .find(|r| prefix_matches(canonical_model, r.model_prefix))
        .copied()
}

/// Resolve the [`Rates`] entry for a `(provider, model)` pair, or `None` when
/// neither the provider nor the model names a vendor that prices it. Shared by
/// [`estimate`] and [`rate_card`] so both stay on one canonicalisation +
/// lookup path.
///
/// Two passes, in confidence order (see [`RateBasis`]):
/// 1. **Direct** — the provider id canonicalises to a vendor whose section
///    prices this model. Unchanged from the original behaviour.
/// 2. **Vendor-inferred** — otherwise, the *model* id names its vendor
///    ([`infer_vendor`]). This is what makes aggregators, Bedrock and private
///    relays priceable instead of permanently `Unknown`.
///
/// [`QUOTA_BILLED_MODELS`] short-circuits ahead of both, because the second
/// pass is the one that would otherwise re-price them: those ids name Kimi as
/// their vendor no matter which provider id is asked about.
fn lookup_rates(provider: &str, model: &str) -> Option<ResolvedRates> {
    let canonical = canonicalize_model(model);
    if QUOTA_BILLED_MODELS.contains(&canonical.as_str())
        || UNPRICED_MODEL_PREFIXES
            .iter()
            .any(|prefix| prefix_matches(&canonical, prefix))
    {
        return None;
    }

    let provider_key = canonical_provider(provider);
    if !provider_key.is_empty() {
        if let Some(rates) = rates_in(provider_key, &canonical) {
            return Some(ResolvedRates {
                rates,
                vendor_key: provider_key,
                basis: RateBasis::Direct,
            });
        }
    }

    let vendor = crate::providers::model_catalog::infer_vendor(model)?;
    let rates = rates_in(vendor, &canonical)?;
    Some(ResolvedRates {
        rates,
        vendor_key: vendor,
        basis: RateBasis::VendorInferred,
    })
}

fn lookup_tiers(provider: &str, model: &str) -> Option<&'static [PriceTier]> {
    TIER_TABLE
        .iter()
        .find(|(vendor, prefix, _)| *vendor == provider && prefix_matches(model, prefix))
        .map(|(_, _, tiers)| tiers.as_slice())
}

#[derive(Debug)]
pub(crate) struct ResolvedTariff {
    pub(crate) base: RateCard,
    pub(crate) tiers: Vec<RateTier>,
}

impl ResolvedTariff {
    fn reference(provider: &str, model: &str) -> Option<Self> {
        let resolved = lookup_rates(provider, model)?;
        let base = resolved.card();
        let canonical_model = canonicalize_model(model);
        let tiers = lookup_tiers(resolved.vendor_key, &canonical_model)
            .map(|tiers| {
                tiers
                    .iter()
                    .map(|tier| RateTier {
                        min_input_tokens: u64::from(tier.min_input_tokens),
                        rates: RateCard {
                            input_per_mtok: tier.input_per_mtok,
                            output_per_mtok: tier.output_per_mtok,
                            cache_read_per_mtok: tier.cache_read_per_mtok,
                            cache_creation_per_mtok: tier.cache_creation_per_mtok,
                            reasoning_per_mtok: tier.reasoning_per_mtok,
                            basis: base.basis,
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self { base, tiers })
    }

    pub(crate) fn resolve(
        provider: &str,
        model: &str,
        base_url: Option<&str>,
        protocol: Option<&str>,
        model_def: Option<&ModelDef>,
    ) -> Option<Self> {
        Self::resolve_for_connection(provider, model, base_url, protocol, model_def, false)
    }

    fn resolve_for_connection(
        provider: &str,
        model: &str,
        base_url: Option<&str>,
        protocol: Option<&str>,
        model_def: Option<&ModelDef>,
        require_connection_evidence: bool,
    ) -> Option<Self> {
        let facts = crate::providers::model_catalog::record::direct_model_facts(
            provider, base_url, protocol, model,
        );
        let mut tariff = match facts {
            Some((_, cost)) => cost.map(|base| Self {
                base,
                tiers: Vec::new(),
            }),
            None => Self::reference(provider, model),
        };
        let official = crate::providers::model_catalog::record::is_preset_endpoint(
            provider, base_url, protocol,
        );
        if !official {
            if let Some(tariff) = &mut tariff {
                tariff.base.basis = RateBasis::VendorInferred;
                for tier in &mut tariff.tiers {
                    tier.rates.basis = RateBasis::VendorInferred;
                }
            }
        }
        if require_connection_evidence
            && tariff
                .as_ref()
                .is_some_and(|tariff| tariff.base.basis == RateBasis::VendorInferred)
        {
            tariff = None;
        }
        let Some(cost) = model_def.and_then(|def| def.cost.as_ref()) else {
            return tariff;
        };
        let has_configured_tiers = !cost.tiers.is_empty();
        let configured = tariff.get_or_insert_with(|| Self {
            base: empty_configured_card(),
            tiers: Vec::new(),
        });
        let base = configured_card([
            cost.input,
            cost.output,
            cost.cache_read,
            cost.cache_write,
            cost.reasoning,
        ]);
        if has_price(base) {
            configured.base = overlay_rates(configured.base, base);
        }
        let mut tiers = Vec::new();
        for tier in &cost.tiers {
            let Some(min_input_tokens) = tier.input_tokens_above.checked_add(1) else {
                continue;
            };
            if cost
                .tiers
                .iter()
                .filter(|row| row.input_tokens_above == tier.input_tokens_above)
                .count()
                != 1
            {
                tracing::warn!(
                    provider,
                    model,
                    threshold = tier.input_tokens_above,
                    "Ignoring duplicate configured rate tier"
                );
                continue;
            }
            let rates = configured_card([
                tier.input,
                tier.output,
                tier.cache_read,
                tier.cache_write,
                None,
            ]);
            if has_price(rates) {
                tiers.push(RateTier {
                    min_input_tokens,
                    rates,
                });
            }
        }
        if has_configured_tiers && !tiers.is_empty() {
            tiers.sort_unstable_by_key(|tier| tier.min_input_tokens);
            configured.tiers = tiers;
        } else if has_price(base) {
            // A configured base component wins over the inherited tariff at any size.
            for tier in &mut configured.tiers {
                tier.rates = overlay_rates(tier.rates, base);
            }
        }
        tariff.filter(|tariff| has_price(tariff.base) || !tariff.tiers.is_empty())
    }

    fn settle(&self, provider: &str, model: &str, breakdown: &TokenBreakdown) -> CostEstimate {
        let prompt_tokens = u64::from(breakdown.input)
            + u64::from(breakdown.cache_read)
            + u64::from(breakdown.cache_creation);
        let rates = self
            .tiers
            .iter()
            .filter(|tier| prompt_tokens >= tier.min_input_tokens)
            .max_by_key(|tier| tier.min_input_tokens)
            .map_or(self.base, |tier| overlay_rates(self.base, tier.rates));
        let (usd, status) = apply_rates(breakdown, &rates);
        if status == CostStatus::Unknown {
            return CostEstimate::unknown(provider, model);
        }
        CostEstimate {
            usd,
            status,
            provider: provider.to_owned(),
            model: model.to_owned(),
            basis: Some(rates.basis),
        }
    }
}

impl ResolvedRates {
    fn card(&self) -> RateCard {
        let rates = self.rates;
        RateCard {
            input_per_mtok: rates.input_per_mtok,
            output_per_mtok: rates.output_per_mtok,
            cache_read_per_mtok: rates.cache_read_per_mtok,
            cache_creation_per_mtok: rates.cache_creation_per_mtok,
            reasoning_per_mtok: rates.reasoning_per_mtok,
            basis: self.basis,
        }
    }
}

fn empty_configured_card() -> RateCard {
    configured_card([None; 5])
}

fn configured_card([input, output, read, write, reasoning]: [Option<f64>; 5]) -> RateCard {
    let validate = |rate: Option<f64>| {
        rate.filter(|value| {
            let valid = value.is_finite() && *value >= 0.0;
            if !valid {
                tracing::warn!(value, "Ignoring invalid configured token rate");
            }
            valid
        })
    };
    RateCard {
        input_per_mtok: validate(input),
        output_per_mtok: validate(output),
        cache_read_per_mtok: validate(read),
        cache_creation_per_mtok: validate(write),
        reasoning_per_mtok: validate(reasoning),
        basis: RateBasis::Configured,
    }
}

fn has_price(card: RateCard) -> bool {
    [
        card.input_per_mtok,
        card.output_per_mtok,
        card.cache_read_per_mtok,
        card.cache_creation_per_mtok,
        card.reasoning_per_mtok,
    ]
    .into_iter()
    .any(|rate| rate.is_some())
}

fn overlay_rates(base: RateCard, overrides: RateCard) -> RateCard {
    RateCard {
        input_per_mtok: overrides.input_per_mtok.or(base.input_per_mtok),
        output_per_mtok: overrides.output_per_mtok.or(base.output_per_mtok),
        cache_read_per_mtok: overrides.cache_read_per_mtok.or(base.cache_read_per_mtok),
        cache_creation_per_mtok: overrides
            .cache_creation_per_mtok
            .or(base.cache_creation_per_mtok),
        reasoning_per_mtok: overrides.reasoning_per_mtok.or(base.reasoning_per_mtok),
        basis: overrides.basis,
    }
}

/// Return the reference per-million-token rate summary.
#[must_use]
pub fn rate_card(provider: &str, model: &str) -> Option<RateCard> {
    lookup_rates(provider, model).map(|resolved| resolved.card())
}

fn apply_rates(b: &TokenBreakdown, rates: &RateCard) -> (f64, CostStatus) {
    let (output, reasoning) = if b.output_includes_reasoning {
        let reasoning = rates
            .reasoning_per_mtok
            .map_or(0, |_| b.reasoning.min(b.output));
        (b.output - reasoning, reasoning)
    } else {
        (b.output, b.reasoning)
    };
    let mut usd = 0.0;
    let mut priced = false;
    let mut missing = false;
    for (tokens, rate) in [
        (b.input, rates.input_per_mtok),
        (output, rates.output_per_mtok),
        (b.cache_read, rates.cache_read_per_mtok),
        (b.cache_creation, rates.cache_creation_per_mtok),
        (reasoning, rates.reasoning_per_mtok),
    ] {
        if tokens == 0 {
            continue;
        }
        if let Some(rate) = rate {
            priced = true;
            usd += (f64::from(tokens) / 1_000_000.0) * rate;
        } else {
            missing = true;
        }
    }
    if !usd.is_finite() {
        return (0.0, CostStatus::Unknown);
    }
    let status = match (priced, missing) {
        (false, true) => CostStatus::Unknown,
        (true, true) => CostStatus::PartialMissingPrice,
        (_, false) => CostStatus::Complete,
    };
    (usd, status)
}

/// Estimate the cost of a run given its accumulated token breakdown.
///
/// Returns `CostStatus::Unknown` when either provider or model is not in
/// the table — callers should treat that as "no estimate available".
#[must_use]
pub fn estimate(provider: &str, model: &str, breakdown: &TokenBreakdown) -> CostEstimate {
    ResolvedTariff::reference(provider, model).map_or_else(
        || CostEstimate::unknown(provider, model),
        |tariff| tariff.settle(provider, model, breakdown),
    )
}

pub(crate) fn estimate_configured_attempt(
    provider: &str,
    config: &crate::config::ProviderConfig,
    dispatched: Option<&str>,
    reported: Option<&str>,
    breakdown: &TokenBreakdown,
) -> CostEstimate {
    let dispatched = dispatched.unwrap_or_default();
    let changed =
        reported.filter(|reported| canonicalize_model(dispatched) != canonicalize_model(reported));
    let model = changed.unwrap_or(dispatched);
    let def = config.model_defs.iter().find(|def| def.id == model);
    ResolvedTariff::resolve_for_connection(
        provider,
        model,
        config.base_url.as_deref(),
        config.protocol.as_deref(),
        def,
        changed.is_some(),
    )
    .map_or_else(
        || CostEstimate::unknown(provider, model),
        |tariff| tariff.settle(provider, model, breakdown),
    )
}

/// Price a legacy observation without connection configuration. A conflicting response identity needs a rate
/// directly supported by the dispatch provider before it can replace the route.
pub(crate) fn estimate_observed(
    provider: &str,
    dispatched_model: Option<&str>,
    reported_model: Option<&str>,
    breakdown: &TokenBreakdown,
) -> CostEstimate {
    let dispatched_model = dispatched_model.unwrap_or_default();
    if let Some(reported) = reported_model {
        if canonicalize_model(dispatched_model) != canonicalize_model(reported) {
            let estimate = estimate(provider, reported, breakdown);
            return if estimate.basis == Some(RateBasis::Direct) {
                estimate
            } else {
                CostEstimate::unknown(provider, reported)
            };
        }
    }
    estimate(provider, dispatched_model, breakdown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusive_reasoning_without_a_separate_tariff_has_complete_coverage() {
        let usage = TokenBreakdown {
            input: 100_000,
            output: 10_000,
            reasoning: 2_500,
            output_includes_reasoning: true,
            ..Default::default()
        };
        let bill = estimate("anthropic", "claude-sonnet-4-5", &usage);
        assert!((bill.usd - 0.45).abs() < 1e-12);
        assert_eq!(bill.status, CostStatus::Complete);
    }

    #[test]
    fn exact_endpoint_rates_and_configured_thresholds_settle_from_the_catalog() {
        let usage = TokenBreakdown {
            input: 100_000,
            output: 10_000,
            ..Default::default()
        };
        for (model, expected) in [("claude-opus-5-5", 0.60), ("claude-sonnet-5-5", 0.30)] {
            let tariff = ResolvedTariff::resolve(
                "anthropic",
                model,
                Some("https://api.anthropic.com"),
                None,
                None,
            )
            .unwrap();
            assert!((tariff.settle("anthropic", model, &usage).usd - expected).abs() < 1e-12);
        }
        let mirror = ResolvedTariff::resolve(
            "anthropic",
            "claude-opus-5-5",
            Some("https://relay.invalid"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(mirror.base.basis, RateBasis::VendorInferred);
        assert!((mirror.settle("anthropic", "claude-opus-5-5", &usage).usd - 0.75).abs() < 1e-12);

        let def: ModelDef = serde_json::from_value(serde_json::json!({
            "id": "custom", "cost": { "input": 0.0, "output": 2.0,
                "cache_read": 0.0, "tiers": [{"input_tokens_above": 100_000, "output": 4.0}] }
        }))
        .unwrap();
        let tariff = ResolvedTariff::resolve("fixture", "custom", None, None, Some(&def)).unwrap();
        assert_eq!(tariff.base.input_per_mtok, Some(0.0));
        assert!((tariff.settle("fixture", "custom", &usage).usd - 0.02).abs() < 1e-12);
        let crossed = TokenBreakdown {
            cache_read: 1,
            ..usage
        };
        assert!((tariff.settle("fixture", "custom", &crossed).usd - 0.04).abs() < 1e-12);
        let unpriced = TokenBreakdown {
            cache_creation: 1,
            ..Default::default()
        };
        assert_eq!(
            tariff.settle("fixture", "custom", &unpriced).status,
            CostStatus::Unknown
        );
    }

    #[test]
    fn reported_model_configuration_does_not_promote_inferred_components() {
        let mut config = crate::config::ProviderConfig::test_config("relay-alias");
        config.base_url = Some("https://relay.invalid".into());
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id": "claude-opus-5-5", "cost": { "input": 2.0 }
            }))
            .unwrap(),
        );
        let bill = estimate_configured_attempt(
            "anthropic",
            &config,
            Some("relay-alias"),
            Some("claude-opus-5-5"),
            &TokenBreakdown {
                input: 100_000,
                output: 10_000,
                ..Default::default()
            },
        );
        assert_eq!(bill.status, CostStatus::PartialMissingPrice);
        assert_eq!(bill.basis, Some(RateBasis::Configured));
        assert!((bill.usd - 0.20).abs() < 1e-12);
    }

    /// Anti-drift guard: every vendor key in [`PRICE_TABLE`] / [`TIER_TABLE`]
    /// must be reachable through [`canonical_provider`]. A price section whose
    /// key no provider alias resolves to is dead — its rates can never be
    /// looked up. This replaces the references' "single vendor table can't
    /// drift" property with an explicit Rust assertion, since Aleph keeps the
    /// vendor knowledge in several parallel tables.
    #[test]
    fn every_price_table_vendor_is_resolvable() {
        for (vendor, _) in PRICE_TABLE.iter() {
            assert_eq!(
                canonical_provider(vendor),
                *vendor,
                "PRICE_TABLE vendor {vendor:?} is not a fixed point of \
                 canonical_provider — its rates are unreachable (drift)"
            );
        }
        for (vendor, _, _) in TIER_TABLE.iter() {
            assert_eq!(
                canonical_provider(vendor),
                *vendor,
                "TIER_TABLE vendor {vendor:?} is unreachable via canonical_provider"
            );
        }
    }

    /// Prefix-shadow guard. Lookup is "first declaration whose prefix matches",
    /// so a broad row placed above a specific one silently kills it — the
    /// specific row still compiles, still reads correctly, and is simply never
    /// reached. Every `claude-opus-4-*` rate would vanish behind a stray
    /// `claude` row, and nothing but a hand-computed estimate would notice.
    ///
    /// Uses [`prefix_matches`] — the lookup's own predicate — so the guard also
    /// sees shadowing that only exists once separators are folded.
    #[test]
    fn no_price_row_is_shadowed_by_an_earlier_broader_prefix() {
        for (vendor, rows) in PRICE_TABLE.iter() {
            for (i, later) in rows.iter().enumerate() {
                for earlier in &rows[..i] {
                    assert!(
                        !prefix_matches(later.model_prefix, earlier.model_prefix),
                        "{vendor}: {:?} is unreachable — the earlier {:?} row \
                         already prefix-matches it. Move the specific row up.",
                        later.model_prefix,
                        earlier.model_prefix
                    );
                }
            }
        }
    }

    /// Rate rows are written in the vendor's own spelling of a generation
    /// separator, but a host may publish the other one — Copilot serves
    /// Anthropic models as `claude-opus-4.8`. The dotted id used to fall past
    /// the `claude-opus-4-8` row onto the broader `claude-opus-4` rate and bill
    /// every run on it at the wrong number, with nothing to notice but a
    /// hand-computed estimate.
    #[test]
    fn generation_separator_spelling_reaches_the_same_rate_row() {
        for (a, b) in [
            ("claude-opus-4.8", "claude-opus-4-8"),
            ("claude-haiku-4.5", "claude-haiku-4-5"),
        ] {
            assert_eq!(
                rate_card("anthropic", a),
                rate_card("anthropic", b),
                "{a} and {b} name the same model"
            );
        }
        // Mirror image, through the tier table as well as the rate table: the
        // dashed spelling of a dotted row must reach it.
        assert_eq!(
            rate_card("openai", "gpt-5-6"),
            rate_card("openai", "gpt-5.6")
        );
        // `PriceTier` is not `PartialEq` (nothing in production compares two),
        // so equality of the resolved slices is the assertion. Pointer
        // identity would have been stronger, but `TIER_TABLE` is a `LazyLock`
        // so each call hands out a fresh `Vec` clone.
        let dashed = lookup_tiers("google", &canonicalize_model("gemini-2-5-pro"));
        let dotted = lookup_tiers("google", &canonicalize_model("gemini-2.5-pro"));
        assert!(dotted.is_some(), "the dotted spelling is the table's own");
        assert!(
            matches!(
                (dashed, dotted),
                (Some(a), Some(b)) if a == b
            ),
            "gemini-2-5-pro missed the long-context tier its dotted twin gets"
        );
    }

    /// Same hazard on the tier axis, where the entries are `(vendor, prefix)`
    /// pairs in one flat list.
    #[test]
    fn no_tier_row_is_shadowed_by_an_earlier_broader_prefix() {
        for (i, (vendor, prefix, _)) in TIER_TABLE.iter().enumerate() {
            for (earlier_vendor, earlier_prefix, _) in &TIER_TABLE[..i] {
                if earlier_vendor != vendor {
                    continue;
                }
                assert!(
                    !prefix_matches(prefix, earlier_prefix),
                    "{vendor}: tier {prefix:?} is unreachable behind {earlier_prefix:?}"
                );
            }
        }
    }

    /// Whether a long prompt costs more per token is a *vendor* fact with two
    /// answers, and the table has to be able to say both.
    ///
    /// The guard used to assert only the first: "the current flagship must be
    /// tiered", written when `claude-sonnet-4` and `gemini-2.5-pro` had tiers
    /// their 1M-window successors did not. Anthropic has since published the
    /// other answer for its own line — 4.6 and later "include the full 1M token
    /// context window at standard pricing" — so asserting the tier for
    /// `claude-sonnet-5` would now pin a 2x over-estimate in place. Both halves
    /// are asserted here so removing either row is loud.
    #[test]
    fn long_context_tiers_follow_the_vendor_not_the_generation() {
        // Input-only breakdowns: mixing output tokens in would let the output
        // rate dominate the short case and mask the input tier entirely.
        let long_prompt = TokenBreakdown {
            input: 400_000,
            ..Default::default()
        };
        let short_prompt = TokenBreakdown {
            input: 100_000,
            ..Default::default()
        };
        let per_token = |provider: &str, model: &str, b: &TokenBreakdown| {
            estimate(provider, model, b).usd / f64::from(b.input)
        };

        // Tiered: the vendor publishes a step-up above 200K.
        for (provider, model) in [
            ("google", "gemini-3.1-pro-preview"),
            // Pre-4.6 Sonnet 1M beta — the row the negative row above protects.
            ("anthropic", "claude-sonnet-4-5"),
            // GPT-5.6: >272K step-up (models.dev openai, 2026-08-15).
            ("openai", "gpt-5.6"),
        ] {
            let (long, short) = (
                per_token(provider, model, &long_prompt),
                per_token(provider, model, &short_prompt),
            );
            assert!(
                long > short,
                "{provider}/{model}: a 400K prompt must bill above the base \
                 input rate (long={long}, short={short})"
            );
        }

        // Flat: "a 900k-token request is billed at the same per-token rate as a
        // 9k-token request". `claude-sonnet-4-6` is the case that needs the
        // negative row — without it the broad `claude-sonnet-4` beta row
        // catches it by prefix.
        for model in ["claude-sonnet-5", "claude-sonnet-4-6", "claude-opus-5"] {
            let (long, short) = (
                per_token("anthropic", model, &long_prompt),
                per_token("anthropic", model, &short_prompt),
            );
            assert!(
                (long - short).abs() < 1e-9,
                "anthropic/{model}: 4.6+ bills 1M at the standard rate \
                 (long={long}, short={short})"
            );
        }
    }

    /// Aggregators, clouds and relays resell other vendors' models under their
    /// own provider id. Before the vendor-inferred fallback they all priced as
    /// `Unknown`, which — combined with `unpriced_cost(Cloud) == u64::MAX` —
    /// sorted them last under `cost_aware` routing.
    #[test]
    fn resold_models_price_through_their_vendor() {
        for (provider, model) in [
            ("openrouter", "anthropic/claude-sonnet-5"),
            ("amazon-bedrock", "anthropic.claude-sonnet-5"),
            ("siliconflow", "deepseek-ai/DeepSeek-V3"),
            ("github-copilot", "gpt-4o"),
        ] {
            let card = rate_card(provider, model)
                .unwrap_or_else(|| panic!("{provider}/{model} must be priceable"));
            assert_eq!(
                card.basis,
                RateBasis::VendorInferred,
                "{provider}/{model} should be flagged as inferred, not quoted"
            );
        }
        // A vendor serving its own model stays `Direct` — the fallback must not
        // relabel first-party rates.
        assert_eq!(
            rate_card("anthropic", "claude-sonnet-5").unwrap().basis,
            RateBasis::Direct
        );

        // Deliberate limit, asserted so it stays deliberate: the fallback keys
        // on the model's *vendor*, and open-weight families have no vendor
        // price — Meta does not sell Llama inference, and each host prices it
        // differently (Groq / Together / Cerebras / Fireworks all differ). So a
        // hosted Llama stays unpriced rather than being assigned a fictional
        // "Meta rate". `unpriced_cost` still ranks it by endpoint tier.
        assert!(rate_card("groq", "llama-3.3-70b-versatile").is_none());
    }

    /// The open-weight stance, pinned across every family that now reaches a
    /// preset's advertised set.
    ///
    /// `gpt-oss` is the one that needs a guard rather than a comment: it infers
    /// vendor `openai` (OpenAI did release the weights), so the day somebody
    /// adds a broad `gpt` row to the OpenAI section, Groq-, Cerebras- and
    /// Baseten-hosted gpt-oss would silently start billing at OpenAI's hosted
    /// rate. Nemotron has the same shape via NVIDIA.
    #[test]
    fn open_weight_families_stay_unpriced() {
        for (provider, model) in [
            ("groq", "openai/gpt-oss-120b"),
            ("groq", "openai/gpt-oss-20b"),
            ("cerebras", "gpt-oss-120b"),
            ("baseten", "openai/gpt-oss-120b"),
            ("nvidia-nim", "nvidia/nemotron-3-ultra-550b-a55b"),
            ("together", "meta-llama/Llama-3.3-70B-Instruct-Turbo"),
        ] {
            assert!(
                rate_card(provider, model).is_none(),
                "{provider}/{model} must stay unpriced: no vendor sells this \
                 inference, and each host charges its own rate"
            );
        }
    }

    /// The Fireworks `p` separator is a pricing correctness issue, not just a
    /// tidiness one — both of its shipped ids used to fall past their own rate
    /// row into a much cheaper family fallback.
    #[test]
    fn fireworks_p_separator_ids_reach_their_own_rate() {
        let kimi = rate_card("fireworks", "accounts/fireworks/models/kimi-k2p6")
            .expect("kimi-k2p6 must price");
        assert_eq!(kimi.input_per_mtok, Some(0.95));
        // The `-fast` router is a separate 1.5x SKU (models.dev fireworks-ai,
        // 2026-08-15) — it must NOT fall through to the direct-API `glm-5.2`
        // rate ($1.40), which is exactly what it did before the
        // `glm-5.2-fast` row existed.
        let glm = rate_card("fireworks", "accounts/fireworks/routers/glm-5p2-fast")
            .expect("glm-5p2-fast must price");
        assert_eq!(glm.input_per_mtok, Some(2.10));
    }

    /// Gemini 3.x flash used to inherit the 2.0-flash rate from the broad
    /// `gemini` row — a 20x under-report on the tier the `gemini` preset's own
    /// aux model sits in.
    #[test]
    fn gemini_3x_flash_is_not_priced_as_2_0_flash() {
        for model in [
            "gemini-3.6-flash",
            "gemini-3.5-flash",
            "gemini-3-flash-preview",
        ] {
            let card = rate_card("gemini", model).unwrap_or_else(|| panic!("{model} must price"));
            assert!(
                card.input_per_mtok.unwrap_or(0.0) > 0.075,
                "{model} priced at {:?}/Mtok — that is the broad `gemini` row, \
                 i.e. the 2.0-flash rate",
                card.input_per_mtok
            );
        }
        // The preview id has a published rate of its own now; it used to borrow
        // the 3.x *Pro* rate as a deliberate 3x-high stand-in.
        assert_eq!(
            rate_card("gemini", "gemini-3-flash-preview")
                .unwrap()
                .input_per_mtok,
            Some(0.50)
        );
        // …and the lite tier is genuinely cheaper, so its longer prefix has to
        // win over `gemini-3.5-flash`.
        let lite = rate_card("gemini", "gemini-3.5-flash-lite").expect("lite must price");
        assert_eq!(lite.input_per_mtok, Some(0.30));
    }

    /// Task 1 · the normalized breakdown counts the reasoning inside `output`
    /// (Gemini reports the thoughts disjoint from the candidates). A tariff
    /// that prices the reasoning separately must still bill the very same
    /// amount as the legacy shape, where `output` held the visible tokens
    /// only.
    #[test]
    fn normalized_output_breakdown_costs_the_same_as_the_legacy_shape() {
        let legacy = TokenBreakdown {
            input: 1000,
            output: 120,
            cache_read: 0,
            cache_creation: 0,
            reasoning: 80,
            output_includes_reasoning: false,
        };
        let normalized = TokenBreakdown {
            input: 1000,
            output: 200,
            cache_read: 0,
            cache_creation: 0,
            reasoning: 80,
            output_includes_reasoning: true,
        };

        let legacy_cost = estimate("google", "gemini-3-flash", &legacy);
        let normalized_cost = estimate("google", "gemini-3-flash", &normalized);
        assert_eq!(legacy_cost.status, normalized_cost.status);
        assert!(
            (legacy_cost.usd - normalized_cost.usd).abs() < 1e-12,
            "normalizing the output counter must not change the price: \
             legacy {} vs normalized {}",
            legacy_cost.usd,
            normalized_cost.usd
        );

        // The visible part is billed at the output rate and the thoughts at the
        // reasoning rate, exactly once each.
        let rates = rate_card("google", "gemini-3-flash").expect("gemini-3-flash must price");
        let expected = (1000.0 / 1_000_000.0) * rates.input_per_mtok.unwrap()
            + (120.0 / 1_000_000.0) * rates.output_per_mtok.unwrap()
            + (80.0 / 1_000_000.0) * rates.reasoning_per_mtok.unwrap();
        assert!((normalized_cost.usd - expected).abs() < 1e-12);
    }

    /// A tariff without a separate reasoning rate must not touch the output
    /// counter at all: Anthropic and OpenAI fold their reasoning into the
    /// output count.
    #[test]
    fn a_tariff_without_a_reasoning_rate_bills_the_output_as_is() {
        let breakdown = TokenBreakdown {
            input: 1000,
            output: 120,
            cache_read: 0,
            cache_creation: 0,
            reasoning: 0,
            output_includes_reasoning: true,
        };
        let cost = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        let rates = rate_card("anthropic", "claude-sonnet-4-5").expect("must price");
        let expected = (1000.0 / 1_000_000.0) * rates.input_per_mtok.unwrap()
            + (120.0 / 1_000_000.0) * rates.output_per_mtok.unwrap();
        assert!((cost.usd - expected).abs() < 1e-12);
    }

    /// The three GPT-5.6 tiers share one capability row but not one rate card.
    #[test]
    fn gpt_5_6_tiers_price_separately() {
        let flagship = rate_card("openai", "gpt-5.6").expect("gpt-5.6");
        let terra = rate_card("openai", "gpt-5.6-terra").expect("terra");
        let luna = rate_card("openai", "gpt-5.6-luna").expect("luna");
        assert_eq!(flagship.input_per_mtok, Some(5.0));
        assert_eq!(terra.input_per_mtok, Some(2.0));
        assert_eq!(luna.input_per_mtok, Some(0.20));
        // `-sol` deliberately shares the flagship row.
        assert_eq!(
            rate_card("openai", "gpt-5.6-sol").unwrap().input_per_mtok,
            Some(5.0)
        );
    }

    #[test]
    fn minimax_pricing_reachable_after_vendor_wiring() {
        // The `minimax` preset previously priced as Unknown because
        // canonical_provider_id had no minimax branch. Now it resolves.
        let card = rate_card("minimax", "MiniMax-M2.5").expect("minimax rate card");
        assert_eq!(card.input_per_mtok, Some(0.30));
        assert_eq!(card.output_per_mtok, Some(1.20));
    }

    #[test]
    fn unknown_provider_returns_zero_usd_unknown_status() {
        let breakdown = TokenBreakdown::default();
        let est = estimate("nonexistent-provider", "nonexistent-model", &breakdown);
        assert_eq!(est.usd, 0.0);
        assert_eq!(est.status, CostStatus::Unknown);
        assert_eq!(est.provider, "nonexistent-provider");
        assert_eq!(est.model, "nonexistent-model");
    }

    #[test]
    fn unknown_model_under_known_provider_is_unknown() {
        let breakdown = TokenBreakdown {
            input: 100,
            output: 200,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-2-imaginary", &breakdown);
        assert_eq!(est.status, CostStatus::Unknown);
        assert_eq!(est.usd, 0.0);
    }

    #[test]
    fn cost_estimate_roundtrips_through_serde() {
        let est = CostEstimate {
            usd: 1.23,
            status: CostStatus::Complete,
            provider: "anthropic".into(),
            model: "claude-sonnet-4-6".into(),
            basis: Some(RateBasis::Direct),
        };
        let json = serde_json::to_string(&est).expect("serialize");
        let back: CostEstimate = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(est, back);

        // Estimates persisted before `basis` existed must still load — the
        // field is `#[serde(default)]` precisely so old run summaries do.
        let legacy = r#"{"usd":1.23,"status":"complete","provider":"anthropic","model":"m"}"#;
        let parsed: CostEstimate = serde_json::from_str(legacy).expect("legacy deserialize");
        assert_eq!(parsed.basis, None);
    }

    #[test]
    fn anthropic_sonnet_complete_estimate() {
        // 1M input is well past the 200K long-context threshold, so the tier
        // rates apply: 1M input @ $6 + 1M output @ $22.50 = $28.50.
        // (See `claude_sonnet_below_threshold_uses_base_rate` for base rates.)
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 28.5).abs() < 1e-6,
            "expected $28.50 (long-context tier), got ${}",
            est.usd
        );
    }

    #[test]
    fn anthropic_cache_components_billed_separately() {
        // 1M cache_read + 1M cache_creation = a 2M-token prompt, past the
        // 200K threshold → tier cache rates: 1M @ $0.60 + 1M @ $7.50 = $8.10.
        let breakdown = TokenBreakdown {
            cache_read: 1_000_000,
            cache_creation: 1_000_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 8.10).abs() < 1e-6,
            "expected $8.10 (long-context tier), got ${}",
            est.usd
        );
    }

    #[test]
    fn openai_o1_missing_cache_creation_is_partial_when_used() {
        // o1 has no cache_creation rate — a run with non-zero
        // cache_creation tokens drops to PartialMissingPrice.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            cache_creation: 100,
            ..Default::default()
        };
        let est = estimate("openai", "o1", &breakdown);
        assert_eq!(est.status, CostStatus::PartialMissingPrice);
        // Input still billed: 1M * $15 = $15.00
        assert!(
            (est.usd - 15.0).abs() < 1e-6,
            "expected $15.00, got ${}",
            est.usd
        );
    }

    #[test]
    fn openai_o1_missing_cache_creation_is_complete_when_unused() {
        // Same model, zero cache_creation usage — Complete since the
        // missing rate was not actually consulted.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        let est = estimate("openai", "o1", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
    }

    #[test]
    fn gemini_reasoning_tokens_billed_at_output_rate() {
        // 1M reasoning tokens @ $0.30 (gemini-2.0-flash) = $0.30
        let breakdown = TokenBreakdown {
            reasoning: 1_000_000,
            ..Default::default()
        };
        let est = estimate("google", "gemini-2.0-flash", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 0.30).abs() < 1e-6,
            "expected $0.30, got ${}",
            est.usd
        );
    }

    #[test]
    fn canonical_model_strips_provider_tag_and_date() {
        // 8-digit YYYYMMDD trailing stamp IS removed.
        assert_eq!(
            canonicalize_model("anthropic/claude-sonnet-4-6-20250520"),
            "claude-sonnet-4-6"
        );
        // 8-digit date stamp removed even without provider tag.
        assert_eq!(canonicalize_model("gpt-4o-20241120"), "gpt-4o");
        // A dash-separated date with non-8-digit tail is left intact —
        // we don't try to parse arbitrary date formats.
        assert_eq!(
            canonicalize_model("openai/gpt-4o-2024-11-20"),
            "gpt-4o-2024-11-20"
        );
    }

    #[test]
    fn provider_synonyms_resolve() {
        // Synonym handling — "claude" stand-in for anthropic etc.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        let claude = estimate("claude", "claude-sonnet-4-6", &breakdown);
        let anth = estimate("anthropic", "claude-sonnet-4-6", &breakdown);
        assert_eq!(claude.status, anth.status);
        assert!((claude.usd - anth.usd).abs() < 1e-9);
    }

    #[test]
    fn deepseek_chat_is_priced() {
        // deepseek-chat is now the v4-flash non-thinking alias:
        // 1M input @ $0.14 + 1M output @ $0.28 = $0.42.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let est = estimate("deepseek", "deepseek-chat", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 0.42).abs() < 1e-6,
            "expected $0.42, got ${}",
            est.usd
        );
    }

    #[test]
    fn deepseek_v4_pro_more_specific_prefix_wins() {
        // v4-pro ($0.435 in + $0.87 out = $1.305 for 1M each) is a more
        // specific prefix than the broad `deepseek` fallback
        // ($0.14 + $0.28 = $0.42).
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let pro = estimate("deepseek", "deepseek-v4-pro", &breakdown);
        assert!(
            (pro.usd - 1.305).abs() < 1e-6,
            "expected $1.305, got ${}",
            pro.usd
        );
        let broad = estimate("deepseek", "deepseek-chat", &breakdown);
        assert!(
            broad.usd < pro.usd,
            "broad fallback must be cheaper than v4-pro"
        );
    }

    #[test]
    fn xai_grok_priced_via_inferred_provider_synonym() {
        // Provider passed as "grok" resolves to the xai table entry.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        let est = estimate("grok", "grok-4", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 3.0).abs() < 1e-6,
            "expected $3.00, got ${}",
            est.usd
        );
    }

    #[test]
    fn new_models_do_not_inherit_legacy_prices() {
        use crate::providers::model_catalog::{ModelRecord, ModelSource};
        for (provider, id) in [
            ("moonshot", "kimi-k3.1-pro"),
            ("moonshot", "kimi-k3.1-pro-highspeed"),
            ("minimax", "MiniMax-M4"),
            ("minimax", "MiniMax-M4-Highspeed"),
            ("minimax", "MiniMax-M3.1-Flash"),
            ("zhipu", "GLM-5.4"),
            ("zhipu", "GLM-5.3"),
            ("zhipu", "GLM-5.3-Flash"),
        ] {
            let routed = format!("{provider}/{id}");
            for (vendor, model) in [(provider, id), ("openrouter", routed.as_str())] {
                assert!(rate_card(vendor, model).is_none(), "{vendor}/{model}");
                let record =
                    ModelRecord::resolve(vendor, model, None, ModelSource::PresetDefault, None);
                assert!(record.cost.is_none(), "{vendor}/{model}");
            }
        }
        for (vendor, id, input, output) in [
            ("moonshot", "kimi-k3", 3.0, 15.0),
            ("minimax", "MiniMax-M3", 0.30, 1.20),
            ("zhipu", "GLM-5.2", 1.40, 4.40),
        ] {
            let card = rate_card(vendor, id).unwrap();
            assert_eq!(
                (card.input_per_mtok, card.output_per_mtok),
                (Some(input), Some(output)),
                "{id}"
            );
        }
    }

    #[test]
    fn rate_card_returns_per_mtok_summary() {
        let card = rate_card("anthropic", "claude-sonnet-4-6").expect("priced");
        assert_eq!(card.input_per_mtok, Some(3.0));
        assert_eq!(card.output_per_mtok, Some(15.0));
        assert_eq!(card.cache_read_per_mtok, Some(0.30));
        // Anthropic bills cache-creation; reasoning is folded into output.
        assert_eq!(card.cache_creation_per_mtok, Some(3.75));
        assert_eq!(card.reasoning_per_mtok, None);
    }

    #[test]
    fn rate_card_surfaces_separately_billed_reasoning() {
        // Gemini bills reasoning tokens at their own rate; the picker now sees
        // it rather than silently dropping the component.
        let card = rate_card("google", "gemini-2.0-flash").expect("priced");
        assert_eq!(card.reasoning_per_mtok, Some(0.30));
        // Gemini has no prompt-cache write surcharge in the table.
        assert_eq!(card.cache_creation_per_mtok, None);
    }

    #[test]
    fn rate_card_unknown_model_is_none() {
        assert!(rate_card("anthropic", "claude-imaginary-99").is_none());
        assert!(rate_card("nonexistent", "whatever").is_none());
    }

    #[test]
    fn gemini_pro_below_threshold_uses_base_rate() {
        // 100K input < 200K tier threshold → base $1.25.
        let breakdown = TokenBreakdown {
            input: 100_000,
            ..Default::default()
        };
        let est = estimate("google", "gemini-2.5-pro", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        // 100K * $1.25/M = $0.125
        assert!(
            (est.usd - 0.125).abs() < 1e-6,
            "expected $0.125 (base), got ${}",
            est.usd
        );
    }

    #[test]
    fn gemini_pro_above_threshold_uses_tier_rate() {
        // 250K input >= 200K threshold → tier input $2.50, output $15.
        let breakdown = TokenBreakdown {
            input: 250_000,
            output: 1_000_000,
            ..Default::default()
        };
        let est = estimate("google", "gemini-2.5-pro", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        // 250K * $2.50/M + 1M * $15/M = 0.625 + 15.0 = 15.625
        assert!(
            (est.usd - 15.625).abs() < 1e-6,
            "expected $15.625 (tier), got ${}",
            est.usd
        );
    }

    #[test]
    fn gemini_pro_reasoning_follows_tier() {
        // Above threshold, reasoning tokens bill at the tier rate ($15), not
        // the base ($10).
        let breakdown = TokenBreakdown {
            input: 300_000,
            reasoning: 1_000_000,
            ..Default::default()
        };
        let est = estimate("google", "gemini-2.5-pro", &breakdown);
        // 300K * $2.50/M + 1M * $15/M = 0.75 + 15.0 = 15.75
        assert!(
            (est.usd - 15.75).abs() < 1e-6,
            "expected $15.75 (tier reasoning), got ${}",
            est.usd
        );
    }

    /// The vehicle is Sonnet **4.5**, not 4.6: Anthropic prices 4.6 and later
    /// flat across the full 1M window, so 4.6 would exercise nothing here. The
    /// 4.x 1M beta is the generation this tier describes.
    #[test]
    fn claude_sonnet_long_context_tier_doubles_input() {
        // 200K input (exactly at threshold) + 1M output → tier rates:
        // input $6, output $22.50.
        let breakdown = TokenBreakdown {
            input: 200_000,
            output: 1_000_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        // 200K * $6/M + 1M * $22.50/M = 1.2 + 22.5 = 23.7
        assert!(
            (est.usd - 23.7).abs() < 1e-6,
            "expected $23.70 (long-context tier), got ${}",
            est.usd
        );
    }

    #[test]
    fn claude_sonnet_cached_prompt_counts_toward_threshold() {
        // Prompt size = input + cache_read + cache_creation. A prompt that is
        // 50K fresh + 160K cached (210K total) crosses the 200K threshold even
        // though `input` alone is below it.
        let breakdown = TokenBreakdown {
            input: 50_000,
            cache_read: 160_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        // input 50K * $6/M + cache_read 160K * $0.60/M = 0.3 + 0.096 = 0.396
        assert!(
            (est.usd - 0.396).abs() < 1e-6,
            "expected $0.396 (tier via cached prompt), got ${}",
            est.usd
        );
    }

    #[test]
    fn claude_sonnet_below_threshold_uses_base_rate() {
        // Below the 200K threshold the long-context tier must not perturb the
        // estimate — base rates ($3 input / $15 output) apply.
        let breakdown = TokenBreakdown {
            input: 100_000,
            output: 100_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-sonnet-4-5", &breakdown);
        // 100K * $3/M + 100K * $15/M = 0.3 + 1.5 = 1.8
        assert!(
            (est.usd - 1.8).abs() < 1e-6,
            "expected $1.80 (base), got ${}",
            est.usd
        );
    }

    #[test]
    fn flat_priced_model_ignores_tier_table() {
        // Opus has no tier entry — a huge prompt still uses flat rates.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let est = estimate("anthropic", "claude-opus-4-1", &breakdown);
        assert_eq!(est.status, CostStatus::Complete);
        // 1M * $15/M + 1M * $75/M = 90.0 (flat opus rates, unchanged)
        assert!(
            (est.usd - 90.0).abs() < 1e-6,
            "expected $90.00 (flat opus), got ${}",
            est.usd
        );
    }

    #[test]
    fn current_generation_anthropic_priced() {
        // Fable 5: 1M in @ $10 + 1M out @ $50 = $60.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let fable = estimate("anthropic", "claude-fable-5", &breakdown);
        assert_eq!(fable.status, CostStatus::Complete);
        assert!(
            (fable.usd - 60.0).abs() < 1e-6,
            "expected $60.00, got ${}",
            fable.usd
        );

        // Opus 4.8 dropped to $5/$25; the 4.0/4.1-era fallback stays $15/$75
        // (covered by flat_priced_model_ignores_tier_table).
        let opus48 = estimate("anthropic", "claude-opus-4-8", &breakdown);
        assert!(
            (opus48.usd - 30.0).abs() < 1e-6,
            "expected $30.00, got ${}",
            opus48.usd
        );

        let haiku = rate_card("anthropic", "claude-haiku-4-5-20251001").expect("priced");
        assert_eq!(haiku.input_per_mtok, Some(1.0));
        assert_eq!(haiku.output_per_mtok, Some(5.0));
        assert_eq!(haiku.cache_read_per_mtok, Some(0.10));
    }

    #[test]
    fn gpt5_family_and_o_series_priced() {
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        // gpt-5.5: 1M input crosses the >272K tier → $10 + $45 = $55.
        let gpt55 = estimate("openai", "gpt-5.5", &breakdown);
        assert_eq!(gpt55.status, CostStatus::Complete);
        assert!(
            (gpt55.usd - 55.0).abs() < 1e-6,
            "expected $55.00, got ${}",
            gpt55.usd
        );

        // Specific dotted prefixes win over the broad gpt-5 fallback.
        let nano = rate_card("openai", "gpt-5.4-nano").expect("priced");
        assert_eq!(nano.input_per_mtok, Some(0.20));
        let broad = rate_card("openai", "gpt-5-experimental").expect("priced via fallback");
        assert_eq!(broad.input_per_mtok, Some(1.25));

        // o3 base was previously Unknown; o3-mini keeps its own rate.
        let o3 = estimate(
            "openai",
            "o3",
            &TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
        );
        assert_eq!(o3.status, CostStatus::Complete);
        assert!(
            (o3.usd - 2.0).abs() < 1e-6,
            "expected $2.00, got ${}",
            o3.usd
        );
        assert_eq!(
            rate_card("openai", "o3-mini").unwrap().input_per_mtok,
            Some(1.10)
        );
        assert_eq!(
            rate_card("openai", "o4-mini").unwrap().cache_read_per_mtok,
            Some(0.275)
        );
    }

    #[test]
    fn zai_and_qwen_providers_priced() {
        // Zhipu aliases resolve through canonical_provider_id ("zhipu"/"zai"
        // /"glm") — previously these all returned Unknown.
        let breakdown = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        let glm51 = estimate("zhipu", "glm-5.1", &breakdown);
        assert_eq!(glm51.status, CostStatus::Complete);
        assert!(
            (glm51.usd - 1.40).abs() < 1e-6,
            "expected $1.40, got ${}",
            glm51.usd
        );
        // GLM-4.x falls back to the family rate.
        let glm46 = estimate(
            "zai",
            "glm-4.6",
            &TokenBreakdown {
                output: 1_000_000,
                ..Default::default()
            },
        );
        assert!(
            (glm46.usd - 2.20).abs() < 1e-6,
            "expected $2.20, got ${}",
            glm46.usd
        );

        // DashScope provider alias resolves to the qwen table.
        let qwen = estimate("dashscope", "qwen3-max", &breakdown);
        assert_eq!(qwen.status, CostStatus::Complete);
        assert!(
            (qwen.usd - 0.359).abs() < 1e-6,
            "expected $0.359, got ${}",
            qwen.usd
        );
    }

    #[test]
    fn grok4x_deepseek_v4_kimi_k2_priced() {
        let input_1m = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        // grok-4.3 has the new cheap rate; legacy grok-4 keeps $3 via the
        // broad fallback (covered by the synonym test above). 100K input
        // stays below the >200K long-context tier.
        let grok43 = estimate(
            "xai",
            "grok-4.3",
            &TokenBreakdown {
                input: 100_000,
                ..Default::default()
            },
        );
        assert!(
            (grok43.usd - 0.125).abs() < 1e-6,
            "expected $0.125, got ${}",
            grok43.usd
        );
        assert_eq!(
            rate_card("xai", "grok-4-fast").unwrap().input_per_mtok,
            Some(0.20)
        );

        // deepseek-v4-flash: $0.14 + $0.28 = $0.42.
        let ds = estimate(
            "deepseek",
            "deepseek-v4-flash",
            &TokenBreakdown {
                input: 1_000_000,
                output: 1_000_000,
                ..Default::default()
            },
        );
        assert_eq!(ds.status, CostStatus::Complete);
        assert!(
            (ds.usd - 0.42).abs() < 1e-6,
            "expected $0.42, got ${}",
            ds.usd
        );

        let k26 = estimate("moonshot", "kimi-k2.6", &input_1m);
        assert!(
            (k26.usd - 0.95).abs() < 1e-6,
            "expected $0.95, got ${}",
            k26.usd
        );
    }

    /// `kimi-k3` starts with `kimi`, so without its own row it silently
    /// inherited the $0.60/$2.50 family fallback — a 5x under-report on the
    /// flagship. The row must also not be shadowed by the K2.x rows above it.
    #[test]
    fn kimi_k3_priced_at_its_own_rate_not_the_family_fallback() {
        let card = rate_card("moonshot", "kimi-k3").expect("kimi-k3 priced");
        assert_eq!(card.input_per_mtok, Some(3.0));
        assert_eq!(card.output_per_mtok, Some(15.0));
        assert_eq!(card.cache_read_per_mtok, Some(0.30));

        // The K2 rows must not be dragged in by, nor drag in, the K3 prefix.
        assert_eq!(
            rate_card("moonshot", "kimi-k2.7-code")
                .unwrap()
                .input_per_mtok,
            Some(0.95)
        );

        let io_1m = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        let k3 = estimate("moonshot", "kimi-k3", &io_1m);
        assert_eq!(k3.status, CostStatus::Complete);
        assert!(
            (k3.usd - 18.0).abs() < 1e-6,
            "expected $18.00, got ${}",
            k3.usd
        );
    }

    /// The Kimi Code subscription ids bill plan quota, not tokens. Reporting
    /// an invented per-token figure would be worse than saying "unknown", so
    /// every id that endpoint serves must stay unpriced.
    ///
    /// The `kimi-`prefixed three are the ones this gets silently wrong: they
    /// were quoted at the open platform's $0.60/$2.50 family rate, which is
    /// not a number anyone on this endpoint is billed. Asserted through both
    /// lookup passes — the vendor-inferred pass reaches the same table from the
    /// *model* id, so guarding only the provider-keyed pass guards nothing.
    #[test]
    fn kimi_code_subscription_ids_stay_unpriced() {
        let io = TokenBreakdown {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        for model in [
            "k3",
            "k3-256k",
            "kimi-for-coding",
            "kimi-for-coding-highspeed",
            "kimi-code",
            "k2p5",
        ] {
            assert!(
                rate_card("kimi-for-coding", model).is_none(),
                "{model} carries a per-token rate on a quota-billed endpoint"
            );
            assert!(
                rate_card("some-relay", model).is_none(),
                "{model} re-priced through the vendor-inferred pass"
            );
            assert_eq!(
                estimate("kimi-for-coding", model, &io).status,
                CostStatus::Unknown,
                "{model} should report Unknown, not a fabricated figure"
            );
        }

        // Exact match, not a prefix: the open platform meters tokens and its
        // ids must keep their rates, including the family fallback row.
        assert!(rate_card("moonshot", "kimi-k3").is_some());
        assert!(rate_card("moonshot", "kimi-k2.6").is_some());
        assert!(rate_card("moonshot", "kimi-latest").is_some());
    }

    /// The list above is consulted **after** [`canonicalize_model`], so an entry
    /// written in the vendor's wire spelling is a row that can never match.
    ///
    /// `k2p5` was exactly that. The same id is matched literally two modules
    /// away (`reasoning_effort::is_other_moonshot`), because that module
    /// normalises differently — lowercase and a date suffix, no separator fold.
    /// Copying the id across that boundary is what produced a dead row, and
    /// nothing downstream could report it: `kimi_code_subscription_ids_stay_unpriced`
    /// stays green because `k2.5` happens to match no price prefix either, so
    /// the outcome is right for the wrong reason and would stay right until the
    /// day a `k2` row lands in the Moonshot section.
    ///
    /// Stating the invariant on the list itself is what closes the class: any
    /// future entry whose canonical form differs — a Fireworks `p` separator, a
    /// vendor tag, an `:tag`, a trailing date stamp — fails here by name.
    #[test]
    fn quota_billed_ids_are_stated_in_lookup_form() {
        for id in QUOTA_BILLED_MODELS {
            assert_eq!(
                &canonicalize_model(id),
                id,
                "QUOTA_BILLED_MODELS entry {id:?} is not its own canonical form, \
                 so `lookup_rates` can never match it. Write the canonical id \
                 here and keep the wire spelling in a comment."
            );
        }
    }

    #[test]
    fn doubao_priced_after_vendor_wiring() {
        // Doubao previously reported CostStatus::Unknown (no canonical_provider_id
        // branch + no price table entry). Now both provider name and aliases
        // resolve to the doubao rate card.
        let input_1m = TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        for provider in ["doubao", "volcengine", "ark"] {
            let est = estimate(provider, "doubao-seed-1-8-251228", &input_1m);
            assert_eq!(
                est.status,
                CostStatus::Complete,
                "provider {provider} should price the doubao Seed default"
            );
            assert!(est.usd > 0.0);
        }
    }

    #[test]
    fn minimax_m3_default_is_priced() {
        // With the default advanced to M3, its canonical id must hit a rate row
        // (previously only minimax-m2 existed -> M3 would be Unknown). 100K
        // input stays below the >512K long-context tier.
        let input_100k = TokenBreakdown {
            input: 100_000,
            ..Default::default()
        };
        let est = estimate("minimax", "MiniMax-M3", &input_100k);
        assert_eq!(est.status, CostStatus::Complete);
        assert!(
            (est.usd - 0.03).abs() < 1e-6,
            "expected $0.03, got ${}",
            est.usd
        );
        // …and a 1M prompt crosses the >512K tier (2x).
        let est_long = estimate(
            "minimax",
            "MiniMax-M3",
            &TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
        );
        assert!(
            (est_long.usd - 0.60).abs() < 1e-6,
            "expected $0.60 above the 512K tier, got ${}",
            est_long.usd
        );
        // The `-highspeed` SKU is a separate row at 2x, and it must win the
        // prefix race against `minimax-m2`.
        let hs = estimate(
            "minimax",
            "MiniMax-M2.7-highspeed",
            &TokenBreakdown {
                input: 1_000_000,
                ..Default::default()
            },
        );
        assert!(
            (hs.usd - 0.60).abs() < 1e-6,
            "expected $0.60 for the highspeed SKU, got ${}",
            hs.usd
        );
    }

    /// 2026-08-15 round (vs models.dev): the GPT-5.4/5.5/5.6 >272K tiers must
    /// reach exactly the models they describe — the broad `gpt-5.4` tier must
    /// not double-bill mini/nano (negative rows), and the pro SKUs must not
    /// fall through to their base rows.
    #[test]
    fn openai_long_context_tiers_hit_their_own_rows() {
        // Negative rows: present, deliberately empty.
        for model in ["gpt-5.4-mini", "gpt-5.4-nano"] {
            assert_eq!(
                lookup_tiers("openai", model).as_deref().map(<[_]>::len),
                Some(0),
                "{model}: must be explicitly flat, not reached by the gpt-5.4 tier"
            );
        }
        // Pro SKUs get their own 60/270 step-up, not the base 5.4/5.5 tier.
        for model in ["gpt-5.4-pro", "gpt-5.5-pro"] {
            let tiers = lookup_tiers("openai", model).unwrap();
            assert_eq!(tiers[0].input_per_mtok, Some(60.0), "{model}");
        }
        // The flagship tier doubles input at >272K.
        let tiers = lookup_tiers("openai", "gpt-5.6-sol").unwrap();
        assert_eq!(tiers[0].min_input_tokens, 272_000);
        assert_eq!(tiers[0].input_per_mtok, Some(10.0));
    }

    /// 2026-08-15 round (vs models.dev): Perplexity's first price rows. Bare
    /// `sonar` is a prefix of every sibling, so the specific rows must win
    /// the race — `sonar-pro` at $3/$15, not $1/$1.
    #[test]
    fn perplexity_sonar_family_prices_specific_first() {
        let pro = rate_card("perplexity", "sonar-pro").expect("sonar-pro priced");
        assert_eq!(pro.input_per_mtok, Some(3.0));
        assert_eq!(pro.basis, RateBasis::Direct);
        let reasoning = rate_card("perplexity", "sonar-reasoning-pro").expect("priced");
        assert_eq!(reasoning.input_per_mtok, Some(2.0));
        let base = rate_card("perplexity", "sonar").expect("sonar priced");
        assert_eq!(base.input_per_mtok, Some(1.0));
    }

    /// 2026-08-15 round (vs models.dev): the `mistral` preset's default and
    /// advertised fallback rungs carried the 2411-era / broad family rates —
    /// 4x high for the default, 7.5x low for medium.
    #[test]
    fn mistral_latest_aliases_price_at_current_rates() {
        let large = rate_card("mistral", "mistral-large-latest").expect("priced");
        assert_eq!(large.input_per_mtok, Some(0.50));
        assert_eq!(large.output_per_mtok, Some(1.50));
        let medium = rate_card("mistral", "mistral-medium-latest").expect("priced");
        assert_eq!(medium.input_per_mtok, Some(1.50));
        // The 2411-era snapshots keep the legacy rate via the family row.
        let legacy = rate_card("mistral", "mistral-large-2411").expect("priced");
        assert_eq!(legacy.input_per_mtok, Some(2.0));
    }

    /// End-of-pipe check for the 2026-09 round (vs pi.dev/models 2026-09
    /// snapshot). Each assertion guards a single (provider, model) pair that
    /// previously priced at the wrong row's rate (broad fallback, family
    /// fallback, or `Unknown`).
    #[test]
    fn pi_dev_2026_09_rate_rows_resolve() {
        // OpenAI codex-mini-latest: previously fell through to `gpt-5`'s
        // $1.25/$10 (2.5x output).
        let codex = rate_card("openai", "codex-mini-latest").expect("priced");
        assert_eq!(codex.input_per_mtok, Some(1.0));
        assert_eq!(codex.output_per_mtok, Some(4.0));

        // Mistral reasoning / coding tiers — new rows added ahead of the
        // broad `mistral` fallback.
        assert!(rate_card("mistral", "magistral-small").is_some());
        assert!(rate_card("mistral", "magistral").is_some());
        assert!(rate_card("mistral", "devstral").is_some());
        assert!(rate_card("mistral", "codestral").is_some());
        assert!(rate_card("mistral", "ministral").is_some());
        assert!(rate_card("mistral", "pixtral").is_some());
        assert!(rate_card("mistral", "open-mixtral-8x22b").is_some());
        assert!(rate_card("mistral", "open-mixtral-8x7b").is_some());
        assert!(rate_card("mistral", "open-mistral-7b").is_some());

        // xAI 2026-09 round: Grok 2 / 2-vision / 3 / 3-mini / Code Fast 1
        // each resolve their own row. Grok 3 mini in particular must NOT be
        // shadowed by the broader Grok 3 row that follows it.
        assert!(rate_card("xai", "grok-2").is_some());
        assert!(rate_card("xai", "grok-2-vision").is_some());
        assert!(rate_card("xai", "grok-3").is_some());
        assert!(rate_card("xai", "grok-3-mini").is_some());
        let mini = rate_card("xai", "grok-3-mini").expect("mini priced");
        assert_eq!(mini.input_per_mtok, Some(0.30));
        assert_eq!(mini.output_per_mtok, Some(0.50));
        let code = rate_card("xai", "grok-code-fast-1").expect("code priced");
        assert_eq!(code.input_per_mtok, Some(0.20));

        // ZAI GLM 4.x — distinct from the existing GLM-5.x family.
        assert!(rate_card("zai", "glm-4.7").is_some());
        assert!(rate_card("zai", "glm-4.7-flash").is_some());
        assert!(rate_card("zai", "glm-4.6").is_some());
        assert!(rate_card("zai", "glm-4.6v").is_some());
        assert!(rate_card("zai", "glm-4.5").is_some());
        assert!(rate_card("zai", "glm-4.5v").is_some());

        // MiniMax M2.x specific rows.
        assert!(rate_card("minimax", "MiniMax-M2.1").is_some());
        assert!(rate_card("minimax", "MiniMax-M2.5").is_some());
        assert!(rate_card("minimax", "MiniMax-M2.5-highspeed").is_some());

        // Qwen QwQ reasoning tier — reasoning-on row ahead of the broad
        // `qwen` (reasoning-off).
        assert!(rate_card("qwen", "qwen-qwq-32b").is_some());
        let qwq = rate_card("qwen", "qwen-qwq-32b").expect("qwq priced");
        assert_eq!(qwq.input_per_mtok, Some(0.30));
    }

    #[test]
    fn lookup_tiers_only_matches_tiered_models() {
        assert!(lookup_tiers("google", "gemini-2.5-pro").is_some()); // 4.6 resolves to the *negative* row — present, deliberately empty —
                                                                     // so the broad `claude-sonnet-4` beta row can never reach it.
        assert_eq!(
            lookup_tiers("anthropic", "claude-sonnet-4-6")
                .as_deref()
                .map(<[_]>::len),
            Some(0)
        );
        assert!(!lookup_tiers("anthropic", "claude-sonnet-4-5")
            .unwrap()
            .is_empty());
        // Flat-priced families resolve to no tier.
        assert!(lookup_tiers("anthropic", "claude-opus-4-1").is_none());
        assert!(lookup_tiers("openai", "gpt-4o").is_none());
        // Empty provider key never matches.
        assert!(lookup_tiers("", "gemini-2.5-pro").is_none());
    }
}
