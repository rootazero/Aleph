//! Cross-table drift guards.
//!
//! Aleph's model reference data lives in four tables that nobody forces to
//! agree: `presets::PROFILES` (which model each provider ships as its
//! default), `capabilities::CAPABILITY_TABLE` (window / max-output),
//! `pricing::PRICE_TABLE` (rates) and `lifecycle::LIFECYCLE_TABLE` (retired
//! ids). They have drifted repeatedly, and every time the fix was a manual
//! "refresh round" that noticed the drift by reading all four side by side.
//!
//! These tests do that reading. They are the actual deliverable of this round:
//! the data will drift again, and next time the build says so.
//!
//! Each guard carries an explicit escape hatch rather than a blanket
//! `#[ignore]`, because the hatch is itself useful documentation — the
//! `UNCATALOGUED_FAMILIES` list below *is* the answer to "which providers
//! won't show a context window in the picker, and why".

use super::capabilities::capabilities_for;
use super::lifecycle::lifecycle_for;
use crate::pricing::rate_card;
use crate::providers::presets::{
    append_catalog_models, get_preset, model_ladder, ProviderPreset, PRESETS,
};

#[test]
fn domestic_presets_keep_current_ladders_and_aux_models() {
    let moonshot = &[
        "kimi-k3.1-pro",
        "kimi-k3.1-pro-highspeed",
        "kimi-k3",
        "kimi-k2.7-code",
        "kimi-k2.6",
        "kimi-latest",
        "moonshot-v1-128k",
        "moonshot-v1-32k",
        "moonshot-v1-8k",
    ][..];
    let minimax = &[
        "MiniMax-M4",
        "MiniMax-M4-Highspeed",
        "MiniMax-M3.1-Flash",
        "MiniMax-M3",
        "MiniMax-M2.7",
        "MiniMax-M2.7-highspeed",
    ][..];
    for (name, aux, ladder) in [
        (
            "deepseek",
            "deepseek-flash",
            &["deepseek-flash", "deepseek-v4-pro"][..],
        ),
        ("moonshot", "kimi-k2.6", moonshot),
        ("moonshot-openai", "kimi-k2.6", moonshot),
        ("moonshot-cn", "kimi-k2.6", moonshot),
        ("minimax", "MiniMax-M3.1-Flash", minimax),
        ("minimax-openai", "MiniMax-M3.1-Flash", minimax),
        (
            "zhipu",
            "GLM-5.3-Flash",
            &["GLM-5.4", "GLM-5.3-Flash", "GLM-5.2", "GLM-4.7"],
        ),
        (
            "zai",
            "glm-5.3-flash",
            &["glm-5.4", "glm-5.3-flash", "glm-5.2", "glm-4.7"],
        ),
    ] {
        let preset = get_preset(name).unwrap();
        assert_eq!(preset.default_model, ladder[0], "{name}");
        assert_eq!(preset.default_aux_model, Some(aux), "{name}");
        assert_eq!(preset.fallback_models, ladder, "{name}");
    }
}

#[test]
fn domestic_models_have_verified_limits_and_modalities() {
    for (id, context, output) in [
        ("kimi-k3.1-pro", 1_048_576, 1_048_576),
        ("kimi-k3.1-pro-highspeed", 1_048_576, 1_048_576),
        ("MiniMax-M4", 1_000_000, 256_000),
        ("MiniMax-M4-Highspeed", 1_000_000, 256_000),
        ("MiniMax-M3.1-Flash", 1_000_000, 512_000),
        ("GLM-5.4", 1_000_000, 128_000),
        ("GLM-5.3", 1_000_000, 128_000),
        ("GLM-5.3-Flash", 1_000_000, 128_000),
    ] {
        let caps = capabilities_for(id).unwrap();
        assert_eq!(
            (caps.context_window, caps.max_output_tokens),
            (context, output),
            "{id}"
        );
        assert!(
            caps.supports_vision && caps.supports_tools && caps.supports_reasoning,
            "{id}"
        );
    }
}

