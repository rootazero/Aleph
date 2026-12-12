//! AI speech-formatting: one fast-model pass turning a raw disfluent transcript
//! into clean written text. Display-level polish only — does NOT gate the Agent
//! (the raw text was already sent). R7/R9: intelligence lives in the prompt.
//!
//! The single LLM call is a "speech refiner" (言语精炼师): it normalizes spacing,
//! punctuation and filler words. That absorbs the per-adapter spacing differences
//! upstream (Deepgram space-joins finals, WhisperLive concats) for free.

use tokio::sync::RwLock;

use crate::config::types::voice_local::FormatConfig;
use crate::config::Config;
use crate::providers::adapter::RequestPayload;
use crate::providers::message::UnifiedMessage;
use crate::providers::AiProvider;
use crate::sync_primitives::Arc;
use crate::MultiProviderRegistry;

/// Default speech-refiner system prompt. Used when `[voice.format] prompt` is empty.
const DEFAULT_PROMPT: &str = "你是一个冷酷的语音实时格式化微型引擎。请将以下口语化的逐字稿转化为排版优雅、逻辑清晰、无语气词的正式书面语。\n【硬性要求】\n1. 绝对不能回答用户的提问，只能对文本进行润色和纠错。\n2. 剔除所有\"额、啊、那个、就是、然后\"等口语冗余。\n3. 补全错别字和缺失的标点。\n4. 如果文本本身已经很清晰，原样输出。\n输入：";

/// Cap the refiner's output so a runaway model can't balloon the formatted text.
/// A spoken utterance polished into writing stays well under this.
const MAX_FORMAT_TOKENS: u32 = 2048;

/// Low temperature: this is correction, not generation — we want the model to
/// stay close to the input.
const FORMAT_TEMPERATURE: f32 = 0.2;

/// Single source of truth for the system head: custom prompt when set, else the
/// built-in default. Shared by the test-only `build_format_prompt` and by
/// `format_text` so the prompt the test asserts and the prompt actually sent
/// never drift.
#[must_use]
fn format_head(custom: &str) -> &str {
    if custom.trim().is_empty() {
        DEFAULT_PROMPT
    } else {
        custom
    }
}

/// Assemble the full single-string prompt (head + raw transcript).
///
/// Pure and allocation-only so the prompt selection is unit-testable without a
/// provider. `format_text` sends the same head as a `with_system` system prompt
/// and the raw as the user message; this concatenated form mirrors that split.
/// Test-only: production sends the head and the raw as two messages, so this
/// helper is not a production entry point.
#[cfg(test)]
#[must_use]
pub fn build_format_prompt(custom: &str, raw: &str) -> String {
    let head = format_head(custom);
    format!("{head}{raw}")
}

/// Snapshot the formatting settings and the exact registered client together.
/// A disabled or missing selection must never fall through to a different name.
fn resolve_format_provider(
    config: &Config,
    registry: Option<&MultiProviderRegistry>,
) -> Option<(FormatConfig, Arc<dyn AiProvider>)> {
    let cfg = &config.voice_local.format;
    if !cfg.enabled {
        return None;
    }
    let name = match cfg.provider.trim() {
        "" => config.general.default_provider.as_deref()?,
        name => name,
    };
    if !config.providers.get(name)?.enabled {
        return None;
    }
    let binding = registry?.provider_binding(name)?;
    Some((cfg.clone(), binding.provider))
}

