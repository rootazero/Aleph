//! Core adapter for an explicitly authorized Feishu companion binding.
use super::config::{FeishuConfig, GroupSessionScope};
use super::process::{FeishuArtifact, FeishuArtifactIdentity, FeishuProcess};
use crate::gateway::channel::*;
use crate::gateway::channel_registry::binding::{
    ingress::{BoundIngressAuthority, IngressRouteCompatibility, SelectedIngressAccount},
    reply_stream::*,
    BoundDeliveryAccount, BoundDeliveryAuthority, BoundDeliveryRoute,
};
use aleph_feishu_provider_ipc::{config as wire, *};
use async_trait::async_trait;
use std::{
    future::Future,
    path::Path,
    sync::{Arc, RwLock},
};
use tokio::{sync::watch, task::JoinHandle, time::Instant};

pub(crate) fn saved_activation_signature(
    id: &ChannelId,
    saved: serde_json::Value,
) -> Option<[u8; 32]> {
    let config = serde_json::from_value(saved).ok()?;
    Some(
        FeishuProjection::resolve(id, &config, Vec::new(), [])
            .ok()?
            .activation_signature(),
    )
}

pub(crate) struct FeishuProjection {
    pub(crate) ingress: BoundIngressAuthority,
    pub(crate) delivery: BoundDeliveryAuthority,
    pub(crate) aliases: Vec<ChannelId>,
    shape: wire::FeishuConfigShape,
    activation: wire::FeishuActivation,
}

impl FeishuProjection {
    fn activation_signature(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(b"Aleph Feishu activation v1");
        let activation = &self.activation;
        for value in [
            Some(self.ingress.route.0.as_str()),
            Some(activation.app_secret.as_str()),
            activation.verification_token.as_deref(),
            activation.encrypt_key.as_deref(),
        ] {
            hasher.update([u8::from(value.is_some())]);
            if let Some(value) = value {
                hasher.update((value.len() as u64).to_be_bytes());
                hasher.update(value.as_bytes());
            }
        }
        let render_mode = match activation.render_mode {
            wire::RenderMode::Auto => 0,
            wire::RenderMode::Raw => 1,
            wire::RenderMode::Card => 2,
        };
        hasher.update([
            render_mode,
            u8::from(activation.streaming),
            u8::from(activation.typing_indicator),
        ]);
        hasher.finalize().into()
    }

    fn ingress_projection(
        id: &ChannelId,
        config: &FeishuConfig,
        selected_account: &str,
        app_id: &str,
    ) -> ChannelResult<(
        wire::FeishuConfigShape,
        wire::InboundProjection,
        BoundIngressAuthority,
    )> {
        let endpoint = wire::FeishuConfigShape::canonical_endpoint(&config.base_url())
            .ok_or_else(|| ChannelError::ConfigError("invalid Feishu endpoint".into()))?;
        let transport = if config.is_webhook_mode() {
            wire::TransportShape::Webhook {
                host: config.webhook_host.clone(),
                port: config.webhook_port,
                path: config.webhook_path.clone(),
            }
        } else {
            wire::TransportShape::WebSocket
        };
        let shape = wire::FeishuConfigShape {
            endpoint: endpoint.clone(),
            transport,
        };
        let group_policy = match (config.groups_allowed, config.group_policy.as_str()) {
            (true, "disabled") => wire::GroupPolicy::Disabled,
            (true, _) if config.group_policy != "allowlist" => wire::GroupPolicy::Open,
            (true, "allowlist") => wire::GroupPolicy::Allowlist(config.group_allowlist.clone()),
            _ => wire::GroupPolicy::Disabled,
        };
        let group_session_scope = match config.group_session_scope {
            GroupSessionScope::Group => wire::GroupSessionScope::Group,
            GroupSessionScope::User => wire::GroupSessionScope::User,
            GroupSessionScope::Thread => wire::GroupSessionScope::Thread,
        };
        let inbound = wire::InboundProjection {
            channel_id: id.as_str().into(),
            dm_allowed: config.dm_allowed,
            group_policy,
            require_mention: config.require_mention,
            group_session_scope,
        };
        let identity = serde_json::json!([selected_account, endpoint, app_id]);
        let ingress = BoundIngressAuthority {
            account: SelectedIngressAccount(selected_account.to_owned()),
            route: IngressRouteCompatibility(
                serde_json::json!([identity, shape, inbound]).to_string(),
            ),
        };
        Ok((shape, inbound, ingress))
    }

