//! Deepgram `/v1/listen` streaming protocol adapter.
//! Covers Deepgram cloud AND self-hosted WhisperLiveKit (`/v1/listen` compat).

use super::{
    push_joined, StreamConfig, StreamFinish, StreamHandles, StreamingTarget, StreamingTranscriber,
    TranscriptDelta,
};
use aleph_protocol::panel_voice::VoiceStreamCompletion;
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::Uri, Message};
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;

/// Stateful normalizer: folds Deepgram `Results`/`UtteranceEnd` JSON messages
/// into the Aleph `{committed, interim}` model. Pure — no I/O, host-testable.
#[derive(Default)]
pub struct DeepgramDecoder {
    committed: String,
}

impl DeepgramDecoder {
    /// Returns `None` for non-transcript / empty messages.
    pub fn push(&mut self, msg: &serde_json::Value) -> Option<TranscriptDelta> {
        match msg.get("type").and_then(|t| t.as_str()) {
            Some("UtteranceEnd") => Some(TranscriptDelta {
                committed: self.committed.clone(),
                utterance_end: true,
                ..TranscriptDelta::default()
            }),
            Some("Results") | None => {
                let is_final = msg
                    .get("is_final")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let text = msg
                    .pointer("/channel/alternatives/0/transcript")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    return None;
                }
                if is_final {
                    // ASCII-boundary join: EN finals still join as words, CJK
                    // finals no longer get the agent-visible stray spaces.
                    push_joined(&mut self.committed, text);
                    Some(TranscriptDelta {
                        committed: self.committed.clone(),
                        ..TranscriptDelta::default()
                    })
                } else {
                    // Hold back replacement glyphs from an interim that split a
                    // multibyte char mid-decode (committed is final by contract).
                    Some(TranscriptDelta {
                        interim: text.chars().filter(|c| *c != '\u{FFFD}').collect(),
                        committed: self.committed.clone(),
                        ..TranscriptDelta::default()
                    })
                }
            }
            _ => None,
        }
    }
}

/// WS-connecting adapter speaking the Deepgram `/v1/listen` protocol.
pub struct DeepgramStream {
    target: StreamingTarget,
}

impl DeepgramStream {
    #[must_use]
    pub fn new(target: StreamingTarget) -> Self {
        Self { target }
    }
}

/// Build the `/v1/listen` URL (pure, so the wire shape is host-testable).
///
/// `interim_results=true&utterance_end_ms=1000` so the server emits BOTH
/// interim and final + UtteranceEnd.
///
/// `endpointing=false` is explicit for two reasons. Aleph never consumes
/// `speech_final` (the Panel VAD is the authoritative turn boundary;
/// backend signals are advisory), so disabling endpointing costs nothing on
/// Deepgram cloud. And since WhisperLiveKit 0.2.26 (#419) the compat layer
/// *validates* query parameters: an omitted `endpointing` defaults to 10 ms,
/// which the server rejects outright when it runs with `--no-vac` — the
/// session would be refused before a single frame flowed. Pinning `false`
/// keeps the handshake legal under both VAC configurations.
fn build_listen_url(
    base_url: &str,
    sample_rate: u32,
    language: Option<&str>,
    model: &str,
) -> String {
    let host = base_url
        .trim_end_matches('/')
        .replace("https://", "wss://")
        .replace("http://", "ws://");
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("encoding", "linear16")
        .append_pair("sample_rate", &sample_rate.to_string())
        .append_pair("channels", "1")
        .append_pair("interim_results", "true")
        .append_pair("utterance_end_ms", "1000")
        .append_pair("endpointing", "false");
    if let Some(lang) = language.filter(|lang| !lang.is_empty()) {
        query.append_pair("language", lang);
    }
    let model = model.trim();
    if !model.is_empty() {
        query.append_pair("model", model);
    }
    format!("{host}/v1/listen?{}", query.finish())
}