#[test]
fn verified_direct_records_are_selectable_and_transport_scoped() {
    use super::{ModelLifecycle, ModelSource};

    for (provider, protocol, endpoint, reference) in [
        (
            "claude",
            "anthropic",
            "https://api.anthropic.com",
            &[
                ("claude-opus-5-5", 1_000_000, 128_000, Some(4.0)),
                ("claude-sonnet-5-5", 1_000_000, 128_000, Some(2.0)),
                ("claude-haiku-5-5", 1_000_000, 128_000, None),
            ][..],
        ),
        (
            "deepseek",
            "openai",
            "https://api.deepseek.com",
            &[("deepseek-flash", 1_048_576, 393_216, None)][..],
        ),
    ] {
        let mut roster = Vec::new();
        append_catalog_models(&mut roster, provider, Some(endpoint), Some(protocol));
        assert_eq!(roster.len(), reference.len());
        for (row, &(id, context, output, input_price)) in roster.iter().zip(reference) {
            assert_eq!(row.id, id);
            assert_eq!(row.source, ModelSource::PresetCatalog);
            assert_eq!(row.lifecycle, ModelLifecycle::ACTIVE);
            let capabilities = row.capabilities.as_ref().unwrap();
            assert_eq!(
                (capabilities.context_window, capabilities.max_output_tokens),
                (context, output)
            );
            assert!(
                capabilities.supports_tools
                    && capabilities.supports_vision
                    && capabilities.supports_reasoning
            );
            let settlement = crate::pricing::ResolvedTariff::resolve(
                provider,
                id,
                Some(endpoint),
                Some(protocol),
                None,
            );
            assert_eq!(
                row.cost.as_ref().and_then(|cost| cost.input_per_mtok),
                input_price
            );
            assert_eq!(settlement.map(|tariff| tariff.base), row.cost);
        }
        let preset = get_preset(provider).unwrap();
        assert_eq!(
            model_ladder(
                provider,
                vec![preset.default_model.to_owned()],
                Some(endpoint)
            ),
            preset.fallback_models
        );
        roster.clear();
        append_catalog_models(
            &mut roster,
            provider,
            Some("https://relay.example"),
            Some(protocol),
        );
        append_catalog_models(&mut roster, provider, Some(endpoint), Some("ollama"));
        assert!(roster.is_empty());
    }
}

/// Providers whose model families Aleph carries no verified capability data
/// for. They fall back to `CONSERVATIVE_CONTEXT_WINDOW`, which is a real (if
/// pessimistic) answer — the alternative is inventing window sizes.
///
/// Entries are keyed by preset id. Removing one is an improvement; adding one
/// should come with a note on why the figure could not be confirmed.
///
/// Entries below are grouped by the reason no figure can be confirmed:
///   * `relay` (lmstudio, t8star, anyscale, replicate, lepton) — BYO model,
///     window is whatever the deployment loaded.
///   * `uncatalogued-vendor` (baichuan, hunyuan, spark, inflection) — vendor
///     window has not been published in English docs / not been confirmable
///     from the operator's locale.
///   * `self-hosted` (nous) — window depends on the deployment.
const UNCATALOGUED_FAMILIES: &[(&str, &str)] = &[
    ("baichuan", "Baichuan4 window not published in English docs"),
    (
        "hunyuan",
        "hunyuan-pro window varies by Tencent Cloud region",
    ),
    ("spark", "iFlytek 4.0Ultra window not published"),
    ("inflection", "inflection_3_pi window not published"),
    (
        "nous",
        "Hermes-3 is self-hosted; window depends on the deployment",
    ),
    (
        "lmstudio",
        "`local-model` is a placeholder for whatever is loaded",
    ),
    ("t8star", "relay preset: model chosen per deployment"),
    ("anyscale", "relay preset: model chosen per deployment"),
    ("replicate", "model chosen per deployment"),
    ("lepton", "relay preset: model chosen per deployment"),
];

/// Model ids that only exist on one vendor-specific endpoint and whose window
/// the vendor never published. They are kept in their preset's fallback chain
/// because the endpoint accepts them; they are exempt from the capability
/// guard because there is nothing verifiable to record.
///
/// Price is **not** exempted here. A quota-billed endpoint is a property of the
/// endpoint, not of one id, so it is stated once in
/// `pricing::QUOTA_BILLED_MODELS`; `advertised_models_of_priced_vendors_have_rates`
/// then skips such a preset on its own, because no model in it prices. Keeping
/// per-id price exemptions as well would mean a rate wrongly added to Kimi Code
/// later passes silently instead of tripping that guard.
const ENDPOINT_LOCAL_ALIASES: &[(&str, &str)] = &[(
    "k2p5",
    "kimi-for-coding subscription endpoint alias; no published window to record",
)];

fn is_uncatalogued(preset_id: &str) -> bool {
    UNCATALOGUED_FAMILIES.iter().any(|(id, _)| *id == preset_id)
}

