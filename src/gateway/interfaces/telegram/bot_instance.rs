use super::access::AccessController;
use super::config_resolver::ResolvedConfig;
use super::config_v2::TelegramAccountConfig;
use super::offset::OffsetTracker;
use crate::sync_primitives::Arc;
use reqwest_legacy as reqwest;
use teloxide::Bot;
use tokio::sync::oneshot;

fn create_bot_with_proxy(token: &str, proxy_url: Option<&str>) -> Bot {
    let builder = || {
        let ordinary = reqwest::redirect::Policy::default();
        teloxide::net::default_reqwest_settings().redirect(reqwest::redirect::Policy::custom(
            move |attempt| {
                if crate::event::global_bus::delivery_requires_source() {
                    attempt.error("redirect refused during guarded delivery")
                } else {
                    ordinary.redirect(attempt)
                }
            },
        ))
    };
    if let Some(url) = proxy_url.filter(|url| !url.is_empty()) {
        match reqwest::Proxy::all(url).and_then(|proxy| builder().proxy(proxy).build()) {
            Ok(client) => return Bot::with_client(token, client),
            Err(error) => {
                tracing::warn!(%error, "Telegram proxy setup failed; falling back to direct connection")
            }
        }
    }
    Bot::with_client(token, builder().build().expect("Telegram HTTP client"))
}

// Teloxide decodes JSON even for a 3xx response without a Location header.
// A guarded delivery needs both the HTTP status and a matching message receipt.
pub(super) async fn guarded_message<R>(
    bot: &Bot,
    request: R,
    (chat, topic): (teloxide::types::ChatId, Option<i32>),
    edit: Option<teloxide::types::MessageId>,
) -> Option<teloxide::types::Message>
where
    R: teloxide::requests::HasPayload,
    R::Payload: teloxide::requests::Payload<Output = teloxide::types::Message> + serde::Serialize,
{
    use teloxide::requests::Payload;
    let post = guarded_post(bot, R::Payload::NAME)?;
    let mut raw = receipt::<serde_json::Value>(post.json(request.payload_ref())).await?;
    let field = if R::Payload::NAME == teloxide::payloads::EditMessageReplyMarkup::NAME {
        // Telegram mirrors an animation as a document for older clients.
        if let Some(animation) = raw.get_mut("animation") {
            // Teloxide's optional MIME deserializer needs an explicit null when omitted.
            animation
                .as_object_mut()?
                .entry("mime_type")
                .or_insert(serde_json::Value::Null);
        }
        if raw.get("animation").is_some() && raw.get("document").is_some() {
            let document = raw.as_object_mut()?.remove("document")?;
            for key in ["file_id", "file_unique_id"] {
                let id = document.get(key)?.as_str()?;
                if id.is_empty() || raw["animation"][key].as_str()? != id {
                    return None;
                }
            }
        }
        [
            "text",
            "photo",
            "sticker",
            "animation",
            "video_note",
            "video",
            "voice",
            "document",
        ]
        .into_iter()
        .find(|key| raw.get(*key).is_some())?
    } else {
        "text"
    };
    let result = content_receipt(raw, field)?;
    (matches_route(&result, chat, topic) && edit.is_none_or(|id| result.id == id)).then_some(result)
}

fn guarded_post(bot: &Bot, method: &str) -> Option<reqwest::RequestBuilder> {
    if !crate::event::global_bus::delivery_requires_source() {
        return None;
    }
    let mut url = bot.api_url();
    url.path_segments_mut()
        .ok()?
        .push(&format!("bot{}", bot.token()))
        .push(method);
    Some(bot.client().post(url))
}

async fn receipt<T: serde::de::DeserializeOwned>(post: reqwest::RequestBuilder) -> Option<T> {
    #[derive(serde::Deserialize)]
    struct Receipt<T> {
        ok: bool,
        result: T,
    }
    let response = post.send().await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let Receipt { ok, result } = response.json().await.ok()?;
    ok.then_some(result)
}

