//! Manual L1 compaction for the current host-authorized conversation.
use super::context_view::{failure, Host};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::context::compact::manual::{ManualCompactOptions, ManualCompactOutcome};
use crate::error::Result;
use crate::gateway::session_store::SessionStore;
use crate::tools::{execution_journal::ExecutionJournal, AlephTool};

/// Arguments for the `session_compact` tool
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct SessionCompactArgs {
    /// Ordered, disjoint inclusive [from_seq,to_seq] pairs from context_status.
    pub ranges: Option<Vec<(u64, u64)>>,
    /// Opaque context_status revision. A stale request makes no changes.
    pub revision: Option<String>,

    /// Optional focus for the summary, e.g. "keep every detail about the
    /// migration script, drop the debugging tangents". Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Your historical summary. Requires one range and its revision, excludes instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Output from `session_compact` tool
#[derive(Debug, Clone, Serialize)]
pub struct SessionCompactOutput {
    /// Conversational events folded into the summary
    pub compacted: usize,
    /// Events still replayed verbatim
    pub kept: usize,
    /// Estimated prompt tokens removed from every future turn
    pub tokens_saved: usize,
    /// Human-readable status message
    pub message: String,
}

/// Tool that compacts the current conversation's live context.
#[derive(Clone, Default)]
pub struct SessionCompactTool;

impl SessionCompactTool {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AlephTool for SessionCompactTool {
    const NAME: &'static str = "session_compact";
    const DESCRIPTION: &'static str =
        "Fold history without deleting originals. Supply summary for one range and revision from context_status, or optional instructions for generated summaries. With no ranges the recent tail stays verbatim. Context mode is unchanged.";

    type Args = SessionCompactArgs;
    type Output = SessionCompactOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let host = Host::current()?;
        Ok(render(
            &run(&host, args, None, ExecutionJournal::in_handler(), None).await?,
        ))
    }
}

/// The RPC has already checked metadata visibility. Tool callers use Host::current.
pub(crate) async fn compact_rpc(
    store: &dyn SessionStore,
    id: crate::session::service::SessionId,
    args: SessionCompactArgs,
) -> Result<ManualCompactOutcome> {
    run(&Host::authorized(id)?, args, None, None, Some(store)).await
}

pub async fn run_manual_compaction(
    session_key_str: &str,
    opts: ManualCompactOptions,
) -> Result<ManualCompactOutcome> {
    let id = crate::session::service::SessionId::from_key_string(session_key_str)
        .ok_or_else(|| failure("invalid session key"))?;
    run(
        &Host::authorized(id)?,
        SessionCompactArgs {
            instructions: opts.instructions,
            ..Default::default()
        },
        opts.keep_tokens,
        None,
        None,
    )
    .await
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static FIXTURE: (std::sync::Arc<dyn crate::session::SessionService>, std::sync::Arc<crate::context::fabric::ContextFabric>, fn() -> crate::context::compact::compactor::ContextCompactor);
}

async fn run(
    host: &Host,
    args: SessionCompactArgs,
    keep_tokens: Option<usize>,
    journal: Option<ExecutionJournal>,
    rpc_store: Option<&dyn SessionStore>,
) -> Result<ManualCompactOutcome> {
    host.check()?;
    crate::gateway::handoff::guard::require_original(&host.id, rpc_store)
        .await
        .map_err(failure)?;
    let dependencies = || {
        (
            crate::session::service::global_session_service(),
            host.fabric.clone(),
            crate::context::compact::manual::manual_compactor(),
        )
    };
    #[cfg(test)]
    let (service, fabric, compactor) = FIXTURE
        .try_with(|(s, f, make)| {
            (
                Some(s.clone()),
                host.fabric.clone().or_else(|| Some(f.clone())),
                Some(make()),
            )
        })
        .unwrap_or_else(|_| dependencies());
    #[cfg(not(test))]
    let (service, fabric, compactor) = dependencies();
    let service = service.ok_or_else(|| failure("session service unavailable"))?;
    let dispatch = journal
        .map(|j| j.compact_dispatch(&host.id, &service))
        .transpose()
        .map_err(failure)?;
    crate::context::compact::manual::compact_ranges_for_dispatch(
        &host.caller,
        service.as_ref(),
        compactor.as_ref(),
        fabric.as_deref(),
        &host.id,
        &ManualCompactOptions {
            instructions: args.instructions,
            keep_tokens,
        },
        args.ranges.as_deref(),
        args.revision.as_deref(),
        &host.cancel,
        crate::context::compact::folds::FoldTrigger::ManualCommand,
        dispatch,
        rpc_store,
        args.summary.as_deref(),
    )
    .await
    .map_err(failure)
}

/// Render an outcome into the tool's user-facing output shape.
#[must_use]
pub fn render(outcome: &ManualCompactOutcome) -> SessionCompactOutput {
    if outcome.compacted {
        return compacted_output(
            outcome.events_compacted,
            outcome.events_kept,
            outcome.tokens_saved(),
        );
    }
    let message = outcome.skipped_reason.clone().map_or_else(
        || "Nothing to compact.".to_string(),
        |reason| format!("Nothing to compact — {reason}."),
    );
    SessionCompactOutput {
        compacted: outcome.events_compacted,
        kept: outcome.events_kept,
        tokens_saved: outcome.tokens_saved(),
        message,
    }
}

pub(crate) fn compacted_output(
    compacted: usize,
    kept: usize,
    tokens_saved: usize,
) -> SessionCompactOutput {
    SessionCompactOutput {
        compacted, kept, tokens_saved,
        message: format!("🗜 Compacted {compacted} earlier message(s) into historical summaries; kept {kept} verbatim (~{tokens_saved} tokens freed per turn)."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::AlephTool;

    #[test]
    fn test_tool_definition() {
        let tool = SessionCompactTool::new();
        let def = AlephTool::definition(&tool);

        assert_eq!(def.name, "session_compact");
        assert!(!def.requires_confirmation);
    }

    #[test]
    fn instructions_are_part_of_the_model_facing_schema() {
        // `/compact <instructions>` is only reachable if the model (and the
        // slash arg mapper) can see the field.
        let tool = SessionCompactTool::new();
        let def = AlephTool::definition(&tool);
        let schema = serde_json::to_string(&def.parameters).unwrap();
        assert!(
            schema.contains("instructions"),
            "instructions must be exposed: {schema}"
        );
        assert!(
            !schema.contains("__session_key"),
            "the injected session key must stay hidden: {schema}"
        );
    }

    #[tokio::test]
    async fn test_empty_session_key_errors() {
        let tool = SessionCompactTool::new();
        let result = tool.call(SessionCompactArgs::default()).await;
        assert!(result.is_err());
    }

    #[test]
    fn skipped_outcome_renders_its_reason_and_zero_saving() {
        let out = render(&ManualCompactOutcome {
            compacted: false,
            events_compacted: 0,
            events_kept: 4,
            tokens_before: 0,
            tokens_after: 0,
            summary: String::new(),
            skipped_reason: Some("conversation already fits the verbatim tail budget".into()),
        });
        assert_eq!(out.tokens_saved, 0);
        assert!(out.message.contains("Nothing to compact"));
        assert!(out.message.contains("verbatim tail budget"));
    }

    #[test]
    fn compacted_outcome_reports_the_measured_saving_not_a_per_message_guess() {
        // The old RPC reported `deleted * 50`. This asserts the number comes
        // from the measured before/after, so that fabrication cannot come back.
        let out = render(&ManualCompactOutcome {
            compacted: true,
            events_compacted: 12,
            events_kept: 6,
            tokens_before: 9_000,
            tokens_after: 700,
            summary: "…".into(),
            skipped_reason: None,
        });
        assert_eq!(out.tokens_saved, 8_300);
        assert_eq!(out.compacted, 12);
        assert_eq!(out.kept, 6);
        assert!(out.message.contains("8300"));
    }
}

#[cfg(test)]
mod view_tool_contract {
    use super::*;
    use crate::builtin_tools::{ContextStatusTool, CtxSearchTool, SessionDecompressTool};
    use serde_json::json;

    #[test]
    fn old_args_and_discovery() {
        let old_args: SessionCompactArgs =
            serde_json::from_value(json!({"instructions":"focus"})).unwrap();
        assert_eq!(old_args.ranges, None);
        assert_eq!(old_args.revision, None);
        assert_eq!(old_args.summary, None);
        for (schema, keys) in [
            (
                AlephTool::definition(&SessionCompactTool),
                &["revision", "ranges", "instructions", "summary"][..],
            ),
            (AlephTool::definition(&ContextStatusTool), &["fold_id"][..]),
            (
                AlephTool::definition(&SessionDecompressTool::new()),
                &["depth", "source"][..],
            ),
            (
                AlephTool::definition(&CtxSearchTool::new()),
                &["source"][..],
            ),
        ] {
            let text = serde_json::to_string(&schema.parameters).unwrap();
            assert!(!text.contains("__session_key"));
            for key in keys {
                assert!(text.contains(key), "{text}");
            }
        }
    }

    #[tokio::test]
    async fn indexed_and_history_use_visible_originals_before_ranking() {
        use crate::context::fabric::{tool_admission::with_tool_admission, ContextFabric};
        use crate::session::{
            events::{Durability, SessionEvent, ToolOutput, ToolOutputMetadata, ToolResultSource},
            service::SessionId,
            store::{migrate_add_session_events, SessionEventStore, SqliteEventStore},
            tool_execution::ToolExecutionKey,
        };
        use crate::tools::{
            result_processing::{offload_indexed, RecoveryTools},
            result_store::{install_test_tool_result_store, ToolResultStore},
        };
        use std::sync::Arc;
        let db = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&db).unwrap();
        let store = Arc::new(SqliteEventStore::new(db));
        let id = SessionId::main(uuid::Uuid::new_v4().to_string());
        let session = id.to_key_string();
        let fabric = Arc::new(
            ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(
                crate::extension::registry::PluginRegistry::new(),
            )))
            .policy_store(store.clone())
            .build(),
        );
        let blobs = ToolResultStore::for_session(&install_test_tool_result_store(), &session);
        let turn_id = uuid::Uuid::new_v4();
        let mut events = Vec::new();
        for (call, word) in [
            ("plain-abcdefgh", "visibleword"),
            ("json-abcdefgi", "structuredword"),
            ("hidden-abcdefgh", "hiddenword"),
            ("plain-abcdefgj", "plainhit"),
        ] {
            let call_id = call.to_owned();
            let text = format!("{word} repeated searchable text\n").repeat(500);
            let text = if call.starts_with("json") {
                json!({"output":text}).to_string()
            } else {
                text
            };
            let primary = blobs.archive_raw(call, "bash", &text).unwrap();
            let offload = offload_indexed(
                Some(&blobs),
                call,
                "bash",
                &text,
                100,
                RecoveryTools {
                    ctx_search: true,
                    file_read: false,
                },
            )
            .unwrap();
            assert!(offload.sections.unwrap() > 0);
            events.push(SessionEvent::ToolCallRequested {
                turn_id,
                call_id: call_id.clone(),
                name: "bash".into(),
                input: json!({"word":word}),
                identity: None,
                at: 1,
            });
            if call.starts_with("hidden") {
                events.push(SessionEvent::ToolExecutionTracked {
                    key: ToolExecutionKey {
                        turn_id,
                        call_id: call_id.clone(),
                    },
                    parent: Some(ToolExecutionKey {
                        turn_id,
                        call_id: "parent".into(),
                    }),
                    operation_owner_user_id: None,
                    at: 0,
                });
            }
            events.push(SessionEvent::ToolResult {
                turn_id,
                call_id,
                output: ToolOutput {
                    value: json!("preview"),
                    metadata: ToolOutputMetadata {
                        source: Some(ToolResultSource::Archived(primary)),
                        ..Default::default()
                    },
                },
                at: 2,
            });
        }
        for call_id in ["nested-denied", "nested-error", "nested-missing"] {
            let key = ToolExecutionKey {
                turn_id,
                call_id: call_id.into(),
            };
            events.push(SessionEvent::tool_call_requested(
                turn_id,
                call_id.into(),
                "bash".into(),
                json!({"word":"hiddenword"}),
                None,
            ));
            events.push(SessionEvent::ToolExecutionTracked {
                key,
                parent: Some(ToolExecutionKey {
                    turn_id,
                    call_id: "parent".into(),
                }),
                operation_owner_user_id: None,
                at: 3,
            });
            events.push(match call_id {
                "nested-error" => SessionEvent::ToolError {
                    turn_id,
                    call_id: call_id.into(),
                    error: "hiddenword".into(),
                    delivery_unavailable: false,
                    at: 3,
                },
                "nested-denied" => SessionEvent::ToolCallDenied {
                    turn_id,
                    call_id: call_id.into(),
                    reason: "hiddenword".into(),
                    at: 3,
                },
                _ => SessionEvent::ToolResult {
                    turn_id,
                    call_id: call_id.into(),
                    output: ToolOutput {
                        value: json!("hiddenword"),
                        metadata: Default::default(),
                    },
                    at: 3,
                },
            });
        }
        let rows = events.into_iter().map(|e| (e, 0)).collect::<Vec<_>>();
        store
            .append_batch(&id, 1, &rows, None, Durability::Normal)
            .await
            .unwrap();
        let query = |source: Option<&str>| {
            serde_json::from_value(json!({"queries":["visibleword","structuredword","hiddenword","plainhit"],"limit":1,"source":source})).unwrap()
        };
        let outer = tokio_util::sync::CancellationToken::new();
        with_tool_admission(
            Some(fabric.clone()),
            session.clone(),
            outer.clone(),
            async {
                let indexed = CtxSearchTool::new().call(query(None)).await.unwrap();
                assert!(
                    indexed.results[0].hits.is_empty(),
                    "suffix collision cannot vouch for the visible call"
                );
                assert_eq!(indexed.results[1].hits.len(), 1);
                assert!(indexed.results[2].hits.is_empty());
                assert_eq!(indexed.results[3].hits.len(), 1);
                for source in ["outputs", "history"] {
                    let found = CtxSearchTool::new()
                        .call(query(Some(source)))
                        .await
                        .unwrap();
                    assert_eq!(found.results[0].hits.len(), 1);
                    assert_eq!(found.results[1].hits.len(), 1);
                    assert!(found.results[2].hits.is_empty());
                }
                assert!(SessionDecompressTool::new()
                    .call(
                        serde_json::from_value(json!({"source":"history","from_seq":1,"to_seq":9}))
                            .unwrap()
                    )
                    .await
                    .is_err());
                let before = store.load_head_seq(&id).await.unwrap();
                let page = SessionDecompressTool::new()
                    .call(
                        serde_json::from_value(
                            json!({"source":"history","from_seq":2,"to_seq":2,"max_tokens":120}),
                        )
                        .unwrap(),
                    )
                    .await
                    .unwrap();
                assert!(page.rendered.contains("visibleword"));
                assert!(page.next_from_byte.is_some());
                assert_eq!(store.load_head_seq(&id).await.unwrap(), before);
                store.retire_from(&id, 3).await.unwrap();
                let deleted = CtxSearchTool::new().call(query(None)).await.unwrap();
                assert!(deleted.results.iter().all(|r| r.hits.is_empty()));
            },
        )
        .await;
        assert!(!outer.is_cancelled());
        let other = SessionId::main(uuid::Uuid::new_v4().to_string());
        with_tool_admission(Some(fabric), other.to_key_string(), outer, async {
            let foreign = CtxSearchTool::new()
                .call(query(Some("history")))
                .await
                .unwrap();
            assert!(foreign.results.iter().all(|r| r.hits.is_empty()));
        })
        .await;
    }
    #[tokio::test]
    async fn a_forged_argument_is_never_a_host_witness() {
        let forged =
            json!({"__session_key":"agent:foreign:main", "query":"secret", "source":"history"});
        let foreign_search = CtxSearchTool::new()
            .call(serde_json::from_value(forged.clone()).unwrap())
            .await;
        assert!(foreign_search.is_err());
        assert!(ContextStatusTool
            .call(serde_json::from_value(forged.clone()).unwrap())
            .await
            .is_err());
        assert!(SessionCompactTool
            .call(serde_json::from_value(forged.clone()).unwrap())
            .await
            .is_err());
        assert!(SessionDecompressTool::new()
            .call(serde_json::from_value(json!({"__session_key":"agent:foreign:main"})).unwrap())
            .await
            .is_err());
    }
}
