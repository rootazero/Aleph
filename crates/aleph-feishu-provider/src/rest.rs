use std::{collections::VecDeque, path::Path, time::Duration};

use aleph_feishu_provider_ipc::{
    config::{FeishuActivation, Region, RenderMode},
    Effect, FeishuSend, StagedAttachment,
};
use reqwest::{multipart, Client, Url};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, sync::Mutex, time::Instant};

const MAX_IMAGE_SIZE: u64 = 10 * 1024 * 1024;
const MAX_RETRY_IMAGE_KEYS: usize = 32;

type ImageDigest = [u8; 32];

pub struct Rest {
    pub http: Client,
    pub base: Url,
    token: Mutex<Option<(String, Instant)>>,
    retry_image_keys: Mutex<VecDeque<(ImageDigest, String)>>,
}

impl Rest {
    pub fn new(region: Region) -> Option<Self> {
        let base = match region {
            Region::Feishu => "https://open.feishu.cn",
            Region::Lark => "https://open.larksuite.com",
        };
        // The production launcher clears the environment. Child endpoint fixtures
        // may override the base only with an HTTP loopback socket address.
        let local = std::env::var("ALEPH_FEISHU_TEST_ENDPOINT")
            .ok()
            .and_then(|value| value.parse::<std::net::SocketAddr>().ok())
            .filter(|addr| addr.ip().is_loopback());
        let base = local.map_or_else(|| base.to_owned(), |addr| format!("http://{addr}"));
        Some(Self {
            http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(3))
                .build()
                .ok()?,
            base: Url::parse(&base).ok()?,
            token: Mutex::new(None),
            retry_image_keys: Mutex::new(VecDeque::new()),
        })
    }

    pub async fn bot_open_id(&self, config: &FeishuActivation) -> Option<String> {
        let token = self.token(config).await?;
        let reply = read_platform(
            self.http
                .get(self.base.join("/open-apis/bot/v3/info").ok()?)
                .bearer_auth(token),
        )
        .await?;
        reply.pointer("/bot/open_id")?.as_str().map(str::to_owned)
    }

    pub async fn profile_name(&self, config: &FeishuActivation, sender: &str) -> Option<String> {
        if !physical_id(sender) {
            return None;
        }
        let token = self.token(config).await?;
        let url = self
            .base
            .join(&format!("/open-apis/contact/v3/users/{sender}"))
            .ok()?;
        let response = read_platform(
            self.http
                .get(url)
                .query(&[("user_id_type", "open_id")])
                .bearer_auth(token),
        )
        .await?;
        let user = response.pointer("/data/user")?;
        user.get("name")
            .and_then(Value::as_str)
            .or_else(|| user.get("english_name").and_then(Value::as_str))
            .map(str::to_owned)
    }

    async fn token(&self, config: &FeishuActivation) -> Option<String> {
        let mut current = self.token.lock().await;
        if let Some((token, _)) = current
            .as_ref()
            .filter(|(_, expires)| *expires > Instant::now())
        {
            return Some(token.clone());
        }
        let reply = read_platform(
            self.http
                .post(
                    self.base
                        .join("/open-apis/auth/v3/app_access_token/internal")
                        .ok()?,
                )
                .json(&json!({"app_id":config.app_id,"app_secret":config.app_secret})),
        )
        .await?;
        let token = reply.get("app_access_token")?.as_str()?.to_owned();
        let ttl = reply
            .get("expire")
            .and_then(Value::as_u64)
            .unwrap_or(7200)
            .min(7200)
            .saturating_sub(60);
        *current = Some((token.clone(), Instant::now() + Duration::from_secs(ttl)));
        Some(token)
    }

    pub async fn send(&self, config: &FeishuActivation, send: FeishuSend) -> Effect {
        let message = send.message;
        let (mut chat, scoped) = message
            .conversation_id
            .as_str()
            .split_once(':')
            .unwrap_or((message.conversation_id.as_str(), ""));
        let receive_type = if chat == "dm" {
            chat = scoped;
            "open_id"
        } else {
            "chat_id"
        };
        let reply = message.reply_to.as_ref().map(|value| value.as_str());
        if !message.attachments.is_empty()
            || !physical_id(chat)
            || reply.is_some_and(|id| !physical_id(id))
            || (message.text.is_empty() && send.attachment.is_none())
        {
            return Effect::DefinitelyUnsent;
        }
        let Some(token) = self.token(config).await else {
            return Effect::DefinitelyUnsent;
        };
        let Some(mut url) = self.base.join("/open-apis/im/v1/messages").ok() else {
            return Effect::DefinitelyUnsent;
        };
        if let Some(reply) = reply {
            let Ok(mut segments) = url.path_segments_mut() else {
                return Effect::DefinitelyUnsent;
            };
            segments.push(reply).push("reply");
        } else {
            url.query_pairs_mut()
                .append_pair("receive_id_type", receive_type);
        }
        let deliver = |kind, content: Value| {
            let mut body = json!({"msg_type":kind,"content":content.to_string()});
            if reply.is_none() {
                body["receive_id"] = json!(chat);
            }
            let request = self.http.post(url.clone()).bearer_auth(&token).json(&body);
            deliver_message(request)
        };
        if let Some(attachment) = send.attachment {
            let Some(root) = config.staging_root.as_ref() else {
                return Effect::DefinitelyUnsent;
            };
            let Some(bytes) = verified_image_bytes(root, &attachment).await else {
                return Effect::DefinitelyUnsent;
            };
            let digest = Sha256::digest(&bytes).into();
            // Rest belongs to one activation. A cache hit only reuses an uploaded
            // asset after the current staged reference has been verified.
            let cached_key = self
                .retry_image_keys
                .lock()
                .await
                .iter()
                .find(|(key, _)| *key == digest)
                .map(|(_, image_key)| image_key.clone());
            let image_key = match cached_key {
                Some(image_key) => image_key,
                None => {
                    let Some(upload_url) = self.base.join("/open-apis/im/v1/images").ok() else {
                        return Effect::DefinitelyUnsent;
                    };
                    let Ok(part) = multipart::Part::bytes(bytes)
                        .file_name(attachment.filename)
                        .mime_str("application/octet-stream")
                    else {
                        return Effect::DefinitelyUnsent;
                    };
                    let form = multipart::Form::new()
                        .text("image_type", "message")
                        .part("image", part);
                    let Some(image_key) = read_platform(
                        self.http
                            .post(upload_url)
                            .bearer_auth(&token)
                            .multipart(form),
                    )
                    .await
                    .and_then(|body| {
                        body.pointer("/data/image_key")?
                            .as_str()
                            .filter(|key| !key.is_empty() && key.len() <= 256)
                            .map(str::to_owned)
                    }) else {
                        return Effect::UnknownOutcome;
                    };
                    image_key
                }
            };
            let image = deliver("image", json!({"image_key":image_key})).await;
            if matches!(image, Effect::RateLimited { .. }) {
                let mut keys = self.retry_image_keys.lock().await;
                keys.retain(|(key, _)| *key != digest);
                if keys.len() == MAX_RETRY_IMAGE_KEYS {
                    keys.pop_front();
                }
                keys.push_back((digest, image_key));
                return image;
            }
            if !matches!(image, Effect::Confirmed { .. }) || message.text.is_empty() {
                return image;
            }
            let caption = deliver("text", json!({"text":message.text})).await;
            return if matches!(caption, Effect::Confirmed { .. }) {
                image
            } else {
                Effect::UnknownOutcome
            };
        }
        let use_card = match config.render_mode {
            RenderMode::Raw => false,
            RenderMode::Card => true,
            RenderMode::Auto => {
                message.text.len() > 200
                    || ["```", "|---|", "|:--"]
                        .iter()
                        .any(|pattern| message.text.contains(pattern))
            }
        };
        if use_card {
            deliver("interactive", json!({"schema":"2.0","config":{"wide_screen_mode":true},"body":{"elements":[{"tag":"markdown","content":message.text}]}})).await
        } else {
            deliver("text", json!({"text":message.text})).await
        }
    }
}