fn matches_route(
    result: &teloxide::types::Message,
    chat: teloxide::types::ChatId,
    topic: Option<i32>,
) -> bool {
    // Telegram may omit the thread id for the General topic.
    let returned_topic = result.thread_id.map(|teloxide::types::ThreadId(id)| id.0);
    result.chat.id == chat && returned_topic.unwrap_or(1) == topic.unwrap_or(1) && result.id.0 > 0
}

fn content_receipt(value: serde_json::Value, expected: &str) -> Option<teloxide::types::Message> {
    // The SDK's untagged enum accepts the first matching variant and drops conflicting fields.
    const METADATA: &[&str] = &[
        "message_id",
        "message_thread_id",
        "direct_messages_topic",
        "from",
        "sender_chat",
        "sender_boost_count",
        "sender_business_bot",
        "date",
        "business_connection_id",
        "chat",
        "is_topic_message",
        "reply_to_message",
        "external_reply",
        "quote",
        "reply_to_story",
        "via_bot",
        "edit_date",
        "has_protected_content",
        "is_from_offline",
        "author_signature",
        "reply_markup",
    ];
    let attributes = match expected {
        "text" => &["entities", "link_preview_options"][..],
        _ => &[
            "caption",
            "caption_entities",
            "media_group_id",
            "has_media_spoiler",
            "show_caption_above_media",
        ][..],
    };
    let fields = value.as_object()?;
    if !fields.contains_key(expected)
        || fields.keys().any(|key| {
            key != expected
                && !METADATA.contains(&key.as_str())
                && !attributes.contains(&key.as_str())
        })
    {
        return None;
    }
    let result: teloxide::types::Message = serde_json::from_value(value).ok()?;
    let matches_kind = match expected {
        "text" => result.text().is_some_and(|text| !text.is_empty()),
        "photo" => result.photo().is_some_and(|sizes| !sizes.is_empty()),
        "sticker" => result.sticker().is_some(),
        "animation" => result.animation().is_some(),
        "video_note" => result.video_note().is_some(),
        "video" => result.video().is_some(),
        "voice" => result.voice().is_some(),
        "document" => result.document().is_some(),
        _ => false,
    };
    matches_kind.then_some(result)
}

pub(super) async fn guarded_media(
    bot: &Bot,
    (chat, topic): (teloxide::types::ChatId, Option<i32>),
    (method, field): (&str, &str),
    files: &[&crate::gateway::channel::Attachment],
) -> Option<i64> {
    use reqwest::multipart::{Form, Part};
    let post = guarded_post(bot, method)?;
    let mut form = Form::new().text("chat_id", chat.0.to_string());
    if let Some(tid) = topic.filter(|id| *id != 1) {
        form = form.text("message_thread_id", tid.to_string());
    }
    let album = match (field, files.len()) {
        ("media", 2..=10) => true,
        ("media", _) => return None,
        (_, 1) => false,
        _ => return None,
    };
    let mut media = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let name = if album {
            format!("photo{index}")
        } else {
            field.to_owned()
        };
        let part = if let Some(data) = &file.data {
            Some(Part::bytes(data.clone()).file_name("file"))
        } else if let Some(path) = &file.path {
            Some(Part::file(path).await.ok()?)
        } else {
            None
        };
        let value = if let Some(part) = part {
            form = form.part(name.clone(), part);
            format!("attach://{name}")
        } else {
            reqwest::Url::parse(file.url.as_deref()?).ok()?.to_string()
        };
        if album {
            media.push(serde_json::json!({"type":"photo", "media":value}));
        } else if file.data.is_none() && file.path.is_none() {
            // Telegram accepts a direct URL as a non-file field.
            form = form.text(name, value);
        }
    }
    if !album {
        let result = content_receipt(receipt(post.multipart(form)).await?, field)?;
        return matches_route(&result, chat, topic).then_some(result.id.0.into());
    }
    let form = form.text("media", serde_json::to_string(&media).ok()?);
    let results = receipt::<Vec<serde_json::Value>>(post.multipart(form))
        .await?
        .into_iter()
        .map(|value| content_receipt(value, "photo"))
        .collect::<Option<Vec<_>>>()?;
    let group = results.first()?.media_group_id()?;
    if group.0.is_empty() {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    if results.len() != files.len()
        || !results.iter().all(|result| {
            matches_route(result, chat, topic)
                && result.media_group_id() == Some(group)
                && ids.insert(result.id)
        })
    {
        return None;
    }
    Some(results.first()?.id.0.into())
}

