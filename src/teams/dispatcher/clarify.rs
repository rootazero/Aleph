//! Dispatcher handling for workflow `clarify` steps.
//!
//! A clarify step never runs an agent. When the dispatcher selects a ready
//! clarify task it delivers the question to the originating channel and parks
//! the task in [`Paused`](crate::tasks::coordination::CoordTaskStatus::Paused).
//! The task row — with its [`ClarifyTaskMeta`] — is the **durable awaiting
//! record**: it survives a restart with no in-memory state. The inbound router
//! completes it with the user's answer, after which the dumb loop unblocks the
//! dependents on its next tick (R10 — no new scheduler, no reasoning).

use super::TeamDispatcher;
use crate::gateway::channel::{ChannelId, OutboundMessage};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::{
    merge_metadata_patch, CoordTask, CoordTaskUpdate, ScheduledClaim,
};
use crate::workflow::clarify::{
    ClarifyTaskMeta, CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY, CLARIFY_OWNER,
};

impl TeamDispatcher {
    /// Deliver a clarify step's question and park the task awaiting the reply.
    ///
    /// Failure modes all end in a terminal `Failed` status (with a clear reason)
    /// rather than a stalled task, so the DAG never hangs on an unanswerable
    /// clarification: dependents become `Unsatisfiable` and the run terminates.
    pub(crate) async fn handle_clarify_task(self: &Arc<Self>, task: &CoordTask) {
        let Some(meta) = ClarifyTaskMeta::from_metadata(&task.metadata) else {
            self.fail_task(task, "clarify task is missing its clarify metadata")
                .await;
            return;
        };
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
            .claim_scheduled_task(task, ScheduledClaim::Clarification)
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
                // Merge onto a FRESH read (not the pre-park snapshot) with an
                // explicit null-delete of the pending key: the coord lock
                // only excludes lock-acquiring dispatcher paths — a
                // concurrent `task_update` / `teams.update_task` merge-patch
                // never takes it, and a stale-snapshot base would clobber
                // such an edit (and could resurrect the pending stamp). A
                // failed stamp is logged: the janitor then re-delivers after
                // the grace window (duplicate question, never a stall).
                let fresh_meta = self
                    .coord_store
                    .get_task(&task.id)
                    .await
                    .ok()
                    .flatten()
                    .map_or_else(|| task.metadata.clone(), |t| t.metadata);
                if let Err(e) = self
                    .coord_store
                    .update_task(
                        &task.id,
                        CoordTaskUpdate {
                            metadata: Some(merge_metadata_patch(
                                &fresh_meta,
                                serde_json::json!({
                                    CLARIFY_DELIVERED_AT_KEY: Self::now_epoch(),
                                    CLARIFY_DELIVERY_PENDING_KEY: serde_json::Value::Null,
                                }),
                            )),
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
                self.fail_task(
                    task,
                    &format!(
                        "clarify: failed to deliver the question to channel '{}': {e}",
                        meta.channel_id
                    ),
                )
                .await;
            }
        }

        if let Err(e) = self.coord_store.release_lock(&task.id, CLARIFY_OWNER).await {
            tracing::debug!(task_id = %task.id, error = %e, "dispatcher: clarify lock release failed after delivery");
        }
    }
}
