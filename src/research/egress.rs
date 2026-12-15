//! Per-call search consent, supplied by the research run after checking its revision.

use super::state::Destination;
use std::future::Future;

tokio::task_local! {
    static APPROVED: Vec<(String, String)>;
}

/// Both levels of `join_all` poll in this scope. An empty list permits no dispatch.
pub async fn with_policy<F: Future>(approved: Vec<(String, String)>, scope: F) -> F::Output {
    APPROVED.scope(approved, scope).await
}

/// Missing task-local state is an ordinary search. A queue failure must still block egress.
pub(crate) fn authorize(provider: &str, terms: &str) -> Result<(), &'static str> {
    authorize_target(Destination::Search(provider), terms)
}

pub(crate) fn authorize_fetch(url: &str) -> Result<(), &'static str> {
    authorize_target(Destination::Fetch, url)
}

fn authorize_target(target: Destination<'_>, terms: &str) -> Result<(), &'static str> {
    APPROVED
        .try_with(|approved| {
            let provider = target.key();
            if approved
                .iter()
                .any(|(name, query)| name == &provider && query == terms)
            {
                return super::runtime::validate_outbound()
                    .then_some(())
                    .ok_or("Research scope changed");
            }
            // Collect sibling requests even after the first one paused dispatch.
            // queue_query rechecks the run, scope generation and lease itself.
            super::queue_query(&provider, terms)
                .map_err(|_| "Could not request research search approval")?;
            Err("Research search requires approval for this provider and query")
        })
        .unwrap_or(Ok(()))
}

pub(crate) fn is_restricted() -> bool {
    APPROVED.try_with(|_| ()).is_ok()
}

/// A provider failure can echo the query in a URL or response body.
pub(crate) fn error_for_log(error: &crate::error::AlephError) -> &dyn std::fmt::Display {
    if is_restricted() {
        &"[private search]"
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::with_policy;
    use crate::error::{AlephError, Result};
    use crate::search::{SearchOptions, SearchProvider, SearchRegistry, SearchResult};
    use crate::sync_primitives::{Arc, Mutex};
    use async_trait::async_trait;

    #[derive(Default)]
    struct RecordingProvider {
        received: Mutex<Vec<String>>,
        fail: bool,
    }

    impl RecordingProvider {
        fn received_queries(&self) -> Vec<String> {
            self.received.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl SearchProvider for RecordingProvider {
        async fn search(&self, query: &str, _: &SearchOptions) -> Result<Vec<SearchResult>> {
            self.received.lock().unwrap().push(query.into());
            tokio::task::yield_now().await;
            if self.fail {
                return Err(AlephError::network("provider unavailable"));
            }
            Ok(vec![SearchResult::new(
                "title",
                "https://example.org/",
                "snippet",
            )])
        }

        fn name(&self) -> &str {
            // Both instances use the same adapter under different registered names.
            "adapter"
        }

        fn is_available(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn private_fallback_needs_own_consent() {
        let mut registry = SearchRegistry::new("primary");
        let primary = Arc::new(RecordingProvider {
            fail: true,
            ..Default::default()
        });
        let fallback = Arc::new(RecordingProvider::default());
        registry.add_provider("primary".into(), primary.clone());
        registry.add_provider("fallback".into(), fallback.clone());
        registry.set_fallback_providers(vec!["fallback".into()]);
        let options = SearchOptions::default();
        let mut approved = vec![("search:primary".into(), "private".into())];
        let result = with_policy(approved.clone(), registry.search("private", &options)).await;
        assert_eq!(primary.received_queries(), ["private"]);
        assert_eq!(fallback.received_queries(), Vec::<String>::new());
        assert!(matches!(result, Err(AlephError::PermissionDenied { .. })));

        approved.push(("search:fallback".into(), "private".into()));
        with_policy(approved, registry.search("private", &options))
            .await
            .unwrap();
        assert_eq!(fallback.received_queries(), ["private"]);
    }

    #[tokio::test]
    async fn private_multi_query_checks_each_named_provider_and_actual_terms() {
        let mut registry = SearchRegistry::new("first");
        let first = Arc::new(RecordingProvider::default());
        let second = Arc::new(RecordingProvider::default());
        registry.add_provider("first".into(), first.clone());
        registry.add_provider("second".into(), second.clone());
        let options = SearchOptions {
            providers: vec!["first".into(), "second".into()],
            ..Default::default()
        };
        let queries = [" alpha ".into(), "beta".into(), "Alpha".into()];
        let approved = vec![
            ("search:first".into(), "alpha".into()),
            ("search:second".into(), "beta".into()),
        ];
        with_policy(approved, registry.search_multi(&queries, &options))
            .await
            .unwrap();
        assert_eq!(first.received_queries(), ["alpha"]);
        assert_eq!(second.received_queries(), ["beta"]);
    }

    #[tokio::test]
    async fn provider_error_logs_hide_private_terms_only_in_scope() {
        let error = AlephError::network("query-sentinel");
        with_policy(vec![], async {
            assert!(!super::error_for_log(&error)
                .to_string()
                .contains("query-sentinel"));
        })
        .await;
        assert_eq!(super::error_for_log(&error).to_string(), error.to_string());
    }

    #[tokio::test]
    async fn empty_policy_blocks_in_its_own_scope_only() {
        let mut registry = SearchRegistry::new("primary");
        let provider = Arc::new(RecordingProvider::default());
        registry.add_provider("primary".into(), provider.clone());
        let options = SearchOptions::default();
        let (private, ordinary) = tokio::join!(
            with_policy(vec![], async {
                tokio::task::yield_now().await;
                registry.search("private", &options).await
            }),
            registry.search("ordinary", &options),
        );
        assert!(private.is_err());
        ordinary.unwrap();
        registry.search("later", &options).await.unwrap();
        assert_eq!(provider.received_queries(), ["ordinary", "later"]);
    }
}
