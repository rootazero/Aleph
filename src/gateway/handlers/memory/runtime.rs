//! RPC adapters resolve a fresh admitted bundle instead of retaining services.

use crate::config::Config;
use crate::error::AlephError;
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::handlers::{dreaming, embedding_providers, graph, memory_config};
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, METHOD_NOT_FOUND,
    SERVICE_UNAVAILABLE,
};
use crate::gateway::security::SharedTokenManager;
use crate::memory::runtime::MemoryRuntime;
use crate::sync_primitives::Arc;
use crate::thinker::memory_context_provider::RuntimeMemoryContext;
use serde_json::json;
use tokio::sync::RwLock;

fn unavailable(request: JsonRpcRequest, runtime: &MemoryRuntime) -> JsonRpcResponse {
    JsonRpcResponse::error_with_data(
        request.id,
        SERVICE_UNAVAILABLE,
        "memory_unavailable",
        json!({ "state": runtime.status().state }),
    )
}

pub async fn handle_memory(
    request: JsonRpcRequest,
    runtime: Arc<MemoryRuntime>,
    app_config: Arc<RwLock<Config>>,
) -> JsonRpcResponse {
    match request.method.as_str() {
        "memory.reembed.status" => return super::handle_reembed_status(request, &runtime.reembed),
        "memory.reembed.cancel" => return super::handle_reembed_cancel(request, &runtime.reembed),
        _ => {}
    }
    let operation = match runtime.operation() {
        Ok(operation) => operation,
        Err(_) => return unavailable(request, &runtime),
    };
    let id = request.id.clone();
    let admitted = operation.clone();
    operation
        .run(async move {
            let services = admitted.services()?;
            let db = admitted.backend().clone();
            let response = match request.method.as_str() {
                "memory.stats" => {
                    super::handle_stats(request, services.raw_store.clone(), db).await
                }
                "memory.listFacts" => super::handle_list_facts(request, db).await,
                "projects.memory.list" => super::handle_project_memory(request, db).await,
                "memory.list_corrections" => {
                    super::handle_list_corrections(request, services.raw_store.clone(), db).await
                }
                "memory.trace" => {
                    super::handle_trace(
                        request,
                        services.raw_store.clone(),
                        db,
                        Some(Arc::new(RuntimeMemoryContext::new(runtime))),
                    )
                    .await
                }
                "memory.compress" => match &services.compression {
                    Some(compression) => super::handle_compress(request, compression.clone()).await,
                    None => JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        "Compression not available: missing AI or embedding provider",
                    ),
                },
                "memory.retrieve_with_trace" => {
                    memory_config::handle_retrieve_with_trace(
                        request,
                        db,
                        services.embedding.get_active_provider().await,
                        app_config,
                    )
                    .await
                }
                "dreaming.list_insights" => dreaming::handle_list_insights(request, db).await,
                "dreaming.run_now" => match &services.dream {
                    Some(dream) => match dream.run_now().await {
                        Ok(report) => JsonRpcResponse::success(
                            request.id,
                            json!({ "ok": true, "report": report }),
                        ),
                        Err(error) => JsonRpcResponse::error(
                            request.id,
                            INTERNAL_ERROR,
                            format!("dreaming.run_now failed: {error}"),
                        ),
                    },
                    None => JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        "dreaming.run_now failed: Dream daemon is not configured",
                    ),
                },
                _ => JsonRpcResponse::error(request.id, METHOD_NOT_FOUND, "Unknown Memory method"),
            };
            Ok::<_, AlephError>(response)
        })
        .await
        .unwrap_or_else(|error| JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string()))
}

pub async fn handle_embedding_runtime(
    request: JsonRpcRequest,
    runtime: Arc<MemoryRuntime>,
    app_config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    use embedding_providers::EmbeddingRuntimeState;

    let operation = match runtime.operation() {
        Ok(operation) => operation,
        Err(_) => return unavailable(request, &runtime),
    };
    let id = request.id.clone();
    let admitted = operation.clone();
    operation
        .run(async move {
            let services = admitted.services()?;
            let config = app_config.read().await;
            let live = services.embedding.active_snapshot().await;
            let status = embedding_providers::project_runtime_status(
                &config.memory.embedding,
                &vault,
                live.as_ref().and_then(|active| active.config.as_deref()),
                live.as_ref().map(|active| active.embedder.provider_id()),
            );
            if request.method == "embedding_providers.runtimeStatus" {
                return Ok(JsonRpcResponse::success(request.id, json!(status)));
            }

            let params: super::ReembedParams = match request.params.as_ref() {
                None | Some(serde_json::Value::Null) => Default::default(),
                Some(value) => match serde_json::from_value(value.clone()) {
                    Ok(params) => params,
                    Err(error) => {
                        return Ok(JsonRpcResponse::error(
                            request.id,
                            INVALID_PARAMS,
                            format!("Invalid re-embedding parameters: {error}"),
                        ));
                    }
                },
            };
            let reason = match status.state {
                EmbeddingRuntimeState::Ready
                    if params
                        .expected_provider_id
                        .as_ref()
                        .is_some_and(|expected| {
                            status.live_provider_id.as_ref() != Some(expected)
                        }) =>
                {
                    Some("embedding_target_changed")
                }
                EmbeddingRuntimeState::Ready => None,
                EmbeddingRuntimeState::RestartRequired => Some("embedding_restart_required"),
                EmbeddingRuntimeState::Unavailable => Some("embedding_unavailable"),
            };
            if let Some(reason) = reason {
                return Ok(JsonRpcResponse::error_with_data(
                    request.id,
                    SERVICE_UNAVAILABLE,
                    reason,
                    json!(status),
                ));
            }

            let Some(live) = live else {
                return Ok(JsonRpcResponse::error(
                    request.id,
                    SERVICE_UNAVAILABLE,
                    "embedding_unavailable",
                ));
            };
            let response = super::handle_owned_reembed(
                request.id,
                params,
                admitted,
                services.note_memory_dir.clone(),
                live.embedder,
                event_bus,
                runtime.reembed.clone(),
            );
            drop(config);
            Ok(response)
        })
        .await
        .unwrap_or_else(|error| JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string()))
}

pub async fn handle_graph(request: JsonRpcRequest, runtime: Arc<MemoryRuntime>) -> JsonRpcResponse {
    let operation = match runtime.operation() {
        Ok(operation) => operation,
        Err(_) => return unavailable(request, &runtime),
    };
    let id = request.id.clone();
    let admitted = operation.clone();
    operation
        .run(async move {
            let services = admitted.services()?;
            let response = match request.method.as_str() {
                "graph.query" => {
                    graph::handle_query_impl(request, admitted.backend().clone()).await
                }
                "graph.search" => {
                    graph::handle_search_impl(request, admitted.backend().clone()).await
                }
                "graph.node_detail" => {
                    graph::handle_node_detail_impl(request, admitted.backend().clone()).await
                }
                aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD => {
                    graph::handle_mutate_note(request, services.indexer.clone()).await
                }
                "graph.update_note" => {
                    graph::handle_update_note_impl(request, services.indexer.clone()).await
                }
                "graph.rename_note" => {
                    graph::handle_rename_note_impl(request, services.indexer.clone()).await
                }
                "graph.delete_note" => {
                    graph::handle_delete_note_impl(request, services.indexer.clone()).await
                }
                _ => JsonRpcResponse::error(request.id, METHOD_NOT_FOUND, "Unknown Graph method"),
            };
            Ok::<_, AlephError>(response)
        })
        .await
        .unwrap_or_else(|error| JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string()))
}