    pub(crate) fn resolve(
        id: &ChannelId,
        config: &FeishuConfig,
        aliases: Vec<ChannelId>,
        routes: impl IntoIterator<Item = BoundDeliveryRoute>,
    ) -> ChannelResult<Self> {
        config.validate()?;
        let (selected_account, app_id, app_secret) = config.resolve_active_account()?;
        let (shape, inbound, ingress) =
            Self::ingress_projection(id, config, &selected_account, &app_id)?;
        let delivery = BoundDeliveryAuthority::from_resolved(
            BoundDeliveryAccount {
                selected_account,
                region: shape.endpoint.clone(),
                app_id: app_id.clone(),
            },
            routes,
        )
        .ok_or_else(|| ChannelError::ConfigError("invalid Feishu delivery authority".into()))?;
        let activation = wire::FeishuActivation {
            app_id,
            app_secret,
            verification_token: config.verification_token.clone(),
            encrypt_key: config.encrypt_key.clone(),
            inbound,
            staging_root: None,
            render_mode: match config.render_mode.as_str() {
                "raw" => wire::RenderMode::Raw,
                "card" => wire::RenderMode::Card,
                _ => wire::RenderMode::Auto,
            },
            streaming: config.streaming,
            typing_indicator: config.typing_indicator,
        };
        if !shape.is_valid() || !activation.is_valid() {
            return Err(ChannelError::ConfigError(
                "invalid Feishu provider configuration".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let aliases = aliases
            .into_iter()
            .filter(|alias| alias != id && seen.insert(alias.clone()))
            .collect();
        Ok(Self {
            ingress,
            delivery,
            aliases,
            shape,
            activation,
        })
    }
}

/// Compare the non-secret authority of already acknowledged Core work.
pub(crate) fn saved_ingress_is_compatible(
    id: &str,
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
) -> bool {
    let id = ChannelId::new(id);
    let authority = |declared: &serde_json::Value| {
        if crate::ChannelInstanceConfig::declared_type(id.as_str(), declared) != Some("feishu")
            || crate::ChannelInstanceConfig::is_explicitly_disabled(declared)
        {
            return None;
        }
        let mut config = declared.clone();
        // Managed declarations resolve the top-level secret from the vault at activation.
        config
            .as_object_mut()?
            .entry("app_secret")
            .or_insert_with(|| serde_json::Value::String(String::new()));
        let policy = crate::gateway::channel_policy::parse_channel_activation_policy(
            "feishu", &config, declared,
        )
        .ok()?;
        let config: FeishuConfig = serde_json::from_value(config).ok()?;
        let (account, app_id, _) = config.resolve_active_account().ok()?;
        if app_id.is_empty() {
            return None;
        }
        let (_, _, ingress) =
            FeishuProjection::ingress_projection(&id, &config, &account, &app_id).ok()?;
        Some((ingress, policy))
    };
    before
        .and_then(authority)
        .zip(after.and_then(authority))
        .is_some_and(|(old, new)| old == new)
}

pub(crate) struct DisabledFeishu {
    info: ChannelInfo,
    state: ChannelState,
}

impl DisabledFeishu {
    pub(crate) async fn new(id: ChannelId) -> Self {
        let state = ChannelState::new(1);
        state.set_status(ChannelStatus::Disabled).await;
        Self {
            info: ChannelInfo {
                id,
                name: "Feishu".into(),
                channel_type: "feishu".into(),
                status: ChannelStatus::Disabled,
                capabilities: ChannelCapabilities::default(),
            },
            state,
        }
    }
}

#[async_trait]
impl Channel for DisabledFeishu {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }
    fn state(&self) -> &ChannelState {
        &self.state
    }
    async fn start(&mut self) -> ChannelResult<()> {
        Err(ChannelError::NotConnected("Feishu is disabled".into()))
    }
    async fn stop(&mut self) -> ChannelResult<()> {
        Ok(())
    }
    fn send(&self, _: OutboundMessage) -> SendOperation {
        Box::pin(async { Err(ChannelError::NotConnected("Feishu is disabled".into())) })
    }
}

pub(crate) struct FeishuBoundChannel {
    pub(crate) intent_revision: Option<u64>,
    info: ChannelInfo,
    state: ChannelState,
    projection: FeishuProjection,
    server: std::path::PathBuf,
    revision: Option<String>,
    process: Option<FeishuProcess>,
    prepared: Option<(FeishuProcess, Arc<Staging>)>,
    unproved_preflight_cleanup: bool,
    transport: Arc<FeishuBoundTransport>,
    worker: Option<JoinHandle<()>>,
    exit: Option<watch::Receiver<bool>>,
}

impl FeishuBoundChannel {
    pub(crate) fn send_guarded(
        &self,
        message: OutboundMessage,
        delivery: crate::event::global_bus::LiveDelivery,
    ) -> SendOperation {
        let live = self.transport.current();
        Box::pin(async move { live?.send(message, Some(delivery)).await })
    }

    pub(crate) fn new(
        id: ChannelId,
        projection: FeishuProjection,
        server: std::path::PathBuf,
        revision: Option<String>,
    ) -> Self {
        let capabilities = ChannelCapabilities {
            images: true,
            replies: true,
            rich_text: true,
            editing: projection.activation.streaming,
            max_message_length: 4096,
            max_attachment_size: MAX_IMAGE,
            ..Default::default()
        };
        Self {
            intent_revision: None,
            info: ChannelInfo {
                id,
                name: "Feishu".into(),
                channel_type: "feishu".into(),
                status: ChannelStatus::Disconnected,
                capabilities,
            },
            state: ChannelState::new(64),
            projection,
            server,
            revision,
            process: None,
            prepared: None,
            unproved_preflight_cleanup: false,
            transport: Arc::new(FeishuBoundTransport::default()),
            worker: None,
            exit: None,
        }
    }

    pub(crate) fn reply_transport(&self) -> Option<Arc<dyn ReplyStreamTransport>> {
        (self.projection.activation.streaming || self.projection.activation.typing_indicator)
            .then(|| self.transport.clone() as Arc<dyn ReplyStreamTransport>)
    }

    pub(crate) fn artifact(&self) -> Option<&FeishuArtifactIdentity> {
        self.process.as_ref().map(|process| &process.artifact)
    }

    pub(crate) fn verify_artifact(&self) -> ChannelResult<FeishuArtifactIdentity> {
        FeishuArtifact::resolve(&self.server, self.revision.as_deref())
            .map(|artifact| artifact.identity())
    }

    pub(crate) fn has_unproved_preflight_cleanup(&self) -> bool {
        self.unproved_preflight_cleanup
    }

    pub(crate) fn owns_preflight_process(&self) -> bool {
        self.prepared.is_some() || self.has_unproved_preflight_cleanup()
    }

    pub(crate) async fn preflight(&mut self) -> ChannelResult<()> {
        self.preflight_tracked(None).await
    }

    pub(crate) async fn preflight_tracked(
        &mut self,
        unpublished: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> ChannelResult<()> {
        self.verify_preflight_cleanup()?;
        if let Some((process, _)) = &self.prepared {
            return if process.is_stopping() {
                Err(ChannelError::Busy("Feishu process still stopping".into()))
            } else {
                Ok(())
            };
        }
        let artifact = FeishuArtifact::resolve(&self.server, self.revision.as_deref())?;
        let staging = Arc::new(Staging::new()?);
        let process = FeishuProcess::prepare(
            artifact,
            self.projection.shape.clone(),
            staging.root.clone(),
            &mut self.unproved_preflight_cleanup,
            unpublished,
        )
        .await?;
        self.prepared = Some((process, staging));
        Ok(())
    }
    fn verify_preflight_cleanup(&self) -> ChannelResult<()> {
        if self.has_unproved_preflight_cleanup() {
            return Err(ChannelError::Internal(
                "could not verify Feishu provider exit after preflight".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn select_prior_artifact(&mut self, prior: &FeishuArtifactIdentity) {
        self.revision = Some(prior.revision.clone());
    }

    pub(crate) fn prepared_artifact(&self) -> Option<&FeishuArtifactIdentity> {
        self.prepared.as_ref().map(|(process, _)| &process.artifact)
    }

    #[cfg(test)]
    pub(crate) fn set_test_server(&mut self, server: std::path::PathBuf) {
        self.server = server;
    }

    pub(crate) fn activation_signature(&self) -> [u8; 32] {
        self.projection.activation_signature()
    }

    pub(crate) fn matches_saved_activation(&self, saved: serde_json::Value) -> bool {
        saved_activation_signature(&self.info.id, saved) == Some(self.activation_signature())
    }

    pub(crate) async fn start_bound<F, Fut>(
        &mut self,
        generation: u64,
        admit: F,
    ) -> ChannelResult<()>
    where
        F: Fn(InboundMessage) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Admission> + Send,
    {
        if self.process.is_some() {
            return Err(ChannelError::Busy("Feishu process still owned".into()));
        }
        self.preflight().await?;
        let (process, staging) = self.prepared.take().expect("preflight completed");
        self.process = Some(process);
        let base = &self.projection.activation;
        let activation = wire::FeishuActivation {
            app_id: base.app_id.clone(),
            app_secret: base.app_secret.clone(),
            verification_token: base.verification_token.clone(),
            encrypt_key: base.encrypt_key.clone(),
            inbound: base.inbound.clone(),
            staging_root: Some(staging.root.path().to_owned()),
            render_mode: base.render_mode,
            streaming: base.streaming,
            typing_indicator: base.typing_indicator,
        };
        self.state.set_status(ChannelStatus::Connecting).await;
        let (connection, mut incoming) = self
            .process
            .as_mut()
            .expect("owned process")
            .activate(generation, activation, Instant::now() + CONTROL_TIMEOUT)
            .await?;
        *self.transport.live.write().unwrap() = Some(Live {
            connection: connection.clone(),
            staging,
        });
        let status = self.state.status_handle();
        let health = self.state.health_handle();
        let callback_id = self.info.id.clone();
        let (exit_tx, exit) = watch::channel(false);
        self.exit = Some(exit);
        self.worker = Some(tokio::spawn(async move {
            let observe = async {
                let mut notices = connection.health();
                loop {
                    let notice = *notices.borrow_and_update();
                    match notice {
                        Some(Health::Ready) => {
                            *status.write().await = ChannelStatus::Connected;
                            health.write().await.record_event();
                        }
                        Some(Health::Degraded) => {
                            *status.write().await = ChannelStatus::Error;
                            health
                                .write()
                                .await
                                .record_failure(Some("Feishu provider degraded".into()));
                        }
                        _ => {
                            *status.write().await = ChannelStatus::Connecting;
                        }
                    }
                    if notices.changed().await.is_err() {
                        break;
                    }
                }
            };
            let receive = async {
                while let Some((frame, responder)) = incoming.recv().await {
                    if let FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(mut message)) =
                        frame.body
                    {
                        message.channel_id = callback_id.clone();
                        let result = admit(*message).await;
                        if matches!(result, Admission::Accepted | Admission::Duplicate) {
                            health.write().await.record_event();
                        }
                        let _ = responder.reply(FrameBody::CoreReply(CoreReply::Admission(result)));
                    }
                }
            };
            tokio::select! { _ = connection.closed() => {}, _ = observe => {}, _ = receive => {} }
            let _ = exit_tx.send(true);
        }));
        Ok(())
    }
}

#[async_trait]
impl Channel for FeishuBoundChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }
    fn state(&self) -> &ChannelState {
        &self.state
    }
    fn as_any(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
        Some(self)
    }
    fn transport_exit(&self) -> Option<watch::Receiver<bool>> {
        self.exit.clone()
    }
    async fn start(&mut self) -> ChannelResult<()> {
        Err(ChannelError::Internal(
            "Feishu requires Bound source activation".into(),
        ))
    }
    async fn stop(&mut self) -> ChannelResult<()> {
        self.transport.live.write().unwrap().take();
        let active = match &mut self.process {
            Some(process) => process.shutdown().await,
            None => Ok(()),
        };
        if active.is_ok() {
            self.process = None;
        }
        let prepared = match &mut self.prepared {
            Some((process, _)) => process.shutdown().await,
            None => self.verify_preflight_cleanup(),
        };
        if prepared.is_ok() {
            self.prepared = None;
        }
        if let Some(worker) = self.worker.take() {
            worker.abort();
            let _ = worker.await;
        }
        self.exit = None;
        active.and(prepared)?;
        self.state.set_status(ChannelStatus::Disconnected).await;
        Ok(())
    }
    fn send(&self, message: OutboundMessage) -> SendOperation {
        let live = self.transport.current();
        Box::pin(async move { live?.send(message, None).await })
    }
}

#[derive(Default)]
struct FeishuBoundTransport {
    live: RwLock<Option<Live>>,
}
#[derive(Clone)]
struct Live {
    connection: Arc<Duplex>,
    staging: Arc<Staging>,
}
impl FeishuBoundTransport {
    fn current(&self) -> ChannelResult<Live> {
        self.live
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| ChannelError::NotConnected("Feishu provider stopped".into()))
    }
}

const MAX_IMAGE: u64 = 10 * 1024 * 1024;
const MAX_STAGED: usize = 8;
struct Staging {
    root: Arc<tempfile::TempDir>,
    slots: tokio::sync::Semaphore,
}
impl Staging {
    fn new() -> ChannelResult<Self> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let root = builder
            .prefix("aleph-feishu-")
            .tempdir()
            .map_err(|_| staging_error())?;
        Ok(Self {
            root: Arc::new(root),
            slots: tokio::sync::Semaphore::new(MAX_STAGED),
        })
    }
}
fn staging_error() -> ChannelError {
    ChannelError::SendFailed("Feishu image staging failed".into())
}
impl WriteAdmission for crate::event::global_bus::LiveDelivery {
    fn submit(&self, write: Box<dyn FnOnce() + '_>) {
        let _ = self.commit(write);
    }
}

async fn write_staged_image(file: std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::from_std(file);
    file.write_all(bytes).await?;
    file.flush().await
}

impl Live {
    async fn send(
        &self,
        mut message: OutboundMessage,
        delivery: Option<crate::event::global_bus::LiveDelivery>,
    ) -> ChannelResult<SendResult> {
        use tokio::io::AsyncReadExt;
        let mut attachments = std::mem::take(&mut message.attachments);
        if attachments.len() > 1 {
            return Err(ChannelError::UnsupportedFeature(
                "Feishu supports one staged image per send".into(),
            ));
        }
        let mut staged_file = None;
        let mut slot = None;
        let attachment = if let Some(image) = attachments.pop() {
            if !image.mime_type.starts_with("image/") || image.mime_type.len() > 127 {
                return Err(staging_error());
            }
            slot = Some(
                self.staging
                    .slots
                    .try_acquire()
                    .map_err(|_| ChannelError::Busy("Feishu staging capacity exhausted".into()))?,
            );
            let bytes = match (image.data, image.path) {
                (Some(data), _) => data,
                (None, Some(path)) => {
                    let path = Path::new(&path);
                    if !path.is_absolute() {
                        return Err(staging_error());
                    }
                    let mut options = tokio::fs::OpenOptions::new();
                    options.read(true);
                    #[cfg(unix)]
                    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                    #[cfg(windows)]
                    options.custom_flags(0x0020_0000);
                    let file = options.open(path).await.map_err(|_| staging_error())?;
                    let metadata = file.metadata().await.map_err(|_| staging_error())?;
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        if metadata.file_attributes() & 0x400 != 0 {
                            return Err(staging_error());
                        }
                    }
                    if !metadata.is_file() || metadata.len() > MAX_IMAGE {
                        return Err(staging_error());
                    }
                    let mut bytes = Vec::new();
                    file.take(MAX_IMAGE + 1)
                        .read_to_end(&mut bytes)
                        .await
                        .map_err(|_| staging_error())?;
                    bytes
                }
                _ => return Err(staging_error()),
            };
            let size = bytes.len() as u64;
            if size == 0 || size > MAX_IMAGE || image.size.is_some_and(|expected| expected != size)
            {
                return Err(staging_error());
            }
            let filename = image
                .filename
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 255
                        && !name.contains(['/', '\\'])
                        && !name.chars().any(char::is_control)
                })
                .unwrap_or_else(|| "image".into());
            let id = uuid::Uuid::new_v4();
            let path = self.staging.root.path().join(id.simple().to_string());
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&path).map_err(|_| staging_error())?;
            let path = tempfile::TempPath::try_from_path(path).map_err(|_| staging_error())?;
            write_staged_image(file, &bytes)
                .await
                .map_err(|_| staging_error())?;
            staged_file = Some(path);
            Some(StagedAttachment {
                id,
                size,
                mime_type: image.mime_type,
                filename,
            })
        } else {
            None
        };
        // From this point cancellation can race the child opening the file.
        // Keep uncertain attempts in the private root until the owner reaps.
        let retained_path = staged_file
            .map(|path| path.keep().map_err(|_| staging_error()))
            .transpose()?;
        if let Some(slot) = slot.take() {
            slot.forget();
        }
        let send = FeishuSend {
            message,
            attachment,
        };
        let deadline = Instant::now() + DELIVERY_TIMEOUT;
        let response = match delivery {
            Some(delivery) => {
                self.connection
                    .call_guarded_send(send, deadline, Arc::new(delivery))
                    .await
            }
            None => {
                self.connection
                    .call(FrameBody::CoreRequest(CoreRequest::Send(send)), deadline)
                    .await
            }
        };
        if matches!(&response, Ok(_) | Err(CallError::Unwritten)) {
            if let Some(path) = retained_path {
                if tokio::fs::remove_file(path).await.is_ok() {
                    self.staging.slots.add_permits(1);
                }
            }
        }
        match response {
            Ok(FrameBody::ProviderReply(ProviderReply::Sent(effect))) => {
                let id = effect_result(effect)?
                    .filter(|id| !id.is_empty())
                    .ok_or(ChannelError::DeliveryIndeterminate)?;
                Ok(SendResult {
                    message_id: MessageId::new(id),
                    timestamp: chrono::Utc::now(),
                })
            }
            Err(CallError::Unwritten) | Ok(FrameBody::ProviderReply(ProviderReply::Rejected)) => {
                Err(ChannelError::NotConnected(
                    "Feishu send was not admitted".into(),
                ))
            }
            Ok(FrameBody::ProviderReply(ProviderReply::Busy)) => {
                Err(ChannelError::Busy("Feishu provider is busy".into()))
            }
            _ => Err(ChannelError::DeliveryIndeterminate),
        }
    }
}
fn effect_result(effect: Effect) -> ChannelResult<Option<String>> {
    match effect {
        Effect::Confirmed { message_id } => Ok(message_id),
        Effect::DefinitelyUnsent => Err(ChannelError::SendFailed(
            "Feishu effect was rejected".into(),
        )),
        Effect::HttpForbidden => Err(ChannelError::AuthFailed(
            "Feishu message request rejected (HTTP 403)".into(),
        )),
        Effect::RateLimited { retry_after_secs } => {
            Err(ChannelError::RateLimited { retry_after_secs })
        }
        Effect::UnknownOutcome => Err(ChannelError::DeliveryIndeterminate),
    }
}

