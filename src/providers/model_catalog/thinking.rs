//! A request-local profile. Keep the original intent through routing and fallback.
use super::{
    canonicalize_model_id, capabilities::thinking_output_limit, record::thinking_model_def,
};
use crate::agents::thinking::ThinkLevel;
use crate::config::{types::provider::ThinkingLevelMap, ProviderConfig};
use crate::providers::protocols::{
    anthropic::provider_policy::build_anthropic_policy,
    openai_common::{
        model_id::normalize_openai_model_id,
        provider_policy::{
            build_payload_policy_for_model, detect_endpoint_class, resolve_capabilities,
            EndpointClass,
        },
        reasoning_effort::supported_efforts,
    },
    AnthropicProtocol, GeminiProtocol,
};
use ThinkLevel::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenAiThinkingState {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenAiThinking {
    pub effort: Option<&'static str>,
    pub state: OpenAiThinkingState,
    pub clear_thinking: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThinkingWire {
    Omit,
    OpenAiEffort(&'static str),
    OpenAiThinking(OpenAiThinking),
    AnthropicEffort(&'static str),
    AnthropicAdaptiveEffort(&'static str),
    ClaudeDisabled,
    ClaudeAdaptive(&'static str),
    ClaudeBudget(u32),
    GeminiLevel(&'static str),
    GeminiBudget(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjustment {
    Unsupported,
    LevelUnavailable,
    OutputLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedThinking {
    pub effective: Option<ThinkLevel>,
    pub reason: Option<Adjustment>,
    pub wire: ThinkingWire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("output limit {limit} cannot fit minimum thinking budget {minimum} and an answer")]
pub struct ThinkingError {
    pub limit: u32,
    pub minimum: u32,
}

#[derive(Clone, Debug)]
pub struct ThinkingProfile {
    entries: Vec<(ThinkLevel, ThinkingWire)>,
    limit: u32,
    minimum: u32,
    maximum: u32,
    forced_floor: Option<u32>,
}

/// Context of one mounted transport. Only the digest is exposed on the wire.
pub struct ThinkingTarget {
    pub key: String,
    pub profile: ThinkingProfile,
    pub limit: u32,
}

impl ThinkingTarget {
    pub(crate) fn new(
        provider: &str,
        protocol: &str,
        model: &str,
        config: &ProviderConfig,
    ) -> Self {
        use sha2::{Digest, Sha256};
        let profile = ThinkingProfile::for_protocol(protocol, model, config);
        let limit = config
            .max_tokens
            .unwrap_or(crate::tool_metadata::DEFAULT_MAX_TOKENS);
        let context = serde_json::json!([
            provider,
            protocol,
            model,
            config.base_url,
            limit,
            format!("{profile:?}")
        ]);
        Self {
            key: hex::encode(Sha256::digest(context.to_string())),
            profile,
            limit,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DomesticModel {
    DeepSeek,
    Kimi,
    MiniMax,
    MiniMaxM3,
    Glm,
    Glm52,
}

pub(crate) fn is_kimi_open_model(id: &str) -> bool {
    matches!(id, "kimi-k3" | "kimi-k3.1-pro" | "kimi-k3.1-pro-highspeed")
}

impl DomesticModel {
    fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "deepseek-flash" | "deepseek-v4-pro" => Self::DeepSeek,
            _ if is_kimi_open_model(id) => Self::Kimi,
            "minimax-m4" | "minimax-m4-highspeed" | "minimax-m3.1-flash" => Self::MiniMax,
            "minimax-m3" => Self::MiniMaxM3,
            "glm-5.4" | "glm-5.3" | "glm-5.3-flash" => Self::Glm,
            "glm-5.2" => Self::Glm52,
            _ => return None,
        })
    }

    fn endpoint(self) -> EndpointClass {
        match self {
            Self::DeepSeek => EndpointClass::DeepSeekNative,
            Self::Kimi => EndpointClass::MoonshotNative,
            Self::MiniMax | Self::MiniMaxM3 => EndpointClass::MiniMaxNative,
            Self::Glm | Self::Glm52 => EndpointClass::ZaiNative,
        }
    }

    fn levels(self) -> &'static [ThinkLevel] {
        match self {
            Self::DeepSeek => &[Off, Low, High, Max],
            Self::Kimi | Self::Glm => &[Low, High, Max],
            Self::MiniMax => &[Low, Medium, High, XHigh, Max],
            Self::MiniMaxM3 => &[Off],
            Self::Glm52 => &[Off, High, Max],
        }
    }

    fn native(self, level: ThinkLevel) -> ThinkLevel {
        match (self, level) {
            (Self::Glm52, Minimal) => Off,
            (Self::Glm52, Low) => High,
            (Self::DeepSeek | Self::Kimi | Self::Glm | Self::Glm52, Medium) => High,
            (Self::DeepSeek | Self::Kimi | Self::Glm | Self::Glm52, XHigh) => Max,
            _ => level,
        }
    }

    fn wire(self, level: ThinkLevel, anthropic: bool) -> ThinkingWire {
        let effort = effort_name(level);
        match self {
            Self::Kimi if anthropic => ThinkingWire::AnthropicEffort(effort),
            Self::MiniMax if anthropic => ThinkingWire::AnthropicAdaptiveEffort(effort),
            Self::MiniMaxM3 if anthropic => ThinkingWire::ClaudeDisabled,
            Self::Kimi | Self::MiniMax => ThinkingWire::OpenAiEffort(effort),
            _ => ThinkingWire::OpenAiThinking(OpenAiThinking {
                effort: (level != Off || self != Self::DeepSeek).then_some(effort),
                state: if level == Off {
                    OpenAiThinkingState::Disabled
                } else {
                    OpenAiThinkingState::Enabled
                },
                clear_thinking: (level != Off && matches!(self, Self::Glm | Self::Glm52))
                    .then_some(false),
            }),
        }
    }
}

impl ThinkingProfile {
    /// Use the selected adapter and actual target, never the originally preferred model.
    pub fn for_protocol(protocol: &str, model: &str, config: &ProviderConfig) -> Self {
        let base_url = config.base_url.as_deref();
        let wire = wire_id(protocol, model, base_url);
        let def = thinking_model_def(config, &wire, |id| {
            canonicalize_model_id(&wire_id(protocol, id, base_url))
        });
        Self::for_target(protocol, &wire, base_url, def)
    }

    pub(crate) fn for_target(
        protocol: &str,
        model: &str,
        base_url: Option<&str>,
        def: Option<&crate::config::types::provider::ModelDef>,
    ) -> Self {
        let id = canonicalize_model_id(model);
        let map = def.and_then(|d| d.thinking_level_map.as_ref());
        let mut profile = Self {
            entries: Vec::new(),
            limit: thinking_output_limit(&id, def),
            minimum: 1024,
            maximum: u32::MAX,
            forced_floor: None,
        };
        let reasoning = def.and_then(|d| d.reasoning);
        if reasoning == Some(false) {
            return profile;
        }
        match protocol {
            "openai" | "openai-chat" | "openai-responses" | "codex" | "codex-responses"
            | "chatgpt" => {
                let compat = def.and_then(|d| d.compat.as_ref());
                let policy = build_payload_policy_for_model(base_url, protocol, None, compat);
                let class = policy.endpoint_class;
                let chat = matches!(protocol, "openai" | "openai-chat");
                if let Some(model) = DomesticModel::from_id(&id) {
                    if (!chat
                        && (protocol != "openai-responses" || model != DomesticModel::MiniMax))
                        || compat.and_then(|c| c.supports_reasoning_effort) == Some(false)
                    {
                        return profile;
                    }
                    // Preserve the endpoint-free K3 compatibility lookup.
                    let native = (class == model.endpoint()
                        && (model != DomesticModel::Kimi
                            || base_url.and_then(super::endpoint::extract_host).as_deref()
                                != Some("api.kimi.com")))
                        || (base_url.is_none() && id == "kimi-k3");
                    if native || class == EndpointClass::Custom {
                        profile.domestic(model, map, native, false);
                    }
                    return profile;
                }
                let kimi_code = matches!(id.as_str(), "k3" | "k3-256k");
                if matches!(
                    class,
                    EndpointClass::DeepSeekNative
                        | EndpointClass::ZaiNative
                        | EndpointClass::MiniMaxNative
                ) || (class == EndpointClass::MoonshotNative && !kimi_code)
                    || (kimi_code && !chat)
                {
                    return profile;
                }
                // A custom host may opt in. A known host's negative policy is a hard limit.
                if policy.strip_reasoning
                    || (policy.endpoint_class != EndpointClass::Custom
                        && !resolve_capabilities(policy.endpoint_class).supports_reasoning_effort)
                {
                    return profile;
                }
                let explicit = reasoning == Some(true)
                    || compat.and_then(|c| c.supports_reasoning_effort) == Some(true);
                let known =
                    super::capabilities_for(&id).is_some_and(|c| c.supports_reasoning) || kimi_code;
                profile.efforts(
                    supported_efforts(&id),
                    map,
                    explicit || known,
                    ThinkingWire::OpenAiEffort,
                );
                // Only Kimi Code treats a missing XHigh as an alias for Max.
                if kimi_code && !profile.entries.iter().any(|(level, _)| *level == XHigh) {
                    let max = ThinkingWire::OpenAiEffort("max");
                    if let Some(index) = profile
                        .entries
                        .iter()
                        .position(|entry| *entry == (Max, max))
                    {
                        profile.entries.insert(index, (XHigh, max));
                    }
                }
            }
            "anthropic" => {
                let policy = build_anthropic_policy(base_url);
                let class = detect_endpoint_class(base_url);
                if let Some(model) = DomesticModel::from_id(&id) {
                    if matches!(
                        model,
                        DomesticModel::Kimi | DomesticModel::MiniMax | DomesticModel::MiniMaxM3
                    ) {
                        let native = class == model.endpoint()
                            && policy.capabilities.supports_output_config_effort;
                        if native || class == EndpointClass::Custom {
                            profile.domestic(model, map, native, true);
                        }
                    }
                    return profile;
                }
                if matches!(
                    class,
                    EndpointClass::MoonshotNative | EndpointClass::MiniMaxNative
                ) {
                    return profile;
                }
                let native =
                    policy.capabilities.supports_output_config_effort || reasoning == Some(true);
                if AnthropicProtocol::supports_adaptive_thinking(&id) {
                    if !policy.capabilities.supports_output_config_effort {
                        return profile;
                    }
                    if !AnthropicProtocol::requires_thinking(&id) {
                        profile.entries.push((Off, ThinkingWire::ClaudeDisabled));
                    }
                    let efforts: &[&str] = if AnthropicProtocol::supports_xhigh_effort(&id) {
                        &["low", "medium", "high", "xhigh", "max"]
                    } else if id.contains("opus") {
                        &["low", "medium", "high", "max"]
                    } else {
                        &["low", "medium", "high"]
                    };
                    profile.efforts(efforts, map, true, ThinkingWire::ClaudeAdaptive);
                } else if AnthropicProtocol::supports_extended_thinking(&id) {
                    let defaults = native && (id.starts_with("claude-") || reasoning == Some(true));
                    if defaults {
                        profile.entries.push((Off, ThinkingWire::Omit));
                    }
                    profile.budgets(map, defaults, u32::MAX, ThinkingWire::ClaudeBudget);
                }
            }
            "gemini" => {
                let defaults = reasoning == Some(true)
                    || base_url.filter(|url| !url.is_empty()).is_none_or(|url| {
                        matches!(
                            super::endpoint::extract_host(url).as_deref(),
                            Some("generativelanguage.googleapis.com" | "aiplatform.googleapis.com")
                        )
                    });
                let model = gemini_thinking_model(&id);
                match model {
                    "gemini-2.5-pro" => {
                        profile.minimum = 128;
                        if defaults {
                            profile.forced_floor = Some(128);
                        }
                        profile.budgets(map, defaults, 32768, ThinkingWire::GeminiBudget);
                    }
                    "gemini-2.5-flash" | "gemini-2.5-flash-lite" => {
                        profile.minimum = if model.ends_with("-lite") { 512 } else { 1 };
                        if defaults {
                            profile.entries.push((Off, ThinkingWire::GeminiBudget(0)));
                        }
                        profile.budgets(map, defaults, 24576, ThinkingWire::GeminiBudget);
                    }
                    _ => {
                        let levels: &[&str] = match model {
                            "gemini-3-pro" => &["LOW", "HIGH"],
                            "gemini-3.1-pro" => &["LOW", "MEDIUM", "HIGH"],
                            "gemini-3-flash"
                            | "gemini-3.1-flash-lite"
                            | "gemini-3.5-flash"
                            | "gemini-3.5-flash-lite"
                            | "gemini-3.6-flash"
                            | "gemini-3.7-flash" => &["MINIMAL", "LOW", "MEDIUM", "HIGH"],
                            _ => return profile,
                        };
                        profile.efforts(levels, map, defaults, ThinkingWire::GeminiLevel);
                    }
                }
            }
            _ => {}
        }
        profile
    }

    fn domestic(
        &mut self,
        model: DomesticModel,
        map: Option<&ThinkingLevelMap>,
        defaults: bool,
        anthropic: bool,
    ) {
        for level in ThinkLevel::ALL {
            let declared = mapped(map, level).and_then(|name| {
                model.levels().iter().copied().find(|&v| {
                    (v == Off) == (level == Off) && name.eq_ignore_ascii_case(effort_name(v))
                })
            });
            let native = model.native(level);
            // A custom map can authorize the model's XHigh alias without enabling defaults.
            let authorized_max = level == XHigh
                && native == Max
                && mapped(map, Max).is_some_and(|name| name.eq_ignore_ascii_case("max"));
            if let Some(value) = declared.or_else(|| {
                ((defaults || authorized_max) && model.levels().contains(&native)).then_some(native)
            }) {
                self.entries.push((level, model.wire(value, anthropic)));
            }
        }
    }

    fn efforts(
        &mut self,
        allowed: &[&'static str],
        map: Option<&ThinkingLevelMap>,
        defaults: bool,
        wire: fn(&'static str) -> ThinkingWire,
    ) {
        for level in ThinkLevel::ALL {
            let native = effort_name(level);
            let lookup = |name: &str| {
                allowed
                    .iter()
                    .copied()
                    .find(|v| v.eq_ignore_ascii_case(name))
            };
            let declared = mapped(map, level)
                .and_then(lookup)
                .filter(|v| (*v == "none") == (level == Off));
            if let Some(value) = declared.or_else(|| defaults.then(|| lookup(native)).flatten()) {
                self.entries.push((level, wire(value)));
            }
        }
    }

    fn budgets(
        &mut self,
        map: Option<&ThinkingLevelMap>,
        defaults: bool,
        maximum: u32,
        wire: fn(u32) -> ThinkingWire,
    ) {
        self.maximum = maximum;
        for level in ThinkLevel::ALL.into_iter().skip(1) {
            let declared = mapped(map, level)
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|v| *v >= self.minimum);
            // An explicit map grants only valid entries on an unverified host.
            if let Some(budget) = declared.or_else(|| native_budget(level).filter(|_| defaults)) {
                self.entries.push((level, wire(budget)));
            }
        }
    }

    pub fn output_limit(&self, requested: u32) -> u32 {
        requested.min(self.limit)
    }

    fn capped(&self, wire: ThinkingWire, output_limit: u32) -> Result<ThinkingWire, ThinkingError> {
        let limit = self.output_limit(output_limit);
        let cap = |budget: u32| {
            if limit <= self.minimum {
                return Err(ThinkingError {
                    limit,
                    minimum: self.minimum,
                });
            }
            // Reserve a normal reply when possible, otherwise at least one token.
            Ok(budget
                .min(self.maximum)
                .min(limit.saturating_sub(1024).max(self.minimum)))
        };
        Ok(match wire {
            ThinkingWire::ClaudeBudget(v) => ThinkingWire::ClaudeBudget(cap(v)?),
            ThinkingWire::GeminiBudget(v) if v != 0 => ThinkingWire::GeminiBudget(cap(v)?),
            other => other,
        })
    }

    /// Collapse aliases after applying the output cap. Prefer a native label.
    fn unique(&self, limit: u32) -> Vec<(ThinkLevel, ThinkingWire)> {
        let mut result = Vec::new();
        for &(level, raw) in &self.entries {
            let Ok(wire) = self.capped(raw, limit) else {
                continue;
            };
            if let Some(index) = result.iter().position(|&(_, w)| w == wire) {
                let native = match wire {
                    ThinkingWire::OpenAiEffort(v)
                    | ThinkingWire::OpenAiThinking(OpenAiThinking {
                        effort: Some(v), ..
                    })
                    | ThinkingWire::AnthropicEffort(v)
                    | ThinkingWire::AnthropicAdaptiveEffort(v)
                    | ThinkingWire::ClaudeAdaptive(v)
                    | ThinkingWire::GeminiLevel(v) => v.eq_ignore_ascii_case(effort_name(level)),
                    ThinkingWire::ClaudeBudget(v) | ThinkingWire::GeminiBudget(v) => {
                        native_budget(level) == Some(v)
                    }
                    _ => false,
                };
                if native {
                    result.remove(index);
                } else {
                    continue;
                }
            }
            result.push((level, wire));
        }
        result
    }

    pub fn choices(&self, output_limit: u32) -> Vec<ThinkLevel> {
        self.unique(output_limit)
            .into_iter()
            .map(|(level, _)| level)
            .collect()
    }

    pub fn resolve(
        &self,
        requested: ThinkLevel,
        output_limit: u32,
    ) -> Result<ResolvedThinking, ThinkingError> {
        if requested == Off {
            if let Some(floor) = self.forced_floor {
                return Ok(ResolvedThinking {
                    effective: Some(Minimal),
                    reason: Some(Adjustment::LevelUnavailable),
                    wire: self.capped(ThinkingWire::GeminiBudget(floor), output_limit)?,
                });
            }
        }
        let unique = self.unique(output_limit);
        // Exact mappings may be aliases. Only inherit from distinct effective choices.
        let entry = |level| self.entries.iter().find(|(l, _)| *l == level);
        let selected = entry(requested).or_else(|| {
            let mut positive = unique.iter().filter(|(level, _)| *level != Off);
            let inherited = positive
                .clone()
                .rfind(|(level, _)| *level as u8 <= requested as u8)
                .or_else(|| positive.next());
            // Keep the raw budget so capping still reports OutputLimit or a minimum error.
            match inherited {
                Some(&(level, _)) => entry(level),
                None if requested != Off => self.entries.iter().find(|(level, _)| *level != Off),
                None => None,
            }
        });
        let Some(&(selected, raw)) = selected else {
            return Ok(ResolvedThinking {
                effective: None,
                reason: Some(Adjustment::Unsupported),
                wire: ThinkingWire::Omit,
            });
        };
        let wire = self.capped(raw, output_limit)?;
        let effective = unique
            .into_iter()
            .find(|(_, w)| *w == wire)
            .map(|(l, _)| l)
            .unwrap_or(selected);
        let reason = if wire != raw {
            Some(Adjustment::OutputLimit)
        } else if requested != effective {
            Some(Adjustment::LevelUnavailable)
        } else {
            None
        };
        Ok(ResolvedThinking {
            effective: Some(effective),
            reason,
            wire,
        })
    }
}

fn native_budget(level: ThinkLevel) -> Option<u32> {
    match level {
        Minimal => Some(1024),
        Low => Some(2048),
        Medium => Some(8192),
        High => Some(16384),
        _ => None,
    }
}

// Canonicalization already strips vendor prefixes and YYYYMMDD snapshots.
fn gemini_thinking_model(id: &str) -> &str {
    match id.split_once("-preview") {
        Some((
            model,
            "" | "-04-17" | "-05-06" | "-05-20" | "-06-05" | "-06-17" | "-09-2025" | "-11-2025",
        )) => model,
        _ => id,
    }
}

fn wire_id<'a>(
    protocol: &str,
    model: &'a str,
    base_url: Option<&str>,
) -> std::borrow::Cow<'a, str> {
    match protocol {
        "openai" | "openai-chat" | "openai-responses" | "codex" | "codex-responses" | "chatgpt" => {
            normalize_openai_model_id(model, base_url)
        }
        "gemini" => GeminiProtocol::normalize_gemini_model_id(model),
        _ => std::borrow::Cow::Borrowed(model),
    }
}

pub(crate) fn effort_name(level: ThinkLevel) -> &'static str {
    if level == Off {
        "none"
    } else {
        level.id()
    }
}

fn mapped(map: Option<&ThinkingLevelMap>, level: ThinkLevel) -> Option<&str> {
    let m = map?;
    crate::agents::thinking::select_think_level_copy(
        &level, &m.off, &m.minimal, &m.low, &m.medium, &m.high, &m.xhigh, &m.max,
    )
    .as_deref()
}

#[cfg(test)]
mod tests;