fn is_endpoint_local(model: &str) -> bool {
    ENDPOINT_LOCAL_ALIASES
        .iter()
        .any(|(id, _)| model.eq_ignore_ascii_case(id))
}

/// Every model id a preset can put on the wire without the operator naming it.
fn advertised_models(preset: &ProviderPreset) -> Vec<&'static str> {
    let mut out = vec![preset.default_model];
    out.extend(preset.fallback_models.iter().copied());
    if let Some(aux) = preset.default_aux_model {
        out.push(aux);
    }
    out.retain(|m| !m.is_empty());
    out.sort_unstable();
    out.dedup();
    out
}

/// A preset with no `default_model` is not a preset — `list_models` skips the
/// empty id, the catalog RPC renders a blank cell, and selecting the provider
/// sends `model: ""` to the vendor.
#[test]
fn every_preset_declares_a_default_model() {
    let empty: Vec<&str> = PRESETS
        .iter()
        .filter(|(_, p)| p.default_model.is_empty() && !p.requires_explicit_model)
        .map(|(name, _)| *name)
        .collect();
    assert!(
        empty.is_empty(),
        "presets with no default_model and no `requires_explicit_model()` \
         (unusable out of the box, and nothing says so): {empty:?}"
    );
}

/// The inverse: `requires_explicit_model()` is a statement about a relay with
/// no fixed roster. A preset that both declares a default *and* claims to need
/// one is contradicting itself, and the surfaces would show both.
#[test]
fn byo_model_presets_do_not_also_ship_a_default() {
    let contradictory: Vec<&str> = PRESETS
        .iter()
        .filter(|(_, p)| p.requires_explicit_model && !p.default_model.is_empty())
        .map(|(name, _)| *name)
        .collect();
    assert!(
        contradictory.is_empty(),
        "presets claiming requires_explicit_model while shipping a default: {contradictory:?}"
    );
}

/// The default must be a model the vendor still serves. This is the guard that
/// would have caught `deepseek-chat` on the day it was retired instead of
/// after someone noticed.
#[test]
fn no_preset_defaults_to_a_retired_model() {
    let mut stale = Vec::new();
    for (name, preset) in PRESETS.iter() {
        let life = lifecycle_for(Some(name), preset.default_model);
        if life.is_deprecated() {
            stale.push(format!(
                "{name} defaults to {} (retired; successor {:?})",
                preset.default_model, life.successor
            ));
        }
    }
    assert!(
        stale.is_empty(),
        "presets defaulting to retired models: {stale:#?}"
    );
}

/// A fallback chain is also the picker roster and the failover walk order, so
/// a repeated id is a wasted retry and a duplicated menu line.
///
/// This is the shape a bad merge leaves behind: two revisions of the same
/// chain concatenated rather than reconciled. That is exactly how the three
/// Moonshot presets came to list `kimi-k3` and `kimi-k2.7-code` twice each and
/// to resurrect the retired `kimi-k2.5` between them — `git` reported no
/// conflict, because appending to a list is a clean textual merge.
#[test]
fn no_preset_repeats_a_fallback_model() {
    let mut dupes = Vec::new();
    for (name, preset) in PRESETS.iter() {
        let mut seen = std::collections::HashSet::new();
        for model in preset.fallback_models {
            if !seen.insert(*model) {
                dupes.push(format!("{name} → {model}"));
            }
        }
    }
    assert!(
        dupes.is_empty(),
        "duplicate entries in fallback chains: {dupes:#?}"
    );
}

/// A preset's curated fallback chain exists to be tried when the default
/// fails; a retired id in it just burns a retry.
#[test]
fn no_preset_lists_a_retired_fallback() {
    let mut stale = Vec::new();
    for (name, preset) in PRESETS.iter() {
        for model in preset.fallback_models {
            if lifecycle_for(Some(name), model).is_deprecated() {
                stale.push(format!("{name} → {model}"));
            }
        }
    }
    assert!(
        stale.is_empty(),
        "retired models in fallback chains: {stale:#?}"
    );
}

/// The aux model was the one advertised slot no guard covered. It is what
/// summarisation and classification run on — a retired id there fails in the
/// background, on a code path nobody is watching, which is precisely the shape
/// of failure this file exists to convert into a build error.
#[test]
fn no_preset_points_its_aux_model_at_a_retired_id() {
    let mut stale = Vec::new();
    for (name, preset) in PRESETS.iter() {
        let Some(aux) = preset.default_aux_model else {
            continue;
        };
        let life = lifecycle_for(Some(name), aux);
        if life.is_deprecated() {
            stale.push(format!(
                "{name}: aux={aux} (retired; successor {:?})",
                life.successor
            ));
        }
    }
    assert!(
        stale.is_empty(),
        "presets whose cheap aux model has been retired: {stale:#?}"
    );
}