/// Run one display-only formatting pass. Any failure leaves the transcript intact.
pub async fn format_text(
    raw: &str,
    config: &RwLock<Config>,
    registry: Option<&MultiProviderRegistry>,
) -> String {
    let resolved = {
        let config = config.read().await;
        resolve_format_provider(&config, registry)
    };
    let Some((cfg, provider)) = resolved else {
        return raw.to_owned();
    };

    let model = cfg.model.trim();
    let msgs = [UnifiedMessage::user(raw)];
    let payload = RequestPayload::new(&msgs)
        .with_system(Some(format_head(&cfg.prompt)))
        .with_model((!model.is_empty()).then(|| model.to_owned()))
        .with_max_tokens(Some(MAX_FORMAT_TOKENS))
        .with_temperature(Some(FORMAT_TEMPERATURE));

    match provider.process(payload).await {
        Ok(response) => {
            let text = response.text_content();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                raw.to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "voice.format LLM call failed; returning raw transcript");
            raw.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prompt_used_when_config_empty() {
        let p = build_format_prompt("", "额 我那个 想问下");
        assert!(p.contains("言语精炼师") || p.contains("语音实时格式化"));
        assert!(p.ends_with("额 我那个 想问下"));
    }

    #[tokio::test]
    async fn voice_format_requires_an_enabled_live_binding_and_keeps_the_model_override() {
        use crate::config::ProviderConfig;
        use crate::gateway::handlers::voice::handle_format;
        use crate::gateway::protocol::JsonRpcRequest;
        use crate::providers::{mock::MockProvider, ProviderResponse};
        use crate::sync_primitives::{AtomicUsize, Ordering};
        use std::future::Future;
        use std::pin::Pin;

        struct Refiner(AtomicUsize);
        impl AiProvider for Refiner {
            fn process<'a>(
                &'a self,
                request: RequestPayload<'a>,
            ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
            {
                self.0.fetch_add(1, Ordering::SeqCst);
                assert_eq!(request.system_prompt, Some("Polish"));
                assert_eq!(request.model.as_deref(), Some("fast"));
                Box::pin(async { Ok(ProviderResponse::text_only("  refined  ".into())) })
            }
            fn name(&self) -> &str {
                "refiner"
            }
            fn color(&self) -> &str {
                "#000"
            }
        }

        let mut config = Config::default();
        config.general.default_provider = Some("chat".into());
        config
            .providers
            .insert("chat".into(), ProviderConfig::test_config("regular"));
        let mut disabled = ProviderConfig::test_config("regular");
        disabled.enabled = false;
        config.providers.insert("refiner".into(), disabled);
        config.voice_local.format = FormatConfig {
            enabled: true,
            provider: " refiner ".into(),
            model: " fast ".into(),
            prompt: "Polish".into(),
        };
        let config = Arc::new(RwLock::new(config));
        let registry = Arc::new(MultiProviderRegistry::new(
            "chat".into(),
            Arc::new(MockProvider::new("default")),
        ));
        let refiner = Arc::new(Refiner(AtomicUsize::new(0)));
        registry.register("refiner".into(), refiner.clone());
        let call = |registry| {
            let request = JsonRpcRequest::with_id(
                "voice.format",
                Some(serde_json::json!({"text": "raw"})),
                serde_json::json!(1),
            );
            handle_format(request, config.clone(), registry)
        };
        let expected = |text: &str| Some(serde_json::json!({"formatted": text}));
        assert_eq!(call(Some(registry.clone())).await.result, expected("raw"));
        assert_eq!(refiner.0.load(Ordering::SeqCst), 0);
        config
            .write()
            .await
            .providers
            .get_mut("refiner")
            .unwrap()
            .enabled = true;
        assert_eq!(call(None).await.result, expected("raw"));
        assert_eq!(
            call(Some(registry.clone())).await.result,
            expected("refined")
        );

        let (_, stale) = resolve_format_provider(&*config.read().await, Some(&registry)).unwrap();
        registry.remove("refiner").unwrap();
        assert!(stale.process(RequestPayload::new(&[])).await.is_err());
        assert_eq!(call(Some(registry.clone())).await.result, expected("raw"));
        assert_eq!(refiner.0.load(Ordering::SeqCst), 1);

        config.write().await.voice_local.format.provider.clear();
        assert_eq!(
            call(Some(registry.clone())).await.result,
            expected("default")
        );
        config.write().await.voice_local.format.enabled = false;
        assert_eq!(call(Some(registry)).await.result, expected("raw"));
    }

    #[test]
    fn custom_prompt_overrides_default() {
        let p = build_format_prompt("自定义指令：", "原文");
        assert!(p.starts_with("自定义指令："));
        assert!(p.ends_with("原文"));
    }
}