fn can_confirm(target: &StreamingTarget, endpoint: &Uri) -> bool {
    let model = target.model.trim();
    let nova = matches!(model, "nova-2" | "nova-3")
        || model.starts_with("nova-2-")
        || model.starts_with("nova-3-");
    target.provider.trim().eq_ignore_ascii_case("deepgram")
        && nova
        && endpoint.scheme_str() == Some("wss")
        && endpoint.host() == Some("api.deepgram.com")
        && endpoint.port_u16().is_none_or(|port| port == 443)
        && endpoint.path() == "/v1/listen"
        && endpoint
            .authority()
            .is_some_and(|authority| !authority.as_str().contains('@'))
        && endpoint.query().is_some_and(|query| {
            let mut models =
                url::form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| key == "model");
            models.next().is_some_and(|(_, value)| value == model) && models.next().is_none()
        })
}

#[async_trait]
impl StreamingTranscriber for DeepgramStream {
    async fn open(&self, cfg: StreamConfig) -> anyhow::Result<StreamHandles> {
        let lang = cfg
            .language
            .or_else(|| self.target.language.clone())
            .unwrap_or_default();
        let url = build_listen_url(
            &self.target.base_url,
            cfg.sample_rate,
            Some(lang.as_str()),
            &self.target.model,
        );

        let mut req = url.into_client_request()?;
        if !self.target.api_key.is_empty() {
            req.headers_mut().insert(
                "Authorization",
                format!("Token {}", self.target.api_key).parse()?,
            );
        }
        let supports_finish = can_confirm(&self.target, req.uri());
        let (ws, _) = tokio_tungstenite::connect_async(req).await?;
        Ok(bridge(ws, supports_finish))
    }
}

