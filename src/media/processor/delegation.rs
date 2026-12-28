use super::{ContentBlock, PendingMedia};
use crate::providers::capability_gate::RequestRequirements;
use crate::providers::model_policy::{EligibilityError, Purpose};
use crate::providers::session_model_handle::{ModelCatalog, SelectableModelsSnapshot};
use aleph_protocol::providers::ModelTarget;
use std::sync::{Arc, OnceLock};
use tokio::sync::OnceCell;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct AttachmentRef(Uuid);

#[derive(Debug, thiserror::Error)]
pub(crate) enum AttachmentError {
    #[error("invalid attachment scope")]
    Unauthorized,
    #[error("attachment expired")]
    Expired,
    #[error("attachment cancelled")]
    Cancelled,
    #[error("attachment unavailable")]
    Unavailable,
    #[error("model ineligible for attachment")]
    Model(EligibilityError),
}

struct ScopedImage {
    reference: AttachmentRef,
    index: usize,
    block: OnceCell<ContentBlock>,
}

pub(super) struct AttachmentScope {
    session: String,
    run: String,
    cancel: CancellationToken,
    expires: Instant,
    images: Vec<ScopedImage>,
    notice: OnceLock<(Uuid, String)>,
    issued: Option<Arc<SelectableModelsSnapshot>>,
}

fn vision() -> RequestRequirements {
    RequestRequirements {
        needs_vision: true,
        ..Default::default()
    }
}

impl PendingMedia {
    pub(crate) fn local_only(&self) -> bool {
        self.local_only
    }

    pub(crate) fn bind_notice(&self, turn: Uuid, text: String) {
        if let Some(scope) = self.scope.get() {
            scope.notice.get_or_init(|| (turn, text));
        }
    }

    pub(crate) fn notice(&self) -> Option<&(Uuid, String)> {
        let scope = self.scope.get()?;
        if scope.cancel.is_cancelled() || Instant::now() >= scope.expires {
            return None;
        }
        scope.notice.get()
    }

    pub(crate) fn revoke_references(&self) {
        if let Some(scope) = self.scope.get() {
            scope.cancel.cancel();
        }
    }

    pub(crate) fn image_instructions(
        &self,
        parent: &ModelTarget,
        session: &str,
        run: &str,
        cancel: &CancellationToken,
        snapshot: Option<Arc<SelectableModelsSnapshot>>,
    ) -> Option<String> {
        let images = self
            .attachments
            .iter()
            .enumerate()
            .filter(|(_, item)| super::is_image(item));
        let scope = self.scope.get_or_init(|| AttachmentScope {
            session: session.to_owned(),
            run: run.to_owned(),
            cancel: cancel.child_token(),
            notice: OnceLock::new(),
            expires: Instant::now() + Duration::from_secs(15 * 60),
            images: images
                .map(|(index, _)| ScopedImage {
                    reference: AttachmentRef(Uuid::new_v4()),
                    index,
                    block: OnceCell::new(),
                })
                .collect(),
            issued: snapshot,
        });
        if scope.images.is_empty() || scope.session != session || scope.run != run {
            return None;
        }
        let available = scope.issued.as_ref().is_some_and(|models| {
            models.choices().into_iter().any(|choice| {
                let target = ModelTarget {
                    provider: choice.provider,
                    model: choice.model,
                };
                models
                    .eligible_for(
                        parent,
                        &target,
                        Purpose::Delegation,
                        &vision(),
                        self.local_only,
                    )
                    .is_ok()
            })
        });
        let mut text = String::from("The user's images are not viewable by this model. ");
        if available {
            text.push_str("For the user's task, choose an authorized vision model for a subagent and pass only the required attachment_refs, or ask the user to switch models.");
        } else {
            text.push_str("There is no authorized vision model available. Explain that vision is required and ask the user to choose an available vision model.");
        }
        for (index, image) in scope.images.iter().enumerate() {
            text.push_str(&format!(
                "\nImage {} attachment_refs=[\"{}\"]",
                index + 1,
                image.reference.0
            ));
        }
        Some(text)
    }
}

