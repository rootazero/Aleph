//! Dispatcher handling for workflow `clarify` steps.
//!
//! A clarify step never runs an agent. When the dispatcher selects a ready
//! clarify task it delivers the question to the originating channel and parks
//! the task in [`Paused`](crate::tasks::coordination::CoordTaskStatus::Paused).
//! The task row — with its [`ClarifyTaskMeta`] — is the **durable awaiting
//! record**: it survives a restart with no in-memory state. The inbound router
//! completes it with the user's answer, after which the dumb loop unblocks the
//! dependents on its next tick (R10 — no new scheduler, no reasoning).

use crate::gateway::channel::{ChannelId, OutboundMessage};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::scheduler::TaskScheduler;
use crate::tasks::coordination::{CoordTask, CoordTaskUpdate, ScheduledClaim, TaskMetadataUpdate};
use crate::workflow::clarify::{
    ClarifyTaskMeta, CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY,
};

impl TaskScheduler {
    /// Deliver a clarify step's question and park the task awaiting the reply.
    ///
    /// Failure modes all end in a terminal `Failed` status (with a clear reason)
    /// rather than a stalled task, so the DAG never hangs on an unanswerable
    /// clarification: dependents become `Unsatisfiable` and the run terminates.
    pub(crate) async fn handle_clarify_task(self: &Arc<Self>, task: &CoordTask) {
        let bound = match self.coord_store.task_run(&task.id).await {
            Ok(spec) => spec.is_some_and(|spec| !spec.authorization_digest.is_empty()),
            Err(error) => {
                tracing::warn!(%error,"Failed to resolve clarification origin");
                return;
            }
        };
        if !bound
            && !matches!(
                task.scope,
                crate::tasks::coordination::TaskScope::Team { .. }
            )
        {
            return;
        }
        let Some(meta) = ClarifyTaskMeta::from_metadata(&task.metadata) else {
            self.fail_task(task, "clarify task is missing its clarify metadata")
                .await;
            return;
        };
        // Run-bound questions are queued by the claim transaction. The scheduler
        // stamps delivery after persisting the question in the original conversation.
        if bound {
            if let Err(error) = self
                .coord_store
                .claim_scheduled_task(task, ScheduledClaim::Clarification)
                .await
            {
                tracing::warn!(task_id=%task.id,%error,"Failed to queue clarification");
            }
            return;
        }
        let Some(channels) = self.channels.as_ref().and_then(|c| c.get()).cloned() else {
            self.fail_task(
                task,
                "clarify steps require channel delivery, which is not available in this \
                 dispatcher (no channel registry wired or not yet initialised)",
            )
            .await;
            return;
        };
        if meta.channel_id.is_empty() || meta.conversation_id.is_empty() {
            self.fail_task(
                task,
                "clarify step has no originating channel — the workflow run was \
                 started without an interactive channel to reach the user",
            )
            .await;
            return;
        }

        let claimed = match self
            .coord_store
            .claim_scoped(&task.scope, task, ScheduledClaim::Clarification)
            .await
        {
            Ok(Some(claimed)) => claimed,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(task_id = %task.id, %error, "dispatcher: clarification claim failed");
                return;
            }
        };
        let task = &claimed;

        // Deliver the question to the originating channel.
        let message = OutboundMessage::text(meta.conversation_id.clone(), meta.rendered_prompt());
        match channels
            .send(&ChannelId::new(&meta.channel_id), message)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    task_id = %task.id,
                    channel = %meta.channel_id,
                    "dispatcher: clarify question delivered — awaiting user reply"
                );
                // Confirm delivery: swap the pending stamp for the delivered
                // stamp. The inbound router only consumes a session reply as
                // the answer when the question was actually asked, so an
                // undelivered question can never eat the user's next message.
                if let Err(e) = self
                    .coord_store
                    .complete_claim(
                        task,
                        CoordTaskUpdate {
                            metadata: Some(TaskMetadataUpdate(serde_json::json!({
                                CLARIFY_DELIVERED_AT_KEY: Self::now_epoch(),
                                CLARIFY_DELIVERY_PENDING_KEY: serde_json::Value::Null,
                            }))),
                            ..Default::default()
                        },
                    )
                    .await
                {
                    tracing::warn!(task_id = %task.id, error = %e, "dispatcher: failed to stamp clarify delivered marker");
                }
            }
            Err(e) => {
                // Nobody can ever answer — fail so dependents stop waiting.
                tracing::warn!(task_id = %task.id, error = %e, "dispatcher: clarify delivery failed");
                self.fail_claim(
                    task,
                    &format!(
                        "clarify: failed to deliver the question to channel '{}': {e}",
                        meta.channel_id
                    ),
                )
                .await;
            }
        }
    }
}
