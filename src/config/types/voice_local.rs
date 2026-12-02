//! BYO local voice configuration ([voice.local] in config.toml).
//!
//! Aleph does not run a voice server itself (Ollama-style BYO): users point
//! `endpoint` at any OpenAI-compatible speech service (e.g. an mlx-audio
//! server exposing `/v1/audio/speech` and `/v1/audio/transcriptions`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Configuration for the user-provided local voice endpoint.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct VoiceLocalConfig {
    /// Master switch. Off by default — enabling injects a "local" provider
    /// into the generation provider maps at load time.
    #[serde(default)]
    pub enabled: bool,
    /// Base URL of the OpenAI-compatible voice server. Providers append
    /// `/audio/speech` / `/audio/transcriptions` to it.
    #[serde(default = "default_endpoint")]
    pub endpoint: String,
    /// Optional bearer token. Most BYO servers run unauthenticated — when
    /// unset, no Authorization header is sent.
    ///
    /// **Never persisted to disk.** `skip_serializing` (not
    /// `skip_serializing_if = "Option::is_none"`) ensures a `Some(...)` value
    /// is dropped at every `Config::save_*` path so a bearer token never
    /// lands in `config.toml`. `schemars(skip)` keeps the secret out of the
    /// generated JSON Schema (the Panel's schema-driven form bypasses serde-
    /// skip and round-trips unknown fields through `extra`, so both
    /// attributes are required to close both leak paths). The runtime value
    /// lives in the vault under `voice.local:api_key` after
    /// `migrate_voice_local` runs at startup (see `secret_migration.rs`).
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub api_key: Option<String>,
    /// STT model name. Empty (default) = let the server pick its default.
    #[serde(default)]
    pub stt_model: String,
    /// TTS model name. Empty (default) = let the server pick its default.
    #[serde(default)]
    pub tts_model: String,
    /// TTS voice id. Empty (default) = let the server pick its default.
    #[serde(default)]
    pub tts_voice: String,
    /// TTS output container: "opus" (Telegram-native) or "wav".
    #[serde(default = "default_tts_format")]
    pub tts_format: String,
}

impl std::fmt::Debug for VoiceLocalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceLocalConfig")
            .field("enabled", &self.enabled)
            .field("endpoint", &self.endpoint)
            .field("api_key", &"[REDACTED]")
            .field("stt_model", &self.stt_model)
            .field("tts_model", &self.tts_model)
            .field("tts_voice", &self.tts_voice)
            .field("tts_format", &self.tts_format)
            .finish()
    }
}

fn default_endpoint() -> String {
    // mlx-audio server's default port.
    "http://127.0.0.1:8000/v1".into()
}
fn default_tts_format() -> String {
    "opus".into()
}

impl Default for VoiceLocalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: default_endpoint(),
            api_key: None,
            stt_model: String::new(),
            tts_model: String::new(),
            tts_voice: String::new(),
            tts_format: default_tts_format(),
        }
    }
}

/// Real-time streaming STT configuration (`[voice.streaming]`).
///
/// Points at a WebSocket-based streaming ASR endpoint. Two protocol adapters
/// are supported:
/// - `"deepgram"` — Deepgram `/v1/listen` wire protocol (also used by
///   self-hosted WhisperLiveKit, which exposes a compatible API).
/// - `"whisperlive"` — collabora WhisperLive segments protocol.
///
/// `enabled = false` (default) means voice input uses the non-streaming
/// `/v1/audio/transcriptions` path instead.
///
/// ⚠️ **Self-hosted WhisperLiveKit**: Aleph streams raw s16le PCM at 16 kHz.
/// WLK ≥ 0.2.26 derives per-session raw-PCM mode from the `encoding=linear16`
/// query parameter Aleph sends (commit `ed571b6`), so no server flag is
/// needed. **Older WLK versions must be started with `--pcm-input`** — without
/// it the server pipes headerless PCM into FFmpeg, which decodes nothing: the
/// stream connects, no transcript ever arrives, and the Panel silently strikes
/// out to the batch path after two empty utterances. Two more WLK ≥ 0.2.26
/// semantics the adapters already satisfy: empty binary frames are rejected
/// (4400 close — the `voice.stream.audio` handler drops them upstream), and
/// `endpointing` defaults to 10 ms which the server rejects under `--no-vac`
/// (the adapter pins `endpointing=false`; Panel VAD owns turn boundaries).
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct StreamingConfig {
    pub enabled: bool,
    /// Protocol adapter: "deepgram" (covers Deepgram cloud + WhisperLiveKit) | "whisperlive".
    #[serde(default = "default_streaming_provider")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    /// Bearer token for the streaming ASR provider. **Never persisted to disk.**
    /// `skip_serializing` (not `skip_serializing_if = "String::is_empty"`) so
    /// even a non-empty token is dropped on every `Config::save_*` path,
    /// closing the prior audit finding where the conditional skip left a
    /// real key persisting until the migration ran. `schemars(skip)` keeps
    /// the secret out of the generated JSON Schema. The runtime value lives
    /// exclusively in the vault under `voice_streaming:api_key` after
    /// `migrate_voice_streaming` runs at startup (see `secret_migration.rs`),
    /// which also rehydrates the field from that key — the vault is the
    /// source, this field is the runtime copy.
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub api_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// ASR model requested from the backend. Empty = adapter default
    /// (WhisperLive handshake: "small"; Deepgram dialect: server default) —
    /// set this when your WhisperLive server hosts a larger model, otherwise
    /// it silently loads/serves the small one per client request.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
}

