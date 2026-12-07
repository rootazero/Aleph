//! Rerank provider trait and configuration
//!
//! Defines the cross-encoder reranking abstraction used by HTTP-based
//! reranking services (Jina, `SiliconFlow`, Voyage, Pinecone, vLLM).

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::AlephError;

/// Score returned by a cross-encoder reranking provider
#[derive(Debug, Clone)]
pub struct RerankResult {
    /// Index into the original documents slice
    pub index: usize,
    /// Relevance score from the cross-encoder model
    pub relevance_score: f32,
}

/// Cross-encoder reranking provider trait
#[async_trait]
pub trait RerankProvider: Send + Sync {
    /// Rerank documents against a query using a cross-encoder model
    ///
    /// # Arguments
    /// * `query` - The search query
    /// * `documents` - Documents to rerank
    /// * `top_n` - Maximum number of results to return
    async fn rerank(
        &self,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<Vec<RerankResult>, AlephError>;

    /// Unique identifier for this provider
    fn provider_id(&self) -> &str;
}

/// Available cross-encoder reranking providers
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RerankProviderType {
    /// Jina AI reranking API
    #[default]
    Jina,
    /// `SiliconFlow` reranking API
    SiliconFlow,
    /// Voyage AI reranking API
    Voyage,
    /// Pinecone reranking API
    Pinecone,
    /// vLLM-compatible reranking endpoint
    Vllm,
    /// Cohere reranking API (v2)
    Cohere,
}

pub(crate) fn provider_name(provider: &RerankProviderType) -> String {
    serde_json::to_value(provider)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "jina".to_string())
}

pub(crate) fn vault_key(provider_name: &str) -> String {
    format!("rerank:{provider_name}")
}

/// Configuration for cross-encoder reranking
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RerankConfig {
    /// Whether reranking is enabled
    #[serde(default)]
    pub enabled: bool,

    /// Which provider to use
    #[serde(default)]
    pub provider: RerankProviderType,

    /// Display name of a custom vLLM connection. An empty name uses the UI default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,

    /// API base URL (provider-specific default if empty)
    #[serde(default)]
    pub api_base: String,

    /// API key for authentication (runtime only — stored in vault, never serialized to config)
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub api_key: String,

    /// Model identifiers (first is the active model)
    #[serde(
        deserialize_with = "crate::config::types::serde_helpers::deserialize_models",
        alias = "model",
        default = "default_rerank_models"
    )]
    pub models: Vec<String>,

    /// Request timeout in milliseconds
    #[serde(default = "default_rerank_timeout")]
    pub timeout_ms: u64,

    /// Weight of rerank score in final blended score (0.0–1.0)
    #[serde(default = "default_rerank_weight")]
    pub rerank_weight: f32,

    /// Whether this provider has been verified via a successful test connection
    #[serde(default)]
    pub verified: bool,
}

fn default_rerank_models() -> Vec<String> {
    vec!["jina-reranker-v2-base-multilingual".to_string()]
}

const fn default_rerank_timeout() -> u64 {
    5000
}

const fn default_rerank_weight() -> f32 {
    0.6
}

impl Default for RerankConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: RerankProviderType::default(),
            custom_name: None,
            api_base: String::new(),
            api_key: String::new(),
            models: default_rerank_models(),
            timeout_ms: default_rerank_timeout(),
            rerank_weight: default_rerank_weight(),
            verified: false,
        }
    }
}

impl RerankConfig {
    /// Returns the active model (first in the list)
    #[must_use]
    pub fn default_model(&self) -> &str {
        self.models
            .first()
            .map_or("jina-reranker-v2-base-multilingual", |s| s.as_str())
    }
}