fn bridge<S>(socket: WebSocketStream<S>, supports_finish: bool) -> StreamHandles
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let (delta_tx, delta_rx) = mpsc::channel::<TranscriptDelta>(64);
    let (finish_tx, mut finish_rx) = oneshot::channel();
    let (completed_tx, completed_rx) = oneshot::channel();
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    tokio::spawn(async move {
        let (mut sink, mut stream) = socket.split();
        let run = async {
            let mut decoder = DeepgramDecoder::default();
            let mut request_id = None::<String>;
            let mut finishing = false;
            loop {
                tokio::select! {
                    frame = audio_rx.recv(), if !finishing => match frame {
                        Some(bytes) => {
                            if sink.send(Message::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            if sink.send(Message::Text(r#"{"type":"CloseStream"}"#.into())).await.is_err() {
                                break;
                            }
                            if !supports_finish || finish_rx.try_recv().is_err() {
                                break;
                            }
                            finishing = true;
                        }
                    },
                    message = stream.next() => match message {
                        Some(Ok(Message::Text(text))) => {
                            let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_str()) else {
                                continue;
                            };
                            if value["type"] == "Results" {
                                if let Some(id) = value.pointer("/metadata/request_id").and_then(serde_json::Value::as_str) {
                                    if request_id.as_deref().is_some_and(|old| old != id) {
                                        break;
                                    }
                                    request_id.get_or_insert_with(|| id.to_owned());
                                }
                            }
                            if finishing && is_terminal_metadata(&value, request_id.as_deref()) {
                                let text: String = decoder.committed.chars().filter(|c| *c != '\u{FFFD}').collect();
                                let text = text.trim();
                                return if text.is_empty() {
                                    VoiceStreamCompletion::Empty
                                } else {
                                    VoiceStreamCompletion::Confirmed { text: text.to_owned() }
                                };
                            }
                            if let Some(delta) = decoder.push(&value) {
                                if delta_tx.send(delta).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    }
                }
            }
            VoiceStreamCompletion::Failed
        };
        tokio::select! {
            biased;
            () = stop.cancelled() => {}
            outcome = run => { let _ = completed_tx.send(outcome); }
        }
    });
    StreamHandles {
        audio_tx,
        delta_rx,
        finish: supports_finish.then_some(StreamFinish {
            request: finish_tx,
            result: completed_rx,
        }),
        cancellation,
    }
}

fn is_terminal_metadata(value: &serde_json::Value, expected_id: Option<&str>) -> bool {
    value["type"] == "Metadata"
        && value["duration"]
            .as_f64()
            .is_some_and(|duration| duration >= 0.0)
        && value["request_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && expected_id.is_none_or(|expected| id == expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results(is_final: bool, transcript: &str) -> serde_json::Value {
        serde_json::json!({
            "type": "Results",
            "is_final": is_final,
            "channel": { "alternatives": [ { "transcript": transcript } ] }
        })
    }

    #[test]
    fn final_result_accumulates_into_committed() {
        let mut dec = DeepgramDecoder::default();
        let d = dec.push(&results(true, "你好")).unwrap();
        assert_eq!(d.committed, "你好");
        assert_eq!(d.interim, "");
        // CJK finals concatenate without the space-join that polluted the
        // agent-visible transcript ("hello world" read as odd spacing).
        let d = dec.push(&results(true, "世界")).unwrap();
        assert_eq!(d.committed, "你好世界");
    }

    #[test]
    fn english_finals_still_join_with_spaces() {
        let mut dec = DeepgramDecoder::default();
        let _ = dec.push(&results(true, "Hello there."));
        let d = dec.push(&results(true, "How are you")).unwrap();
        assert_eq!(d.committed, "Hello there. How are you");
    }

    #[test]
    fn interim_replacement_glyphs_are_held_back() {
        let mut dec = DeepgramDecoder::default();
        let d = dec.push(&results(false, "你\u{FFFD}好")).unwrap();
        assert_eq!(d.interim, "你好");
    }

    #[test]
    fn interim_result_is_floating_not_committed() {
        let mut dec = DeepgramDecoder::default();
        let _ = dec.push(&results(true, "你好"));
        let d = dec.push(&results(false, "世")).unwrap();
        assert_eq!(d.committed, "你好");
        assert_eq!(d.interim, "世");
    }

    #[test]
    fn utterance_end_message_sets_flag() {
        let mut dec = DeepgramDecoder::default();
        let msg = serde_json::json!({ "type": "UtteranceEnd", "last_word_end": 3.4 });
        let d = dec.push(&msg).unwrap();
        assert!(d.utterance_end);
    }

    #[test]
    fn empty_transcript_interim_is_ignored() {
        let mut dec = DeepgramDecoder::default();
        assert!(dec.push(&results(false, "")).is_none());
    }

    // -----------------------------------------------------------------------
    // Empty-bytes defense pin (2026-08-16 round)
    //
    // The interim-empty case (`empty_transcript_interim_is_ignored`) was
    // already covered. The two cases below exercise the alternatives-array
    // path and the full-final-results envelope so future edits to the
    // decoder cannot regress the defense.
    // -----------------------------------------------------------------------

    #[test]
    fn empty_final_transcript_emits_no_delta() {
        let mut dec = DeepgramDecoder::default();
        // `is_final: true` + empty transcript is the same shape as the
        // interim case but on the committed path — must still produce no delta.
        assert!(dec.push(&results(true, "")).is_none());
    }

    #[test]
    fn empty_channel_alternatives_emits_no_delta() {
        let mut dec = DeepgramDecoder::default();
        let v = serde_json::json!({
            "type": "Results",
            "is_final": true,
            "channel": { "alternatives": [] }
        });
        assert!(dec.push(&v).is_none());
    }

    // -----------------------------------------------------------------------
    // Wire-URL contract (2026-08-27 round-4, WLK #419 semantics)
    // -----------------------------------------------------------------------

    #[test]
    fn listen_url_carries_the_full_handshake_contract() {
        let url = build_listen_url("https://api.deepgram.com", 16_000, Some("zh"), "nova-3");
        assert!(url.starts_with("wss://api.deepgram.com/v1/listen?"));
        for needle in [
            "encoding=linear16",
            "sample_rate=16000",
            "channels=1",
            "interim_results=true",
            "utterance_end_ms=1000",
            // Explicitly off: Aleph's Panel VAD owns turn boundaries, and WLK
            // ≥0.2.26 rejects the 10 ms default when the server runs --no-vac.
            "endpointing=false",
            "language=zh",
            "model=nova-3",
        ] {
            assert!(url.contains(needle), "missing {needle} in {url}");
        }
    }

    #[test]
    fn only_official_nova_v1_can_confirm() {
        let mut target = StreamingTarget {
            provider: "deepgram".into(),
            base_url: "https://api.deepgram.com".into(),
            api_key: String::new(),
            model: "nova-3".into(),
            language: None,
            vocabulary: String::new(),
        };
        let official: Uri = build_listen_url(&target.base_url, 16_000, None, &target.model)
            .parse()
            .unwrap();
        assert!(can_confirm(&target, &official));
        for endpoint in [
            "ws://api.deepgram.com/v1/listen?model=nova-3",
            "wss://api.deepgram.com:8443/v1/listen?model=nova-3",
            "wss://api.deepgram.com.example.org/v1/listen?model=nova-3",
            "wss://api.deepgram.com/v2/listen?model=nova-3",
            "wss://api.deepgram.com/v1/listen?model=nova-3&model=base",
            "wss://localhost/v1/listen?model=nova-3",
        ] {
            assert!(
                !can_confirm(&target, &endpoint.parse().unwrap()),
                "{endpoint}"
            );
        }
        target.provider = "whisperlivekit".into();
        assert!(!can_confirm(&target, &official));
        target.provider = "deepgram".into();
        target.model = "flux-general-en".into();
        assert!(!can_confirm(&target, &official));
    }

    #[tokio::test]
    async fn bridge_drains_pcm_and_waits_for_metadata_after_late_finals() {
        let (client, server) = tokio::io::duplex(8192);
        use tokio_tungstenite::tungstenite::protocol::Role;
        let socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut provider = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let StreamHandles {
            audio_tx,
            mut delta_rx,
            finish,
            cancellation,
        } = bridge(socket, true);
        let _release = cancellation.drop_guard();
        let StreamFinish {
            request,
            mut result,
        } = finish.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            audio_tx.send(vec![1, 2]).await.unwrap();
            audio_tx.send(vec![3, 4]).await.unwrap();
            request.send(()).unwrap();
            drop(audio_tx);
            assert_eq!(
                provider.next().await.unwrap().unwrap(),
                Message::Binary(vec![1, 2].into())
            );
            assert_eq!(
                provider.next().await.unwrap().unwrap(),
                Message::Binary(vec![3, 4].into())
            );
            assert_eq!(
                provider.next().await.unwrap().unwrap(),
                Message::Text(r#"{"type":"CloseStream"}"#.into())
            );
            for (final_segment, text) in [(true, "first"), (false, "guess"), (true, "last")] {
                let mut message = results(final_segment, text);
                message["metadata"]["request_id"] = serde_json::json!("session");
                provider
                    .send(Message::Text(message.to_string().into()))
                    .await
                    .unwrap();
                assert!(delta_rx.recv().await.is_some());
            }
            assert_eq!(result.try_recv(), Err(oneshot::error::TryRecvError::Empty));
            let metadata =
                serde_json::json!({"type":"Metadata", "request_id":"session", "duration":0.000125});
            provider
                .send(Message::Text(metadata.to_string().into()))
                .await
                .unwrap();
            assert_eq!(
                result.await.unwrap(),
                VoiceStreamCompletion::Confirmed {
                    text: "first last".into()
                }
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn close_without_metadata_cannot_confirm_even_with_final_text() {
        let (client, server) = tokio::io::duplex(8192);
        use tokio_tungstenite::tungstenite::protocol::Role;
        let socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut provider = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let StreamHandles {
            audio_tx,
            mut delta_rx,
            finish,
            cancellation,
        } = bridge(socket, true);
        let _release = cancellation.drop_guard();
        let StreamFinish { request, result } = finish.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            request.send(()).unwrap();
            drop(audio_tx);
            assert_eq!(
                provider.next().await.unwrap().unwrap(),
                Message::Text(r#"{"type":"CloseStream"}"#.into())
            );
            provider
                .send(Message::Text(results(true, "partial").to_string().into()))
                .await
                .unwrap();
            assert_eq!(delta_rx.recv().await.unwrap().committed, "partial");
            provider.send(Message::Close(None)).await.unwrap();
            assert_eq!(result.await.unwrap(), VoiceStreamCompletion::Failed);
        })
        .await
        .unwrap();
    }

    #[test]
    fn listen_url_omits_empty_language_and_model() {
        let url = build_listen_url("http://127.0.0.1:8000/", 16_000, Some(""), "  ");
        assert!(url.starts_with("ws://127.0.0.1:8000/v1/listen?"));
        assert!(
            !url.contains("language="),
            "empty language must not ride the wire: {url}"
        );
        assert!(
            !url.contains("model="),
            "blank model must not ride the wire: {url}"
        );
        // No language at all behaves like an empty one.
        let url = build_listen_url("http://h:1", 16_000, None, "");
        assert!(!url.contains("language="));
    }
}