impl std::fmt::Debug for StreamingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingConfig")
            .field("enabled", &self.enabled)
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("language", &self.language)
            .field("model", &self.model)
            .finish()
    }
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: default_streaming_provider(),
            base_url: String::new(),
            api_key: String::new(),
            language: None,
            model: String::new(),
        }
    }
}

fn default_streaming_provider() -> String {
    "deepgram".into()
}

/// Post-transcription formatting pass configuration (`[voice.format]`).
///
/// When enabled, a fast LLM pass ("speech refiner") cleans up raw transcription
/// output (punctuation, capitalization, filler-word removal) before the text
/// reaches the main agent loop.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct FormatConfig {
    #[serde(default = "field_default_true")]
    pub enabled: bool,
    /// Fast model for the "speech refiner" pass, via ModelOverride::from_voice(provider, model).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Override the default system prompt (empty → built-in default).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt: String,
}

impl Default for FormatConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: String::new(),
            model: String::new(),
            prompt: String::new(),
        }
    }
}

fn field_default_true() -> bool {
    true
}

/// `[voice]` config section wrapper — local BYO endpoint, streaming STT, and
/// post-transcription formatting.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VoiceSection {
    /// Admit conversational voice, speech generation, and transcription.
    #[serde(default = "field_default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub local: VoiceLocalConfig,
    /// Real-time streaming STT (`[voice.streaming]`). Disabled by default;
    /// enable and configure a WebSocket endpoint to use streaming ASR.
    #[serde(default)]
    pub streaming: StreamingConfig,
    /// Post-transcription LLM formatting pass (`[voice.format]`). Enabled by
    /// default with empty provider/model (falls back to global default model).
    #[serde(default)]
    pub format: FormatConfig,
    /// Provider id pinned for voice-mode replies (e.g. a low-TTFT China-edge
    /// model so the spoken reply starts faster than the global default). Empty
    /// = no override; the run falls back to the global default. When
    /// `llm_model` is set but this is empty, the resolver picks the provider by
    /// model-name heuristic (`ModelOverride::Raw`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub llm_provider: String,
    /// Model id pinned for voice-mode replies. Empty = no override. Pairs with
    /// `llm_provider` (both set → pin both; only this set → resolver picks the
    /// provider).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub llm_model: String,
    /// Domain vocabulary biased *into* recognition — proper nouns, product and
    /// agent names, jargon the acoustic model has never seen ("Aleph", "Leptos",
    /// a colleague's name). Empty (default) sends nothing.
    ///
    /// This is upstream *data*, not a downstream text-rewriting pass. Reference
    /// dictation apps ship a post-hoc regex find-and-replace over the transcript;
    /// that is a deterministic rules engine over natural language (violates
    /// R7/P8, and `[voice.format]`'s LLM already owns transcript polish). Biasing
    /// the decoder fixes the recognition instead of patching its output, and it
    /// is exactly the class of thing the ASR cannot know on its own.
    ///
    /// Reaches: batch Whisper (`prompt` form field) and the WhisperLive
    /// handshake (`hotwords` + `initial_prompt`, the two fields WhisperLive's own
    /// client documents as "domain vocabulary or names"). **Not** the Deepgram
    /// dialect — the parameter name there is model-dependent (`keywords` on
    /// nova-2, `keyterm` on nova-3) and guessing wrong is a 400 that kills a
    /// working cloud stream; WhisperLiveKit ignores query parameters anyway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vocabulary: Vec<String>,
}

