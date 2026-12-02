//! A2A peer transport. Registration and provider lifecycle stay in Core.

mod http_client;
mod sse_stream;

pub use http_client::{
    A2AClient, DelegationResponse, DeliveryStatus, DispatchError, PreparedDelegation,
};
pub use sse_stream::{artifact_text, fold_stream, parse_sse_response, FoldedOutcome, SseStream};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Transport-only client pool, keyed by the caller's explicit peer identity.
/// It performs no registration, discovery, authorization, or card refresh.
#[derive(Clone, Default)]
pub struct ClientPool {
    clients: Arc<Mutex<HashMap<String, Arc<A2AClient>>>>,
}

impl ClientPool {
    pub fn insert(&self, peer_id: impl Into<String>, client: A2AClient) -> Arc<A2AClient> {
        let client = Arc::new(client);
        self.clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(peer_id.into(), Arc::clone(&client));
        client
    }

    pub fn get(&self, peer_id: &str) -> Option<Arc<A2AClient>> {
        self.clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(peer_id)
            .cloned()
    }

    pub fn remove(&self, peer_id: &str) -> Option<Arc<A2AClient>> {
        self.clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(peer_id)
    }
}

/// Backwards-compatible name for callers migrating from Core.
pub type A2AClientPool = ClientPool;