#[async_trait]
impl ReplyStreamTransport for FeishuBoundTransport {
    async fn open(&self, id: &str, target: BoundReplyTarget) -> ChannelResult<()> {
        let target = BoundReplyTargetWire {
            conversation_id: target.conversation_id,
            reply_to: target.reply_to,
            inbound_message_id: target.inbound_message_id,
        };
        self.stream_effect(CoreRequest::OpenStream {
            stream: StreamId(id.into()),
            target,
        })
        .await
    }
    async fn snapshot(&self, id: &str, text: String) -> ChannelResult<()> {
        self.stream_effect(CoreRequest::Snapshot {
            stream: StreamId(id.into()),
            text,
        })
        .await
    }
    async fn settle(&self, id: &str, text: String) -> StreamSettlement {
        let unknown = StreamSettlement {
            text: StreamTextOutcome::UnknownOutcome,
            cleanup: StreamCleanupOutcome::Failed,
        };
        let Ok(live) = self.current() else {
            return unknown;
        };
        let Ok(FrameBody::ProviderReply(ProviderReply::Settled(outcome))) = live
            .stream_call(CoreRequest::Settle {
                stream: StreamId(id.into()),
                text,
            })
            .await
        else {
            return unknown;
        };
        StreamSettlement {
            text: match outcome.text {
                StreamTextOutcomeWire::CardAbsent => StreamTextOutcome::CardAbsent,
                StreamTextOutcomeWire::CardConfirmed => StreamTextOutcome::CardConfirmed,
                StreamTextOutcomeWire::CardIncomplete => StreamTextOutcome::CardIncomplete,
                StreamTextOutcomeWire::UnknownOutcome => StreamTextOutcome::UnknownOutcome,
                StreamTextOutcomeWire::Stale => StreamTextOutcome::Stale,
            },
            cleanup: match outcome.cleanup {
                StreamCleanupOutcomeWire::Complete => StreamCleanupOutcome::Complete,
                StreamCleanupOutcomeWire::Failed => StreamCleanupOutcome::Failed,
                StreamCleanupOutcomeWire::NotRequired => StreamCleanupOutcome::NotRequired,
                StreamCleanupOutcomeWire::Stale => StreamCleanupOutcome::Stale,
            },
        }
    }
}
impl Live {
    async fn stream_call(&self, request: CoreRequest) -> Result<FrameBody, CallError> {
        let deadline = Instant::now() + DELIVERY_TIMEOUT;
        match crate::event::global_bus::current_delivery() {
            Some(source) => {
                self.connection
                    .call_guarded_reply(request, deadline, Arc::new(source))
                    .await
            }
            None => {
                self.connection
                    .call(FrameBody::CoreRequest(request), deadline)
                    .await
            }
        }
    }
}

