mod deepgram;
mod whisperlive;

use aleph_voice_provider_ipc::*;

/// Append `next` to an accumulating committed transcript, inserting a space
/// only across an ASCII boundary (see [`aleph_protocol::voice_text`]). Shared
/// by both decoders so EN finals join as words while CJK text never gains
/// stray spaces.
pub(crate) fn push_joined(committed: &mut String, next: &str) {
    if aleph_protocol::voice_text::join_needs_space(committed, next) {
        committed.push(' ');
    }
    committed.push_str(next);
}

/// Which vendor wire protocol an adapter speaks.
pub enum StreamingProvider {
    Deepgram,
    WhisperLive,
}

/// Map a provider string to its wire protocol. Unknown values fall back to the
/// Deepgram `/v1/listen` protocol (the lingua franca; WhisperLiveKit speaks it)
/// — but loudly, so a typo'd `provider = "whisperliv"` doesn't silently speak
/// the wrong dialect at a WhisperLive server.
#[must_use]
pub fn classify_provider(provider: &str) -> StreamingProvider {
    match provider.trim().to_ascii_lowercase().as_str() {
        "whisperlive" => StreamingProvider::WhisperLive,
        "deepgram" | "whisperlivekit" | "" => StreamingProvider::Deepgram,
        other => {
            tracing::warn!(
                provider = %other,
                "unknown [voice.streaming] provider — falling back to the Deepgram /v1/listen dialect"
            );
            StreamingProvider::Deepgram
        }
    }
}

/// Build the adapter for a resolved target. Construction is cheap and infallible;
/// the network connection happens lazily in [`StreamingTranscriber::open`].
#[must_use]
pub fn build_transcriber(t: StreamingTarget) -> Box<dyn StreamingTranscriber> {
    match classify_provider(&t.provider) {
        StreamingProvider::Deepgram => Box::new(deepgram::DeepgramStream::new(t)),
        StreamingProvider::WhisperLive => Box::new(whisperlive::WhisperLiveStream::new(t)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_delta_committed_only_serializes_snake_case() {
        let d = TranscriptDelta {
            committed: "你好".into(),
            ..TranscriptDelta::default()
        };
        let j = serde_json::to_value(&d).unwrap();
        assert_eq!(j["committed"], "你好");
        assert_eq!(j["interim"], "");
        assert_eq!(j["utterance_end"], false);
        // The error field is elided from the wire unless set.
        assert!(j.get("error").is_none());
    }

    #[test]
    fn push_joined_spaces_ascii_but_not_cjk() {
        let mut s = String::new();
        push_joined(&mut s, "Hello there.");
        push_joined(&mut s, "How are you");
        assert_eq!(s, "Hello there. How are you");
        let mut z = String::new();
        push_joined(&mut z, "你好");
        push_joined(&mut z, "世界");
        assert_eq!(z, "你好世界");
    }

    #[test]
    fn stream_config_defaults_to_16k() {
        let c = StreamConfig::new(None);
        assert_eq!(c.sample_rate, 16_000);
        assert!(c.language.is_none());
    }

    #[test]
    fn build_transcriber_picks_adapter_by_provider() {
        let cfg = StreamingTarget {
            provider: "whisperlive".into(),
            base_url: "ws://127.0.0.1:9090".into(),
            api_key: String::new(),
            language: None,
            model: String::new(),
            vocabulary: String::new(),
        };
        assert!(matches!(
            classify_provider(&cfg.provider),
            StreamingProvider::WhisperLive
        ));
        let cfg2 = StreamingTarget {
            provider: "deepgram".into(),
            base_url: "wss://api.deepgram.com".into(),
            api_key: "k".into(),
            language: None,
            model: String::new(),
            vocabulary: String::new(),
        };
        assert!(matches!(
            classify_provider(&cfg2.provider),
            StreamingProvider::Deepgram
        ));
        // unknown defaults to deepgram (the lingua-franca protocol)
        assert!(matches!(
            classify_provider("mystery"),
            StreamingProvider::Deepgram
        ));
    }

    #[tokio::test]
    #[ignore = "needs a live WhisperLiveKit at WL_URL; run manually"]
    async fn deepgram_adapter_round_trips_against_whisperlivekit() {
        let url = std::env::var("WL_URL").unwrap(); // e.g. ws://127.0.0.1:8000
        let t = StreamingTarget {
            provider: "deepgram".into(),
            base_url: url,
            api_key: String::new(),
            language: Some("zh".into()),
            model: String::new(),
            vocabulary: String::new(),
        };
        let tr = build_transcriber(t);
        let mut h = tr.open(StreamConfig::new(Some("zh".into()))).await.unwrap();
        h.audio_tx.send(vec![0u8; 32_000]).await.unwrap();
        drop(h.audio_tx);
        let _ = h.delta_rx.recv().await;
    }
}