/// Host scopes are matched **exactly** against the provider id, with no alias
/// walking. That is a deliberate simplification, and it is only safe while every
/// scope names something real — a typo'd or renamed scope produces a row that
/// can never fire, silently, and the retirement it recorded is simply lost.
#[test]
fn lifecycle_scopes_name_a_real_preset() {
    for scope in super::lifecycle::declared_provider_scopes() {
        assert!(
            get_preset(scope).is_some(),
            "LIFECYCLE_TABLE scopes a row to provider {scope:?}, but no such preset \
             exists — that row can never match (scopes are compared exactly)"
        );
    }
}

/// The first fallback is the default by convention across every preset that
/// declares a chain — it is what makes "retry the same model once" the first
/// recovery step. A refresh that bumps `default_model` and forgets the chain
/// silently demotes the new flagship to second choice.
#[test]
fn fallback_chain_leads_with_the_default_model() {
    let mut broken = Vec::new();
    for (name, preset) in PRESETS.iter() {
        let Some(first) = preset.fallback_models.first() else {
            continue;
        };
        if !first.eq_ignore_ascii_case(preset.default_model) {
            broken.push(format!(
                "{name}: default={} but fallback[0]={first}",
                preset.default_model
            ));
        }
    }
    assert!(
        broken.is_empty(),
        "fallback chains out of step with their default: {broken:#?}"
    );
}