impl Default for VoiceSection {
    fn default() -> Self {
        Self {
            enabled: true,
            local: VoiceLocalConfig::default(),
            streaming: StreamingConfig::default(),
            format: FormatConfig::default(),
            llm_provider: String::new(),
            llm_model: String::new(),
            vocabulary: Vec::new(),
        }
    }
}

/// Character ceiling on the rendered vocabulary hint. Whisper's `initial_prompt`
/// is bounded by the decoder's 224-token context, and a hint that overruns it
/// crowds out the audio itself; terms past the limit are dropped whole rather
/// than truncated mid-word.
const MAX_VOCABULARY_CHARS: usize = 800;

impl VoiceSection {
    /// Render [`Self::vocabulary`] as the single hint string every backend takes
    /// (comma-separated), or `None` when nothing usable is configured.
    ///
    /// One renderer for all consumers so no path can bias the decoder
    /// differently: the batch Whisper `prompt`, the streaming handshake
    /// `hotwords`/`initial_prompt` (primary *and* fallback `SttSource`), and —
    /// one dictionary, two consumers — `VoiceModeLayer`'s transcription-repair
    /// rule, which shows the model the same list on ASR-transcribed turns.
    #[must_use]
    pub fn vocabulary_hint(&self) -> Option<String> {
        let mut out = String::new();
        for term in self
            .vocabulary
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
        {
            let extra = if out.is_empty() {
                term.chars().count()
            } else {
                term.chars().count() + 2
            };
            if out.chars().count() + extra > MAX_VOCABULARY_CHARS {
                break;
            }
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(term);
        }
        (!out.is_empty()).then_some(out)
    }
}

/// The BYO endpoint's provider key: used both as the map entry name and as
/// `GenerationProviderConfig.provider_type`.
pub const LOCAL_PROVIDER_TYPE: &str = "local";

