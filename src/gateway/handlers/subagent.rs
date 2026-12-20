//! Subagent tree handler — read-only snapshot of the background sub-agent tree.
//!
//! `subagent.tree` returns the **flat** background sub-agent nodes for this
//! Core, optionally filtered to one root session. The panel rebuilds the
//! hierarchy with `aleph_protocol::build_tree`
//! — the same shared reconstruction it runs on each live `run.subagent_tree`
//! delta, so cold-start and live paths are byte-identical (one Rust tree
//! builder, compiled to WASM; no Python+TS-style double implementation).
//! Pure I/O (R4/R10) — no reasoning, no mutation.
//!
//! ## Request
//! ```json
//! { "root_session": "agent:session-key" }   // optional; omitted = whole Core
//! ```
//!
//! ## Response (success)
//! ```json
//! { "nodes": [ ...SubagentNode... ], "count": 3 }
//! ```

use std::collections::HashMap;

use serde_json::json;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::super::router::SessionKey;
use crate::gateway::session_store::SessionStore;
use crate::gateway::subagents::SubagentRunView;
use crate::gateway::visibility;
use crate::sync_primitives::Arc;

/// `subagent.tree` — snapshot the flat background sub-agent nodes for the panel.
///
/// P1 (spec §11-1c): `sessions` backs two visibility checks.
/// - `root_session` given → the Task-6 addressed-key pattern: resolve it and
///   deny with `visibility::not_found_response` unless visible.
/// - `root_session` omitted → an unrestricted caller sees this Core's full
///   tree. A scoped caller sees only nodes whose `root_session` is visible.
pub async fn handle_tree(
    request: JsonRpcRequest,
    sessions: Arc<dyn SessionStore>,
    view: &SubagentRunView,
) -> JsonRpcResponse {
    let root_session = request
        .params
        .as_ref()
        .and_then(|p| p.get("root_session"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let flat = match root_session {
        Some(raw) => {
            let key = match SessionKey::from_key_string(&raw) {
                Some(k) => k,
                None => {
                    return JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        "Invalid root_session format",
                    )
                }
            };
            match sessions.get_metadata(&key).await {
                Ok(Some(meta)) if visibility::session_visible(&meta) => {}
                _ => return visibility::not_found_response(request.id),
            }
            view.flat_nodes(Some(&key.to_key_string()))
        }
        None => {
            let all = view.flat_nodes(None);
            if visibility::visible_owner_filter().is_none() {
                all
            } else {
                // Memoize per distinct root_session so a tree with many nodes
                // under the same root pays one SessionStore lookup, not N.
                let mut resolved: HashMap<String, bool> = HashMap::new();
                let mut filtered = Vec::with_capacity(all.len());
                for node in all {
                    let visible = match resolved.get(&node.root_session) {
                        Some(&v) => v,
                        None => {
                            let v = match SessionKey::from_key_string(&node.root_session) {
                                Some(key) => matches!(
                                    sessions.get_metadata(&key).await,
                                    Ok(Some(meta)) if visibility::session_visible(&meta)
                                ),
                                None => false,
                            };
                            resolved.insert(node.root_session.clone(), v);
                            v
                        }
                    };
                    if visible {
                        filtered.push(node);
                    }
                }
                filtered
            }
        }
    };
    let count = flat.len();

    match serde_json::to_value(&flat) {
        Ok(nodes) => {
            JsonRpcResponse::success(request.id, json!({ "nodes": nodes, "count": count }))
        }
        Err(err) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("subagent.tree serialize failed: {err}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::background_tracker::SpawnMeta;
    use crate::gateway::caller_identity::CALLER_USER;
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::gateway::subagents::SubagentsCapability;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    fn sessions() -> (TempDir, Arc<dyn SessionStore>) {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .expect("file session store"),
        );
        (tmp, store)
    }

    async fn create_session(
        sessions: &Arc<dyn SessionStore>,
        session_key: &str,
        owner: Option<&str>,
    ) {
        let key = SessionKey::from_key_string(session_key).expect("valid session_key fixture");
        let attribution = owner.map(crate::scope::ScopeAttribution::personal);
        crate::scope::with_scope(attribution, sessions.get_or_create(&key))
            .await
            .expect("get_or_create");
    }

    fn unique_session_key() -> String {
        format!("agent:main:t-{}", uuid::Uuid::new_v4().simple())
    }

    fn register(capability: &SubagentsCapability, request_id: &str, root_session: &str) {
        capability.tracker().register_with_meta(
            request_id.to_string(),
            CancellationToken::new(),
            "a task".to_string(),
            SpawnMeta {
                parent_id: None,
                depth: 1,
                root_session: root_session.to_string(),
                model: None,
                child_session: None,
            },
        );
    }

    #[tokio::test]
    async fn collaboration_round1_disabled_tree_is_private_and_does_not_revive_handles() {
        use crate::capability::{
            ownership::OwnershipTree, projection_host::ProjectionHost, provider::ProviderState,
        };
        use crate::gateway::handlers::HandlerRegistry;
        use crate::tools::registry::ToolHandlerRegistry;
        let root = unique_session_key();
        let (dir, sess) = sessions();
        create_session(&sess, &root, Some("alice")).await;
        let capability = Arc::new(SubagentsCapability::default());
        capability
            .configure_provider(dir.path().join("aleph-server"), true, None, 1)
            .await;
        register(&capability, "request", &root);
        let host =
            ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
        assert!(host.wait_until_ready().await);
        let mut handlers = HandlerRegistry::empty();
        let source = capability.clone();
        handlers.register("subagent.tree", move |req| {
            let source = source.clone();
            let sess = sess.clone();
            async move { handle_tree(req, sess, source.view()).await }
        });
        let config = tokio::sync::RwLock::new(crate::Config::default());
        host.mount_collaboration(&mut handlers, &capability, &config.read().await.execution)
            .await
            .unwrap();
        let old = handlers.bind_operation("subagent.tree").unwrap();
        config.write().await.execution.subagents_enabled = false;
        capability.sync_provider_config(&config).await.unwrap();
        assert!(handlers.bind_operation("subagent.tree").is_err());
        assert_eq!(
            capability.ensure_enabled().await.unwrap_err(),
            aleph_protocol::subagents_provider::ProviderFault::Unavailable(
                "Subagents is disabled".into()
            )
        );
        let addressed = tree_request(Some(&root));
        assert_eq!(
            CALLER_USER
                .scope(Some("alice".into()), handlers.handle(&addressed))
                .await
                .result
                .unwrap()["count"],
            1
        );
        assert!(CALLER_USER
            .scope(Some("bob".into()), handlers.handle(&addressed))
            .await
            .error
            .is_some());
        assert_eq!(
            CALLER_USER
                .scope(Some("bob".into()), handlers.handle(&tree_request(None)))
                .await
                .result
                .unwrap()["count"],
            0
        );
        assert_eq!(capability.worker_state(), ProviderState::Disabled);
        config.write().await.execution.subagents_enabled = true;
        capability.sync_provider_config(&config).await.unwrap();
        assert!(old.invoke(&host.facade(), addressed.clone()).await.is_err());
        assert!(handlers.handle(&addressed).await.result.is_some());
        assert_eq!(capability.worker_state(), ProviderState::Cold);
        config.write().await.execution.subagents_enabled = false;
        capability.sync_provider_config(&config).await.unwrap();
        host.mount_collaboration(
            &mut HandlerRegistry::empty(),
            &capability,
            &config.read().await.execution,
        )
        .await
        .unwrap();
        assert!(handlers.handle(&addressed).await.error.is_some());
        capability.shutdown().await;
        let _ = host.close_and_await().await;
    }

    fn tree_request(root_session: Option<&str>) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "subagent.tree".to_string(),
            params: root_session.map(|r| json!({ "root_session": r })),
            id: Some(json!(1)),
        }
    }

    #[tokio::test]
    async fn two_core_instances_do_not_share_subagent_rows() {
        use crate::gateway::handlers::gateway_metrics::handle_gateway_metrics_subagent_concurrency;

        let root = unique_session_key();
        let (_first_dir, first_sessions) = sessions();
        let (_second_dir, second_sessions) = sessions();
        let first = SubagentsCapability::default();
        let second = SubagentsCapability::default();
        create_session(&first_sessions, &root, Some("u-alice")).await;
        create_session(&second_sessions, &root, Some("u-alice")).await;
        register(&first, &format!("req-{root}"), &root);

        let (first_tree, second_tree) = CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                (
                    handle_tree(tree_request(Some(&root)), first_sessions, first.view()).await,
                    handle_tree(tree_request(Some(&root)), second_sessions, second.view()).await,
                )
            })
            .await;
        let metrics_request = || {
            JsonRpcRequest::with_id(
                "gateway.metrics.subagent_concurrency",
                Some(json!({ "scope": root })),
                json!(1),
            )
        };
        let first_metrics =
            handle_gateway_metrics_subagent_concurrency(metrics_request(), first.view()).await;
        let second_metrics =
            handle_gateway_metrics_subagent_concurrency(metrics_request(), second.view()).await;

        assert_eq!(first_tree.result.unwrap()["count"], 1);
        assert_eq!(second_tree.result.unwrap()["count"], 0);
        assert_eq!(
            first_metrics.result.unwrap()["subagent_concurrency"]["running_total"],
            1
        );
        assert_eq!(
            second_metrics.result.unwrap()["subagent_concurrency"]["running_total"],
            0
        );
    }

    /// `root_session` given, visible: the addressed-key pattern lets it
    /// through unchanged (pre-P1 behaviour for a session the caller owns).
    #[tokio::test]
    async fn addressed_root_session_visible_returns_its_nodes() {
        let root = unique_session_key();
        let (_tmp, sess) = sessions();
        let capability = SubagentsCapability::default();
        create_session(&sess, &root, Some("u-alice")).await;
        register(&capability, &format!("req-{root}"), &root);

        let resp = CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_tree(tree_request(Some(&root)), sess, capability.view()).await
            })
            .await;
        let result = resp.result.expect("success");
        assert_eq!(result["count"], 1);
    }

    /// P1: `root_session` given but owned by someone else — NOT_FOUND, same
    /// shape a genuinely unknown root_session would produce (no oracle).
    #[tokio::test]
    async fn addressed_root_session_denies_a_foreign_owner() {
        let root = unique_session_key();
        let (_tmp, sess) = sessions();
        let capability = SubagentsCapability::default();
        create_session(&sess, &root, Some("u-alice")).await;
        register(&capability, &format!("req-{root}"), &root);

        let resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_tree(tree_request(Some(&root)), sess, capability.view()).await
            })
            .await;
        assert_eq!(
            resp.error.expect("expected error").code,
            crate::gateway::protocol::RESOURCE_NOT_FOUND
        );
    }

    /// Omitted `root_session`, unrestricted caller: whole-process view is
    /// unchanged from pre-P1 — the zero-change guarantee for internal/cron/
    /// single-user callers every predicate in `gateway::visibility` upholds.
    /// Asserted by checking the two fresh roots THIS test registered are
    /// both present, not by an exact total (the tracker is process-global
    /// and shared with every other test in this module).
    #[tokio::test]
    async fn omitted_root_session_unrestricted_keeps_whole_process_view() {
        let root_a = unique_session_key();
        let root_b = unique_session_key();
        let (_tmp, sess) = sessions();
        create_session(&sess, &root_a, Some("u-alice")).await;
        create_session(&sess, &root_b, Some("u-bob")).await;
        let capability = SubagentsCapability::default();
        register(&capability, &format!("req-{root_a}"), &root_a);
        register(&capability, &format!("req-{root_b}"), &root_b);

        let resp = handle_tree(tree_request(None), sess, capability.view()).await;
        let result = resp.result.expect("success");
        let nodes = result["nodes"].as_array().expect("nodes array");
        let roots: std::collections::HashSet<&str> = nodes
            .iter()
            .filter_map(|n| n["root_session"].as_str())
            .collect();
        assert!(
            roots.contains(root_a.as_str()) && roots.contains(root_b.as_str()),
            "unrestricted caller sees every root, including both fresh ones: {roots:?}"
        );
    }

    /// P1's own acceptance case: omitted `root_session` as a member lists
    /// only trees whose session that member owns — never an error, an empty
    /// (or partial) tree is a valid answer.
    #[tokio::test]
    async fn omitted_root_session_scoped_caller_sees_only_own_trees() {
        let alice_root = unique_session_key();
        let bob_root = unique_session_key();
        let (_tmp, sess) = sessions();
        create_session(&sess, &alice_root, Some("u-alice")).await;
        create_session(&sess, &bob_root, Some("u-bob")).await;
        let capability = SubagentsCapability::default();
        register(&capability, &format!("req-{alice_root}"), &alice_root);
        register(&capability, &format!("req-{bob_root}"), &bob_root);

        let resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_tree(tree_request(None), sess, capability.view()).await
            })
            .await;
        let result = resp.result.expect("success, not an error");
        let nodes = result["nodes"].as_array().expect("nodes array");
        assert!(
            nodes.iter().any(|n| n["root_session"] == bob_root.as_str()),
            "bob's own tree must be present: {nodes:?}"
        );
        assert!(
            !nodes
                .iter()
                .any(|n| n["root_session"] == alice_root.as_str()),
            "alice's tree must be omitted: {nodes:?}"
        );
    }
}