pub struct BotInstance {
    pub account_id: String,
    pub bot: Bot,
    pub resolved_config: ResolvedConfig,
    /// Per-account access controller (SW-1): bound to this account's
    /// `account_id`, looks up `chat_id` / `thread_id` overrides per inbound.
    pub access: Arc<AccessController>,
    pub offset_tracker: Option<Arc<OffsetTracker>>,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
    /// Stops the per-account health probe. The probe task owns the receiver,
    /// so the sender has to be held here for `stop()` to reach it.
    pub health_shutdown_tx: Option<oneshot::Sender<()>>,
}

impl BotInstance {
    #[must_use]
    pub fn new(
        account: &TelegramAccountConfig,
        resolved_config: ResolvedConfig,
        access: Arc<AccessController>,
    ) -> Self {
        let bot = create_bot_with_proxy(&account.bot_token, account.proxy_url.as_deref());
        Self {
            account_id: account.id.clone(),
            bot,
            resolved_config,
            access,
            offset_tracker: None,
            shutdown_tx: None,
            health_shutdown_tx: None,
        }
    }

    pub fn set_offset_tracker(&mut self, tracker: Arc<OffsetTracker>) {
        self.offset_tracker = Some(tracker);
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn guarded_send_refuses_redirects_while_ordinary_delivery_follows() {
        use crate::event::global_bus::{DeliveryGuard, LiveDelivery};
        use std::sync::Arc;
        use teloxide::prelude::*;
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

        struct Active;
        impl DeliveryGuard for Active {
            fn submit(&self, send: Box<dyn FnOnce() + '_>) {
                send();
            }
        }
        let receipt = serde_json::json!({"ok":true, "result":{
            "message_id":42, "date":1700000000, "chat":{"id":123,"type":"private"}, "text":"message"
        }});
        let server = MockServer::start().await;
        let bot = super::create_bot_with_proxy("123:test", None)
            .set_api_url(server.uri().parse().unwrap());
        for (guarded, status, redirect) in [
            (true, 307, true),
            (false, 307, true),
            (true, 307, false),
            (true, 503, false),
            (true, 200, false),
        ] {
            server.reset().await;
            let mut response = ResponseTemplate::new(status).set_body_json(&receipt);
            if redirect {
                response = response.insert_header("location", "/redirect");
            }
            Mock::given(method("POST"))
                .respond_with(response)
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
                .mount(&server)
                .await;
            let send = async {
                let req = bot.send_message(ChatId(123), "message");
                if guarded {
                    super::guarded_message(&bot, req, (ChatId(123), None), None)
                        .await
                        .ok_or(())
                } else {
                    req.await.map_err(|_| ())
                }
            };
            let result = if guarded {
                LiveDelivery::new(Arc::new(Active)).run(send).await.unwrap()
            } else {
                send.await
            };
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), if guarded { 1 } else { 2 });
            assert_eq!(
                result.is_err(),
                guarded && status != 200,
                "HTTP {status}, Location={redirect}"
            );
        }
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
            .mount(&server)
            .await;
        use teloxide::types::MessageId;
        let delivery = LiveDelivery::new(Arc::new(Active));
        let chat = ChatId(123);
        let id = MessageId(42);
        let edit = bot.edit_message_text(chat, id, "edited");
        assert!(delivery
            .run(super::guarded_message(
                &bot,
                edit,
                (chat, Some(1)),
                Some(id)
            ))
            .await
            .unwrap()
            .is_some());
        let other = MessageId(43);
        let markup = bot.edit_message_reply_markup(chat, other);
        assert!(delivery
            .run(super::guarded_message(
                &bot,
                markup,
                (chat, None),
                Some(other)
            ))
            .await
            .unwrap()
            .is_none());
        let send = bot.send_message(ChatId(456), "wrong chat");
        assert!(delivery
            .run(super::guarded_message(
                &bot,
                send,
                (ChatId(456), None),
                None
            ))
            .await
            .unwrap()
            .is_none());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0]
            .url
            .path()
            .to_ascii_lowercase()
            .ends_with("/editmessagetext"));
        assert!(requests[1]
            .url
            .path()
            .to_ascii_lowercase()
            .ends_with("/editmessagereplymarkup"));
        server.reset().await;
        let mut photo = receipt.clone();
        photo["result"]["photo"] = serde_json::json!([{
            "file_id":"img", "file_unique_id":"image", "width":2, "height":2
        }]);
        let mut only_photo = photo.clone();
        only_photo["result"].as_object_mut().unwrap().remove("text");
        let mut empty = receipt.clone();
        empty["result"]["text"] = "".into();
        let mut missing = receipt.clone();
        missing["result"].as_object_mut().unwrap().remove("text");
        let mut migration = receipt.clone();
        migration["result"]["migrate_to_chat_id"] = (-1001234567890_i64).into();
        let mut title = receipt.clone();
        title["result"]["new_chat_title"] = "other".into();
        let mut unknown = receipt.clone();
        unknown["result"]["future_content"] = true.into();
        let mut animation = missing.clone();
        animation["result"]["animation"] = serde_json::json!({
            "file_id":"clip", "file_unique_id":"clip-key", "width":2, "height":2, "duration":1, "mime_type":"video/mp4"
        });
        animation["result"]["document"] = serde_json::json!({
            "file_id":"clip", "file_unique_id":"clip-key"
        });
        let mut no_mime = animation.clone();
        no_mime["result"]["animation"]
            .as_object_mut()
            .unwrap()
            .remove("mime_type");
        let mut unrelated = animation.clone();
        unrelated["result"]["document"]["file_unique_id"] = "other".into();
        for (response, valid) in [
            (&animation, true),
            (&no_mime, true),
            (&unrelated, false),
            (&receipt, true),
            (&only_photo, true),
            (&photo, false),
            (&migration, false),
            (&unknown, false),
            (&empty, false),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(response))
                .mount(&server)
                .await;
            let markup = bot.edit_message_reply_markup(chat, id);
            assert_eq!(
                delivery
                    .run(super::guarded_message(&bot, markup, (chat, None), Some(id)))
                    .await
                    .unwrap()
                    .is_some(),
                valid,
                "markup {response}"
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
        for invalid in [missing, only_photo, photo, empty, migration, title, unknown] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(&invalid))
                .mount(&server)
                .await;
            let send = bot.send_message(chat, "message");
            let edit = bot.edit_message_text(chat, id, "edited");
            assert!(
                delivery
                    .run(super::guarded_message(&bot, send, (chat, None), None))
                    .await
                    .unwrap()
                    .is_none(),
                "send {invalid}"
            );
            assert!(
                delivery
                    .run(super::guarded_message(&bot, edit, (chat, None), Some(id)))
                    .await
                    .unwrap()
                    .is_none(),
                "edit {invalid}"
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
        server.reset().await;
        let mut wrong_topic = receipt.clone();
        wrong_topic["result"]["message_thread_id"] = serde_json::json!(33);
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(wrong_topic))
            .mount(&server)
            .await;
        for topic in [None, Some(1), Some(32), Some(33)] {
            let edit = bot.edit_message_text(chat, id, "edited");
            let result = delivery
                .run(super::guarded_message(&bot, edit, (chat, topic), Some(id)))
                .await
                .unwrap();
            assert_eq!(result.is_some(), topic == Some(33), "topic {topic:?}");
        }
    }

    #[test]
    fn invalid_proxy_falls_back_without_panicking() {
        let _bot = super::create_bot_with_proxy("123:test", Some(":// invalid proxy"));
    }
}