impl FeishuBoundTransport {
    async fn stream_effect(&self, request: CoreRequest) -> ChannelResult<()> {
        let response = self.current()?.stream_call(request).await;
        match response {
            Ok(FrameBody::ProviderReply(
                ProviderReply::Opened(effect) | ProviderReply::Snapshot(effect),
            )) => effect_result(effect).map(|_| ()),
            Err(CallError::Unwritten) => Err(ChannelError::NotConnected(
                "Feishu stream request was not written".into(),
            )),
            Ok(FrameBody::ProviderReply(ProviderReply::Busy)) => {
                Err(ChannelError::Busy("Feishu provider is busy".into()))
            }
            _ => Err(ChannelError::DeliveryIndeterminate),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(endpoint: &str) -> FeishuBoundChannel {
        let id = ChannelId::new("qa-feishu");
        let config = serde_json::from_value(serde_json::json!({
            "app_id": "unused", "app_secret": "unused", "domain": endpoint,
            "default_account": "selected",
            "accounts": {"selected": {"app_id": "selected-app", "app_secret": "selected-secret"}},
            "connection_mode": "webhook", "webhook_host": "127.0.0.1", "webhook_port": 0,
            "verification_token": "fixture-token", "encrypt_key": "fixture-encryption-key",
        }))
        .unwrap();
        let projection =
            FeishuProjection::resolve(&id, &config, vec![ChannelId::new("feishu")], []).unwrap();
        assert_eq!(projection.activation.app_id, "selected-app");
        assert_eq!(projection.aliases[0].as_str(), "feishu");
        FeishuBoundChannel::new(id, projection, std::env::current_exe().unwrap(), None)
    }

    #[tokio::test]
    async fn feishu_stop_preserves_exit_proof_for_prepared_and_active_children() {
        for prepared in [true, false] {
            let mut channel = channel("http://127.0.0.1:9911/proxy/");
            let (report_exit, exit) = tokio::sync::oneshot::channel();
            let process =
                FeishuProcess::with_test_owner(tokio::spawn(async { exit.await.unwrap() }));
            if prepared {
                channel.prepared = Some((process, Arc::new(Staging::new().unwrap())));
            } else {
                channel.process = Some(process);
            }

            // Cancel one stop while the owner is still awaiting exit proof.
            {
                let mut stop = std::pin::pin!(channel.stop());
                assert!(futures::poll!(stop.as_mut()).is_pending());
            }
            if prepared {
                assert!(matches!(
                    channel.preflight().await,
                    Err(ChannelError::Busy(_))
                ));
            }
            report_exit
                .send(Err(std::io::Error::other("synthetic reap failure")))
                .unwrap();
            for _ in 0..2 {
                let error = channel.stop().await.unwrap_err();
                assert!(error
                    .to_string()
                    .contains("could not verify Feishu provider exit"));
            }
        }
    }
    #[tokio::test]
    async fn feishu_stop_proves_prepared_exit_even_with_an_active_owner() {
        let mut channel = channel("http://127.0.0.1:9911/proxy/");
        channel.process = Some(FeishuProcess::with_test_owner(tokio::spawn(async {
            Ok(())
        })));
        channel.prepared = Some((
            FeishuProcess::with_test_owner(tokio::spawn(async {
                Err(std::io::Error::other("synthetic reap failure"))
            })),
            Arc::new(Staging::new().unwrap()),
        ));
        for _ in 0..2 {
            assert!(channel.stop().await.is_err());
            assert!(channel.process.is_none());
            assert!(channel.prepared.is_some());
        }
    }
    #[tokio::test]
    async fn feishu_bound_adapter_reports_capabilities_and_rejects_send_before_activation() {
        let channel = channel("http://127.0.0.1:9911/proxy/");
        let info = channel.info();
        assert_eq!(info.channel_type, "feishu");
        assert!(info.capabilities.images);
        assert!(info.capabilities.replies);
        assert!(!info.capabilities.typing_indicator);
        assert_eq!(info.capabilities.max_message_length, 4096);
        assert!(channel
            .send(OutboundMessage::text("oc_fixture", "before activation"))
            .await
            .is_err());
    }

    #[test]
    fn staged_image_waits_for_the_filesystem_before_publication() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let image = tempfile::NamedTempFile::new().unwrap();
            let (release, blocked) = std::sync::mpsc::channel();
            let (started, ready) = tokio::sync::oneshot::channel();
            let worker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                let _ = blocked.recv_timeout(std::time::Duration::from_secs(5));
            });
            ready.await.unwrap();
            let write = write_staged_image(image.reopen().unwrap(), b"image bytes");
            tokio::pin!(write);
            let pending = futures::poll!(&mut write).is_pending();
            release.send(()).unwrap();
            assert!(pending, "the provider could see an unfinished attachment");
            worker.await.unwrap();
            write.await.unwrap();
            assert_eq!(std::fs::read(image.path()).unwrap(), b"image bytes");
        });
    }

    #[tokio::test]
    async fn feishu_adapter_stages_media_and_maps_rate_limit_and_stream_settlement() {
        let channel = channel("http://127.0.0.1:9911/proxy/");
        assert_eq!(
            channel.projection.shape.endpoint,
            "http://127.0.0.1:9911/proxy"
        );
        let staging = Arc::new(Staging::new().unwrap());
        let (host, peer) = tokio::io::duplex(65536);
        let (host_read, host_write) = tokio::io::split(host);
        let (peer_read, peer_write) = tokio::io::split(peer);
        let binding = BindingId::fresh();
        let (connection, _incoming) = Duplex::start(host_read, host_write, Role::Core, binding, 17);
        let (_peer, mut incoming) =
            Duplex::start(peer_read, peer_write, Role::Provider, binding, 17);
        *channel.transport.live.write().unwrap() = Some(Live {
            connection: Arc::new(connection),
            staging: staging.clone(),
        });
        let received = staging.clone();
        let platform = tokio::spawn(async move {
            let (frame, responder) = incoming.recv().await.unwrap();
            assert_eq!(frame.generation, Some(17));
            let FrameBody::CoreRequest(CoreRequest::Send(send)) = frame.body else {
                panic!("expected send")
            };
            assert!(send.message.attachments.is_empty());
            let staged = send.attachment.unwrap();
            assert_eq!(
                std::fs::read(received.root.path().join(staged.id.simple().to_string())).unwrap(),
                b"image bytes"
            );
            responder
                .reply(FrameBody::ProviderReply(ProviderReply::Sent(
                    Effect::RateLimited {
                        retry_after_secs: 17,
                    },
                )))
                .unwrap();
            let (frame, responder) = incoming.recv().await.unwrap();
            assert!(matches!(
                frame.body,
                FrameBody::CoreRequest(CoreRequest::OpenStream { .. })
            ));
            responder
                .reply(FrameBody::ProviderReply(ProviderReply::Opened(
                    Effect::Confirmed { message_id: None },
                )))
                .unwrap();
            let (frame, responder) = incoming.recv().await.unwrap();
            assert!(matches!(
                frame.body,
                FrameBody::CoreRequest(CoreRequest::Settle { .. })
            ));
            responder
                .reply(FrameBody::ProviderReply(ProviderReply::Settled(
                    StreamSettlementWire {
                        text: StreamTextOutcomeWire::CardConfirmed,
                        cleanup: StreamCleanupOutcomeWire::Failed,
                    },
                )))
                .unwrap();
        });
        let mut message = OutboundMessage::text("oc_fixture", "caption");
        message.attachments.push(Attachment {
            id: "fixture".into(),
            mime_type: "image/png".into(),
            filename: Some("fixture.png".into()),
            size: Some(11),
            url: Some("data:image/png;base64,aW1hZ2U=".into()),
            path: None,
            data: Some(b"image bytes".to_vec()),
            is_voice_note: false,
            is_video_note: false,
        });
        assert!(matches!(
            channel.send(message).await,
            Err(ChannelError::RateLimited {
                retry_after_secs: 17
            })
        ));
        assert_eq!(staging.root.path().read_dir().unwrap().count(), 0);
        assert_eq!(staging.slots.available_permits(), MAX_STAGED);
        let stream = channel.reply_transport().unwrap();
        stream
            .open(
                "fixture",
                BoundReplyTarget {
                    channel_id: channel.id().clone(),
                    conversation_id: "oc_fixture".into(),
                    reply_to: None,
                    inbound_message_id: None,
                },
            )
            .await
            .unwrap();
        let settled = stream.settle("fixture", "answer".into()).await;
        assert_eq!(settled.text, StreamTextOutcome::CardConfirmed);
        assert_eq!(settled.cleanup, StreamCleanupOutcome::Failed);
        platform.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires ALEPH_FEISHU_7A_SERVER pointing to an installed v4 companion layout"]
    async fn feishu_adapter_launches_verified_child_and_cleans_up() {
        let mut channel = channel("http://127.0.0.1:1");
        channel.server = std::env::var_os("ALEPH_FEISHU_7A_SERVER").unwrap().into();
        assert!(channel.start().await.is_err());
        let callback = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = callback.local_addr().unwrap();
        let wire::TransportShape::Webhook { port, path, .. } =
            &mut channel.projection.shape.transport
        else {
            unreachable!()
        };
        *port = address.port();
        let path = path.clone();
        drop(callback);
        let (events, mut observed) = tokio::sync::mpsc::channel(1);
        channel
            .start_bound(61, move |message| {
                let events = events.clone();
                async move {
                    events.send(message).await.unwrap();
                    Admission::Accepted
                }
            })
            .await
            .unwrap();
        assert_eq!(channel.artifact().unwrap().revision, "26.9.1");
        let root = channel
            .transport
            .current()
            .unwrap()
            .staging
            .root
            .path()
            .to_owned();
        assert!(root.is_dir());
        tokio::time::timeout(CONTROL_TIMEOUT, async {
            while channel.status() != ChannelStatus::Connected {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let event = serde_json::json!({
            "schema": "2.0",
            "header": {"event_type": "im.message.receive_v1", "token": "fixture-token"},
            "event": {
                "sender": {"sender_id": {"open_id": "ou_fixture"}, "sender_type": "user"},
                "message": {"message_id": "om_fixture", "chat_id": "oc_fixture", "chat_type": "p2p",
                            "message_type": "text", "content": "{\"text\":\"hello\"}"},
            }
        });
        let (headers, body) = super::super::fixture_crypto::test_support::signed_event(
            "fixture-encryption-key",
            &event.to_string(),
        );
        let response = reqwest::Client::new()
            .post(format!("http://{address}{path}"))
            .headers(headers)
            .body(body)
            .timeout(CONTROL_TIMEOUT)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let inbound = tokio::time::timeout(CONTROL_TIMEOUT, observed.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inbound.channel_id, *channel.id());
        assert_eq!(inbound.text, "hello");
        let mut exit = channel.transport_exit().unwrap();
        channel.stop().await.unwrap();
        assert!(exit.wait_for(|exited| *exited).await.is_ok() || exit.has_changed().is_err());
        assert!(!root.exists());
        assert!(channel.artifact().is_none());
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }
}