fn physical_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

async fn deliver_message(request: reqwest::RequestBuilder) -> Effect {
    let Ok(mut response) = request.send().await else {
        return Effect::UnknownOutcome;
    };
    let status = response.status();
    let headers = response.headers().clone();
    let body = platform_body(&mut response).await;
    let code = body
        .as_ref()
        .and_then(|body| body.get("code")?.as_i64())
        .and_then(|code| i32::try_from(code).ok());
    if let Some(retry_after_secs) = crate::gateway::platform_retry_after(status, &headers, code) {
        return Effect::RateLimited { retry_after_secs };
    }
    if !status.is_success() || code != Some(0) {
        return Effect::UnknownOutcome;
    }
    match body.and_then(|body| {
        body.pointer("/data/message_id")?
            .as_str()
            .map(str::to_owned)
    }) {
        Some(message_id) if !message_id.is_empty() => Effect::Confirmed {
            message_id: Some(message_id),
        },
        _ => Effect::UnknownOutcome,
    }
}

async fn read_platform(request: reqwest::RequestBuilder) -> Option<Value> {
    let mut response = request.send().await.ok()?.error_for_status().ok()?;
    let value = platform_body(&mut response).await?;
    (value.get("code").and_then(Value::as_i64) == Some(0)).then_some(value)
}

async fn platform_body(response: &mut reqwest::Response) -> Option<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

async fn verified_image_bytes(root: &Path, attachment: &StagedAttachment) -> Option<Vec<u8>> {
    if attachment.id.is_nil()
        || attachment.size == 0
        || attachment.size > MAX_IMAGE_SIZE
        || !attachment.mime_type.starts_with("image/")
        || attachment.mime_type.len() > 127
        || attachment.filename.is_empty()
        || attachment.filename.len() > 255
        || attachment.filename.contains(['/', '\\'])
        || attachment.filename.chars().any(char::is_control)
    {
        return None;
    }
    let path = root.join(attachment.id.simple().to_string());
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(&path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    if !metadata.is_file() || metadata.len() != attachment.size {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return None;
        } // FILE_ATTRIBUTE_REPARSE_POINT
    }
    let mut bytes = Vec::with_capacity(attachment.size as usize);
    file.take(attachment.size + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    (bytes.len() as u64 == attachment.size).then_some(bytes)
}