/// Load-time normalization: when local voice is enabled, inject a synthetic
/// "local" provider into the speech/transcription maps and point the unset
/// defaults at it. Explicit defaults and providers of other types always win.
/// Idempotent: safe across hot reloads.
///
/// The synthetic entry carries the real connection values (`base_url` =
/// endpoint, `api_key`, model/voice/format) so providers read everything from
/// their own `GenerationProviderConfig`. An empty `api_key` means "no
/// Authorization header".
///
/// Persistence + ownership semantics:
/// - Synthetic state may legitimately end up persisted to disk by any full
///   config save; that is accepted.
/// - When disabled, the cleanup branch removes that state on the next
///   load/patch, so an enable→disable round-trip is clean.
/// - Entries with `provider_type == "local"` are owned by this mechanism:
///   connection values, models, voice and format reconcile from `[voice.local]`
///   on every normalization. Other provider settings are preserved. Use a
///   different provider type for independently configured providers.
pub fn normalize_voice_local(cfg: &mut crate::config::structs::Config) {
    if !cfg.local_voice().enabled {
        // Disable-cleanup: remove every locally-owned entry, then reset any
        // default that pointed at the now-gone "local" key. Defaults pointing
        // anywhere else are never touched.
        cfg.generation
            .speech_providers
            .retain(|_, p| p.provider_type != LOCAL_PROVIDER_TYPE);
        cfg.generation
            .transcription_providers
            .retain(|_, p| p.provider_type != LOCAL_PROVIDER_TYPE);
        if cfg.generation.default_speech_provider.as_deref() == Some(LOCAL_PROVIDER_TYPE)
            && !cfg
                .generation
                .speech_providers
                .contains_key(LOCAL_PROVIDER_TYPE)
        {
            cfg.generation.default_speech_provider = None;
        }
        if cfg.generation.default_transcription_provider.as_deref() == Some(LOCAL_PROVIDER_TYPE)
            && !cfg
                .generation
                .transcription_providers
                .contains_key(LOCAL_PROVIDER_TYPE)
        {
            cfg.generation.default_transcription_provider = None;
        }
        return;
    }
    use crate::generation::GenerationType;

    let local = cfg.voice_local.local.clone();

    let synth = |cap: GenerationType, model: &str| {
        let mut p = crate::GenerationProviderConfig::new(LOCAL_PROVIDER_TYPE);
        p.base_url = Some(local.endpoint.clone());
        // Empty key = unauthenticated endpoint (no Authorization header).
        p.api_key = Some(local.api_key.clone().unwrap_or_default());
        p.capabilities = vec![cap];
        if !model.is_empty() {
            p.models = vec![model.to_string()];
        }
        if cap == GenerationType::Speech {
            if !local.tts_voice.is_empty() {
                p.defaults.voice = Some(local.tts_voice.clone());
            }
            if !local.tts_format.is_empty() {
                p.defaults.format = Some(local.tts_format.clone());
            }
        }
        p
    };

    for (providers, cap, model) in [
        (
            &mut cfg.generation.speech_providers,
            GenerationType::Speech,
            &local.tts_model,
        ),
        (
            &mut cfg.generation.transcription_providers,
            GenerationType::Transcription,
            &local.stt_model,
        ),
    ] {
        let provider = providers
            .entry(LOCAL_PROVIDER_TYPE.into())
            .or_insert_with(|| synth(cap, model));
        if provider.provider_type != LOCAL_PROVIDER_TYPE {
            continue;
        }
        let current = synth(cap, model);
        provider.base_url = current.base_url;
        provider.api_key = current.api_key;
        provider.models = current.models;
        if cap == GenerationType::Speech {
            provider.defaults.voice = current.defaults.voice;
            provider.defaults.format = current.defaults.format;
        }
    }

    if cfg.generation.default_speech_provider.is_none() {
        cfg.generation.default_speech_provider = Some(LOCAL_PROVIDER_TYPE.into());
    }
    if cfg.generation.default_transcription_provider.is_none() {
        cfg.generation.default_transcription_provider = Some(LOCAL_PROVIDER_TYPE.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::structs::Config;

    #[test]
    fn voice_debug_redacts_bearer_tokens() {
        let mut cfg = Config::default();
        cfg.voice_local.local.api_key = Some("local-secret-for-debug".into());
        cfg.voice_local.streaming.api_key = "streaming-secret-for-debug".into();
        for debug in [format!("{cfg:?}"), format!("{cfg:#?}")] {
            assert!(!debug.contains("local-secret-for-debug"));
            assert!(!debug.contains("streaming-secret-for-debug"));
            assert!(debug.contains("[REDACTED]"));
        }
    }

    #[test]
    fn disabled_is_a_noop() {
        let mut cfg = Config::default();
        normalize_voice_local(&mut cfg);
        assert!(cfg.generation.speech_providers.is_empty());
        assert!(cfg.generation.default_speech_provider.is_none());
    }

    #[test]
    fn enabled_fills_empty_defaults_and_entries() {
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        normalize_voice_local(&mut cfg);
        assert_eq!(
            cfg.generation.default_speech_provider.as_deref(),
            Some("local")
        );
        assert_eq!(
            cfg.generation.default_transcription_provider.as_deref(),
            Some("local")
        );
        let p = &cfg.generation.speech_providers["local"];
        assert_eq!(p.provider_type, "local");
        // Real connection values from [voice.local] land on the entry.
        assert_eq!(p.base_url.as_deref(), Some("http://127.0.0.1:8000/v1"));
        // No api_key configured → empty string = unauthenticated.
        assert_eq!(p.api_key.as_deref(), Some(""));
        // Empty model names are NOT propagated — server default decides.
        assert!(p.models.is_empty());
        assert!(p.defaults.voice.is_none());
        assert_eq!(p.defaults.format.as_deref(), Some("opus"));
        // Validation must accept the synthetic reference (spec: validate passes).
        cfg.generation.validate().unwrap();
    }

    #[test]
    fn enabled_propagates_explicit_models_and_key() {
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        cfg.voice_local.local.endpoint = "http://nas.lan:9000/v1".into();
        cfg.voice_local.local.api_key = Some("sk-byo".into());
        cfg.voice_local.local.stt_model = "whisper-large-v3".into();
        cfg.voice_local.local.tts_model = "qwen3-tts".into();
        cfg.voice_local.local.tts_voice = "vivian".into();
        normalize_voice_local(&mut cfg);

        let tts = &cfg.generation.speech_providers["local"];
        assert_eq!(tts.base_url.as_deref(), Some("http://nas.lan:9000/v1"));
        assert_eq!(tts.api_key.as_deref(), Some("sk-byo"));
        assert_eq!(tts.models, vec!["qwen3-tts".to_string()]);
        assert_eq!(tts.defaults.voice.as_deref(), Some("vivian"));

        let stt = &cfg.generation.transcription_providers["local"];
        assert_eq!(stt.models, vec!["whisper-large-v3".to_string()]);
        assert!(stt.defaults.voice.is_none());
    }

    #[test]
    fn explicit_cloud_defaults_win() {
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        cfg.generation.default_speech_provider = Some("openai_tts".into());
        cfg.generation.speech_providers.insert(
            "openai_tts".into(),
            crate::GenerationProviderConfig::new("openai_tts"),
        );
        normalize_voice_local(&mut cfg);
        // Cloud default untouched — switching back to cloud is pure config.
        assert_eq!(
            cfg.generation.default_speech_provider.as_deref(),
            Some("openai_tts")
        );
        // Local entry still registered (per-channel override can still pick it).
        assert!(cfg.generation.speech_providers.contains_key("local"));
        // Transcription default was unset → filled with local.
        assert_eq!(
            cfg.generation.default_transcription_provider.as_deref(),
            Some("local")
        );
    }

    #[test]
    fn idempotent_and_reconciles_owned_local_entry() {
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        normalize_voice_local(&mut cfg);
        let mut user_entry = cfg.generation.speech_providers["local"].clone();
        user_entry.models = vec!["custom".into()];
        user_entry.timeout_seconds = Some(37);
        user_entry.enabled = false;
        cfg.generation
            .speech_providers
            .insert("local".into(), user_entry);
        cfg.voice_local.local.endpoint = "http://localhost:9000/v1".into();
        cfg.voice_local.local.api_key = Some("new-token".into());
        cfg.voice_local.local.tts_model = "new-tts".into();
        cfg.voice_local.local.stt_model = "new-stt".into();
        cfg.voice_local.local.tts_voice = "new-voice".into();
        cfg.voice_local.local.tts_format = "wav".into();
        normalize_voice_local(&mut cfg);
        normalize_voice_local(&mut cfg);
        let speech = &cfg.generation.speech_providers["local"];
        assert_eq!(speech.models, vec!["new-tts".to_string()]);
        assert_eq!(speech.timeout_seconds, Some(37));
        assert!(!speech.enabled);
        assert_eq!(speech.base_url.as_deref(), Some("http://localhost:9000/v1"));
        assert_eq!(speech.api_key.as_deref(), Some("new-token"));
        assert_eq!(speech.defaults.voice.as_deref(), Some("new-voice"));
        assert_eq!(speech.defaults.format.as_deref(), Some("wav"));
        let transcription = &cfg.generation.transcription_providers["local"];
        assert_eq!(transcription.models, vec!["new-stt".to_string()]);
        assert_eq!(transcription.base_url, speech.base_url);
        assert_eq!(transcription.api_key, speech.api_key);

        cfg.voice_local.local.api_key = None;
        cfg.voice_local.local.tts_model.clear();
        cfg.voice_local.local.stt_model.clear();
        cfg.voice_local.local.tts_voice.clear();
        cfg.voice_local.local.tts_format.clear();
        normalize_voice_local(&mut cfg);
        let speech = &cfg.generation.speech_providers["local"];
        assert_eq!(speech.api_key.as_deref(), Some(""));
        assert!(speech.models.is_empty());
        assert!(speech.defaults.voice.is_none());
        assert!(speech.defaults.format.is_none());
        assert!(cfg.generation.transcription_providers["local"]
            .models
            .is_empty());
    }

    #[test]
    fn preserves_an_independent_provider_using_the_local_key() {
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        let mut provider = crate::GenerationProviderConfig::new("openai");
        provider.base_url = Some("https://independent.example/v1".into());
        provider.models = vec!["independent-model".into()];
        cfg.generation
            .speech_providers
            .insert("local".into(), provider);
        normalize_voice_local(&mut cfg);
        let provider = &cfg.generation.speech_providers["local"];
        assert_eq!(provider.provider_type, "openai");
        assert_eq!(
            provider.base_url.as_deref(),
            Some("https://independent.example/v1")
        );
        assert_eq!(provider.models, vec!["independent-model".to_string()]);
    }

    #[test]
    fn disable_cleans_up_persisted_synthetic_state() {
        // Enable → normalize → disable → normalize: synthetic state is gone.
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        normalize_voice_local(&mut cfg);
        assert!(cfg.generation.speech_providers.contains_key("local"));
        assert!(cfg.generation.transcription_providers.contains_key("local"));

        cfg.voice_local.local.enabled = false;
        normalize_voice_local(&mut cfg);
        assert!(!cfg.generation.speech_providers.contains_key("local"));
        assert!(!cfg.generation.transcription_providers.contains_key("local"));
        assert!(cfg.generation.default_speech_provider.is_none());
        assert!(cfg.generation.default_transcription_provider.is_none());

        // An explicit cloud default set before the disable-normalize survives.
        let mut cfg = Config::default();
        cfg.voice_local.local.enabled = true;
        normalize_voice_local(&mut cfg);
        cfg.generation.default_speech_provider = Some("openai_tts".into());
        cfg.generation.speech_providers.insert(
            "openai_tts".into(),
            crate::GenerationProviderConfig::new("openai_tts"),
        );
        cfg.voice_local.local.enabled = false;
        normalize_voice_local(&mut cfg);
        assert_eq!(
            cfg.generation.default_speech_provider.as_deref(),
            Some("openai_tts")
        );
        assert!(cfg.generation.speech_providers.contains_key("openai_tts"));
        assert!(!cfg.generation.speech_providers.contains_key("local"));
    }

    #[test]
    fn voice_master_switch_preserves_existing_config_and_round_trips_disabled() {
        let existing: VoiceSection = toml::from_str("[local]\nenabled = false\n").unwrap();
        assert_eq!(
            toml::Value::try_from(existing).unwrap()["enabled"].as_bool(),
            Some(true)
        );

        let disabled: VoiceSection = toml::from_str("enabled = false\n").unwrap();
        assert_eq!(
            toml::Value::try_from(disabled).unwrap()["enabled"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn vocabulary_hint_is_none_when_unset_or_blank() {
        let mut v = VoiceSection::default();
        assert!(v.vocabulary_hint().is_none());
        v.vocabulary = vec![String::new(), "   ".into()];
        assert!(
            v.vocabulary_hint().is_none(),
            "blank terms must not produce an empty hint that still hits the wire"
        );
    }

    #[test]
    fn vocabulary_hint_joins_and_trims() {
        let v = VoiceSection {
            vocabulary: vec!["  Aleph ".into(), String::new(), "Leptos".into()],
            ..VoiceSection::default()
        };
        assert_eq!(v.vocabulary_hint().as_deref(), Some("Aleph, Leptos"));
    }

    #[test]
    fn vocabulary_hint_is_bounded_by_the_decoder_budget() {
        // Whisper's initial_prompt competes with the audio for decoder context;
        // terms past the ceiling are dropped whole, never truncated mid-word.
        let v = VoiceSection {
            vocabulary: (0..500).map(|i| format!("term{i:04}")).collect(),
            ..VoiceSection::default()
        };
        let hint = v.vocabulary_hint().expect("some terms fit");
        assert!(hint.chars().count() <= MAX_VOCABULARY_CHARS);
        assert!(
            hint.split(", ")
                .all(|t| t.starts_with("term") && t.len() == 8),
            "no partial term survived: {hint}"
        );
    }

    #[test]
    fn streaming_config_defaults_disabled_and_neutral() {
        let c: StreamingConfig = toml::from_str("").unwrap();
        assert!(!c.enabled);
        assert_eq!(c.provider, "deepgram"); // lingua-franca default protocol, NOT a vendor preference
    }

    #[test]
    fn streaming_config_accepts_self_hosted_endpoint() {
        let c: StreamingConfig = toml::from_str(
            "enabled = true\nprovider = \"whisperlive\"\nbase_url = \"ws://192.168.1.50:9090\"\n",
        )
        .unwrap();
        assert!(c.enabled);
        assert_eq!(c.base_url, "ws://192.168.1.50:9090");
    }

    #[test]
    fn toml_section_parses() {
        let toml = r#"
            [voice.local]
            enabled = true
            endpoint = "http://127.0.0.1:9876/v1"
            tts_voice = "zf_088"
        "#;
        #[derive(serde::Deserialize)]
        struct Wrap {
            voice: Voice,
        }
        #[derive(serde::Deserialize)]
        struct Voice {
            local: VoiceLocalConfig,
        }
        let w: Wrap = ::toml::from_str(toml).unwrap();
        assert!(w.voice.local.enabled);
        assert_eq!(w.voice.local.endpoint, "http://127.0.0.1:9876/v1");
        assert_eq!(w.voice.local.tts_voice, "zf_088");
        assert!(w.voice.local.api_key.is_none());
        // Unset model names stay empty = server default.
        assert_eq!(w.voice.local.stt_model, "");
        assert_eq!(w.voice.local.tts_format, "opus");
    }
}
