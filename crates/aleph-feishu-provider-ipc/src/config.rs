use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Region {
    Feishu,
    Lark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransportShape {
    WebSocket,
    Webhook {
        host: String,
        port: u16,
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeishuConfigShape {
    pub region: Region,
    pub transport: TransportShape,
}

impl FeishuConfigShape {
    pub fn is_valid(&self) -> bool {
        match &self.transport {
            TransportShape::WebSocket => true,
            TransportShape::Webhook { host, path, .. } => {
                // Validate syntax without resolving hosts or binding a socket.
                !host.is_empty()
                    && host.len() <= 253
                    && !host.chars().any(|c| c.is_whitespace() || c.is_control())
                    && path.starts_with('/')
                    && path.len() <= 1024
                    && !path.contains(['?', '#'])
                    && !path.chars().any(char::is_control)
            }
        }
    }
}

/// The caller resolves one selected account before constructing this payload.
#[derive(Serialize, Deserialize)]
pub struct FeishuActivation {
    pub app_id: String,
    pub app_secret: String,
    pub verification_token: Option<String>,
    pub encrypt_key: Option<String>,
    pub inbound: InboundProjection,
    /// Private root provisioned by the parent for this child and generation.
    pub staging_root: Option<std::path::PathBuf>,
    pub render_mode: RenderMode,
    #[serde(default = "enabled")]
    pub streaming: bool,
    #[serde(default = "enabled")]
    pub typing_indicator: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub enum RenderMode {
    #[default]
    Auto,
    Raw,
    Card,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum GroupSessionScope {
    Group,
    User,
    Thread,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum GroupPolicy {
    Open,
    Allowlist(Vec<String>),
    Disabled,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct InboundProjection {
    pub channel_id: String,
    pub dm_allowed: bool,
    pub group_policy: GroupPolicy,
    pub require_mention: bool,
    pub group_session_scope: GroupSessionScope,
}

impl Default for InboundProjection {
    fn default() -> Self {
        Self {
            channel_id: "feishu".into(),
            dm_allowed: true,
            group_policy: GroupPolicy::Disabled,
            require_mention: true,
            group_session_scope: GroupSessionScope::Group,
        }
    }
}

impl fmt::Debug for FeishuActivation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FeishuActivation(<redacted>)")
    }
}

impl FeishuActivation {
    pub fn is_valid(&self) -> bool {
        !self.inbound.channel_id.trim().is_empty()
            && self.inbound.channel_id.len() <= 256
            && self
                .staging_root
                .as_ref()
                .is_none_or(|root| root.is_absolute())
            && [&self.app_id, &self.app_secret]
                .into_iter()
                .all(|field| !field.trim().is_empty() && field.len() <= 4096)
            && [&self.verification_token, &self.encrypt_key]
                .into_iter()
                .all(|field| field.as_ref().is_none_or(|value| value.len() <= 4096))
    }
}