pub(crate) struct DelegatedAttachments {
    media: Arc<PendingMedia>,
    references: Vec<AttachmentRef>,
    parent: ModelTarget,
    catalog: ModelCatalog,
}

impl DelegatedAttachments {
    pub(crate) fn bind(
        media: Arc<PendingMedia>,
        session: &str,
        run: &str,
        parent: &ModelTarget,
        child: &ModelTarget,
        references: &[AttachmentRef],
    ) -> Result<Self, AttachmentError> {
        let scope = media.scope.get().ok_or(AttachmentError::Unauthorized)?;
        if session.is_empty() || run.is_empty() || scope.session != session || scope.run != run {
            return Err(AttachmentError::Unauthorized);
        }
        let bound = Self {
            media,
            references: references.to_vec(),
            parent: parent.clone(),
            catalog: ModelCatalog::current(),
        };
        bound.validate(child)?;
        Ok(bound)
    }

    pub(crate) fn local_only(&self) -> bool {
        self.media.local_only
    }

    fn authorize_attachment(
        &self,
        child: &ModelTarget,
        reference: &AttachmentRef,
    ) -> Result<(), AttachmentError> {
        let scope = self
            .media
            .scope
            .get()
            .ok_or(AttachmentError::Unauthorized)?;
        if scope.cancel.is_cancelled() {
            return Err(AttachmentError::Cancelled);
        }
        if Instant::now() >= scope.expires {
            return Err(AttachmentError::Expired);
        }
        if !scope
            .images
            .iter()
            .any(|image| image.reference == *reference)
        {
            return Err(AttachmentError::Unauthorized);
        }
        let issued = scope.issued.as_ref().ok_or(AttachmentError::Unauthorized)?;
        let current = self
            .catalog
            .snapshot()
            .ok_or(AttachmentError::Unavailable)?;
        for key in [&self.parent.provider, &child.provider] {
            if issued.mount(key) != current.mount(key) {
                return Err(AttachmentError::Unauthorized);
            }
        }
        issued
            .eligible_except_health(
                &self.parent,
                child,
                Purpose::Delegation,
                &vision(),
                self.local_only(),
            )
            .map_err(AttachmentError::Model)?;
        current
            .eligible_for(
                &self.parent,
                child,
                Purpose::Delegation,
                &vision(),
                self.local_only(),
            )
            .map_err(AttachmentError::Model)?;
        Ok(())
    }

    pub(crate) fn validate(&self, child: &ModelTarget) -> Result<(), AttachmentError> {
        self.references
            .iter()
            .try_for_each(|id| self.authorize_attachment(child, id))
    }

    pub(crate) async fn read(
        &self,
        child: &ModelTarget,
    ) -> Result<Vec<ContentBlock>, AttachmentError> {
        let scope = self
            .media
            .scope
            .get()
            .ok_or(AttachmentError::Unauthorized)?;
        let mut blocks = Vec::with_capacity(self.references.len());
        for id in &self.references {
            self.authorize_attachment(child, id)?;
            let image = scope
                .images
                .iter()
                .find(|image| image.reference == *id)
                .ok_or(AttachmentError::Unauthorized)?;
            let resolve = image.block.get_or_try_init(|| async {
                self.authorize_attachment(child, id)?;
                let item = &self.media.attachments[image.index];
                let block = self
                    .media
                    .processor
                    .process_image(item, true, self.media.cache_key(), &scope.run)
                    .await;
                match block {
                    ContentBlock::Image { .. } => Ok(block),
                    _ => Err(AttachmentError::Unavailable),
                }
            });
            let block = tokio::select! {
                biased;
                () = scope.cancel.cancelled() => return Err(AttachmentError::Cancelled),
                () = tokio::time::sleep_until(scope.expires) => return Err(AttachmentError::Expired),
                block = resolve => block?,
            };
            blocks.push(block.clone());
        }
        Ok(blocks)
    }
}
