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
            "message_id":42, "date":1700000000, "chat":{"id":123,"type":"private"}
        }});
        let server = MockServer::start().await;
        let bot = super::create_bot_with_proxy("123:test", None)
            .set_api_url(server.uri().parse().unwrap());
        for guarded in [true, false] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(307)
                        .insert_header("location", "/redirect")
                        .set_body_json(&receipt),
                )
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
                .mount(&server)
                .await;
            let send = async { bot.send_message(ChatId(123), "message").await };
            let result = if guarded {
                LiveDelivery::new(Arc::new(Active)).run(send).await.unwrap()
            } else {
                send.await
            };
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), if guarded { 1 } else { 2 });
            assert_eq!(result.is_err(), guarded);
        }
    }

    #[test]
    fn invalid_proxy_falls_back_without_panicking() {
        let _bot = super::create_bot_with_proxy("123:test", Some(":// invalid proxy"));
    }
}
