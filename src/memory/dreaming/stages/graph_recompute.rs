//! Dreaming stage that requests a partition recompute and records its outcome.

use async_trait::async_trait;

use crate::error::AlephError;
use crate::memory::dreaming::recompute::{GraphRecomputeOwner, RecomputeOutcome};
use crate::memory::dreaming::DreamContext;
use crate::sync_primitives::Arc;

use super::DreamStage;

pub struct GraphRecomputeStage(pub(crate) Arc<GraphRecomputeOwner>);

#[async_trait]
impl DreamStage for GraphRecomputeStage {
    fn name(&self) -> &'static str {
        "graph_recompute"
    }

    async fn execute(&self, mut ctx: DreamContext) -> Result<DreamContext, AlephError> {
        let outcome = self
            .0
            .recompute(ctx.agent_id.clone(), ctx.indexer.store().clone())
            .await;
        ctx.report.graph_recompute = Some(match outcome {
            RecomputeOutcome::Published => "published".into(),
            RecomputeOutcome::Skipped(reason) => format!("skipped: {reason:?}"),
            RecomputeOutcome::Failed(error) => {
                tracing::warn!(agent = %ctx.agent_id, %error, "graph recompute failed");
                "failed".into()
            }
        });
        Ok(ctx)
    }
}