/// Every model a preset advertises should resolve to a capability row.
/// Without one the context budget falls back to `CONSERVATIVE_CONTEXT_WINDOW`
/// (128K) — which silently over-compresses a 1M-window model, the exact
/// failure the 2026-07-17 window corrections were about.
#[test]
fn advertised_models_have_capability_rows() {
    let mut missing = Vec::new();
    for (name, preset) in PRESETS.iter() {
        if is_uncatalogued(name) {
            continue;
        }
        for model in advertised_models(preset) {
            if !is_endpoint_local(model) && capabilities_for(model).is_none() {
                missing.push(format!("{name} → {model}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "advertised models with no capability row (they fall back to a \
         conservative 128K window — add a row, or add the preset to \
         UNCATALOGUED_FAMILIES with a reason): {missing:#?}"
    );
}

/// Priced vendors must have rates except for explicitly unpriced releases.
///
/// Scoped deliberately: demanding a rate for *every* preset would demand rates
/// for vendors Aleph has no price table for, which is a different (and
/// legitimate) gap. What this catches is the drift that actually happens — a
/// new default model added to an already-priced vendor without its price row,
/// leaving the flagship at `CostStatus::Unknown` while its predecessor was
/// priced.
///
/// Endpoints that bill a plan quota rather than tokens need no exemption: none
/// of their models price, so `vendor_is_priced` is false and the preset drops
/// out on its own. Exempting them per-id as well would let a rate wrongly added
/// to such an endpoint pass in silence.
#[test]
fn advertised_models_of_priced_vendors_have_rates() {
    let mut missing = Vec::new();
    for (name, preset) in PRESETS.iter() {
        for model in advertised_models(preset) {
            // Only these exact releases lack verified prices. New variants still need review.
            if matches!(
                model.to_ascii_lowercase().as_str(),
                "kimi-k3.1-pro"
                    | "kimi-k3.1-pro-highspeed"
                    | "minimax-m4"
                    | "minimax-m4-highspeed"
                    | "minimax-m3.1-flash"
                    | "glm-5.4"
                    | "glm-5.3-flash"
            ) {
                assert!(rate_card(name, model).is_none(), "{name}/{model}");
                continue;
            }
            // "Priced vendor" is defined by the outcome, not by peeking into
            // the private table: some *other* model of this provider prices,
            // so this one should too.
            let vendor_is_priced = advertised_models(preset)
                .iter()
                .any(|m| rate_card(name, m).is_some());
            if vendor_is_priced && rate_card(name, model).is_none() {
                missing.push(format!("{name} → {model}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "models of an otherwise-priced provider with no rate row: {missing:#?}"
    );
}

/// The aux model is what summarisation / classification runs on. Pointing it at
/// something more expensive than the primary defeats its entire purpose, and is
/// an easy slip when a cheap tier is renamed.
#[test]
fn aux_model_is_not_pricier_than_the_default() {
    let mut inverted = Vec::new();
    for (name, preset) in PRESETS.iter() {
        let Some(aux) = preset.default_aux_model else {
            continue;
        };
        let (Some(aux_rate), Some(default_rate)) =
            (rate_card(name, aux), rate_card(name, preset.default_model))
        else {
            continue;
        };
        let blended = |c: &crate::pricing::RateCard| {
            c.input_per_mtok.unwrap_or(0.0) + c.output_per_mtok.unwrap_or(0.0)
        };
        if blended(&aux_rate) > blended(&default_rate) {
            inverted.push(format!(
                "{name}: aux={aux} (${:.2}) costs more than default={} (${:.2})",
                blended(&aux_rate),
                preset.default_model,
                blended(&default_rate)
            ));
        }
    }
    assert!(
        inverted.is_empty(),
        "aux models pricier than their primary: {inverted:#?}"
    );
}

/// Aliases must resolve to the same profile they were declared on — the lazy
/// alias expansion in `presets::registry` is the only thing keeping
/// `get_preset("kimi") == get_preset("moonshot")` true.
#[test]
fn declared_aliases_resolve_to_their_profile() {
    for (name, preset) in PRESETS.iter() {
        for alias in preset.aliases {
            let resolved = get_preset(alias)
                .unwrap_or_else(|| panic!("alias {alias:?} of {name} resolves to nothing"));
            assert_eq!(
                resolved.default_model, preset.default_model,
                "alias {alias:?} does not resolve to the {name} profile"
            );
        }
    }
}

/// Every exemption must still name something real — otherwise it outlives the
/// thing it exempted and silently widens the hole it was cut for.
#[test]
fn exemptions_still_name_something_real() {
    for (id, reason) in UNCATALOGUED_FAMILIES {
        assert!(
            get_preset(id).is_some(),
            "UNCATALOGUED_FAMILIES names {id:?} ({reason}) but no such preset exists"
        );
    }
    for (model, reason) in ENDPOINT_LOCAL_ALIASES {
        let still_advertised = PRESETS.iter().any(|(_, p)| {
            advertised_models(p)
                .iter()
                .any(|m| m.eq_ignore_ascii_case(model))
        });
        assert!(
            still_advertised,
            "ENDPOINT_LOCAL_ALIASES exempts {model:?} ({reason}) but no preset advertises it"
        );
    }
}

/// Sync guard between the two alias paths. The model-name path
/// ([`super::alias::infer_vendor`]) is driven by [`super::alias::MODEL_VENDOR_PREFIXES`];
/// the provider-alias path ([`super::alias::canonical_provider_id`]) is driven
/// by an if/else chain. They previously drifted (the table had `llama → meta`
/// while the if/else chain did not; both lacked `minimax` / `cohere` /
/// `perplexity` / `stepfun` until they were filled in together). Asserting
/// "every vendor the model-name table names is also reachable by feeding a
/// representative provider alias into `canonical_provider_id`" catches a new
/// drift at build time — the alternative is re-reading both paths by hand
/// every round, which is what allowed the first drift.
#[test]
fn alias_double_path_covers_same_vendor_set() {
    use super::alias::{canonical_provider_id, declared_model_vendors};

    let prefix_vendors: std::collections::HashSet<&'static str> =
        declared_model_vendors().into_iter().collect();

    // Representative provider aliases that `canonical_provider_id` must
    // resolve. Each one is the bare preset/vendor name so the if/else chain
    // is exercised, not the substring-alias path.
    let provider_aliases = [
        "claude",
        "openai",
        "gemini",
        "xai",
        "mistral",
        "moonshot",
        "qwen",
        "zai",
        "minimax",
        "doubao",
        "cohere",
        "perplexity",
        "stepfun",
        "baidu",
        "xiaomi",
        "meituan",
        "meta",
        "deepseek",
    ];
    let mut canonical_vendors = std::collections::HashSet::new();
    let mut unrecognised = Vec::new();
    for alias in provider_aliases {
        match canonical_provider_id(alias) {
            Some(vendor) => {
                canonical_vendors.insert(vendor);
            }
            None => unrecognised.push(alias),
        }
    }
    assert!(
        unrecognised.is_empty(),
        "canonical_provider_id returned None for a known vendor alias \
         (the if/else chain lost a branch): {unrecognised:?}"
    );

    let missing: Vec<&str> = prefix_vendors
        .difference(&canonical_vendors)
        .copied()
        .collect();
    assert!(
        missing.is_empty(),
        "MODEL_VENDOR_PREFIXES names vendors not reachable via canonical_provider_id: \
         {missing:?}. Add the missing alias branch (or add the vendor slug to the \
         representative list above if it really has no provider alias)."
    );
}

/// Defensive guard on the capability lookup path. The picker and
/// `resolve_context_window` feed user-supplied ids here, including the empty
/// string (a misconfigured `default_model`) and untrusted input from
/// `/models` endpoints. None of these should panic; all should return `None`
/// so the conservative 128K fallback kicks in.
#[test]
fn capabilities_for_handles_empty_input() {
    assert!(
        capabilities_for("").is_none(),
        "empty string must be unknown"
    );
    assert!(
        capabilities_for("   ").is_none(),
        "whitespace-only must be unknown"
    );
    assert!(
        capabilities_for("\0\0\0").is_none(),
        "control chars must be unknown"
    );
    // 1M chars: enough to assert "does not OOM / does not panic on absurd input".
    // The lookup is O(rows * max_prefix_len), not O(id_len) — so even a 1MB id
    // finishes in milliseconds. What this guards against is a future change
    // that allocates proportional to id length and then blows the heap on
    // misconfigured input.
    let huge = "x".repeat(1_000_000);
    assert!(
        capabilities_for(&huge).is_none(),
        "absurdly long ids must be unknown, not OOM"
    );
}

/// Coverage extension of `record::aggregator_gets_vendor_inferred_cost_not_unknown`.
/// That test pins the OpenRouter / Anthropic pair; the same shape recurs for
/// every aggregator the pricing layer can fall back from — Bedrock labels its
/// Claude hosts at Anthropic's price sheet, and Groq serves open-weight Llama
/// with no rate row at all (Unknown would be a failure; nothing or Direct is
/// acceptable).
#[test]
fn lookup_rates_vendor_inferred_resolves_aggregator_id() {
    use crate::pricing::RateBasis;
    use crate::providers::model_catalog::{ModelRecord, ModelSource};

    // OpenRouter hosts Anthropic models. The pricing fallback keys on the
    // model-id tag (`anthropic/`) and reports Anthropic's rates under
    // `RateBasis::VendorInferred` so the margin stays visible.
    let openrouter = ModelRecord::resolve(
        "openrouter",
        "anthropic/claude-sonnet-5",
        Some("https://openrouter.ai/api/v1"),
        ModelSource::Configured,
        None,
    );
    let cost = openrouter
        .cost
        .expect("openrouter-hosted Claude must be priceable");
    assert_eq!(
        cost.basis,
        RateBasis::VendorInferred,
        "openrouter claude should price at Anthropic rates"
    );
    assert!(
        cost.input_per_mtok.is_some(),
        "vendor-inferred rate must carry a number, not just a basis"
    );

    // Bedrock serves Anthropic models with Anthropic's published price sheet.
    // The Bedrock margin is exactly why `RateBasis::VendorInferred` exists —
    // without the fallback, every Bedrock-Claude call reports `CostStatus::Unknown`
    // and `cost_aware` routes them as if they were free.
    let bedrock = ModelRecord::resolve(
        "amazon-bedrock",
        "anthropic.claude-sonnet-5",
        Some("https://bedrock-runtime.us-east-1.amazonaws.com"),
        ModelSource::Configured,
        None,
    );
    let cost = bedrock
        .cost
        .expect("Bedrock-hosted Claude must be priceable");
    assert_eq!(
        cost.basis,
        RateBasis::VendorInferred,
        "bedrock anthropic.claude should price at Anthropic rates"
    );

    // Groq serves open-weight Llama without publishing its own rates. The
    // `infer_vendor` table resolves `llama` to `meta`, but Meta's price sheet
    // is not Groq's quote — so the fallback chain must stop without naming a
    // basis. Accept `None` (no row) or `Direct` (Groq-published rate); reject
    // `VendorInferred`, which would imply pricing did fall through to Meta's
    // sheet and we are silently mis-quoting Groq as Meta.
    let groq = ModelRecord::resolve(
        "groq",
        "llama-3.3-70b-versatile",
        Some("https://api.groq.com/openai/v1"),
        ModelSource::Configured,
        None,
    );
    match groq.cost.as_ref().map(|c| c.basis) {
        None | Some(RateBasis::Direct) => {}
        Some(other) => panic!(
            "groq llama resolved to an unexpected basis {other:?}; expected None or Direct \
             — VendorInferred would mean the fallback quoted Meta's price for a Groq run"
        ),
    }
}
