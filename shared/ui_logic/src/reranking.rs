/// Preset reranking provider metadata
pub struct RerankPreset {
    pub key: &'static str,
    pub name: &'static str,
    pub icon_color: &'static str,
    pub default_api_base: &'static str,
    pub default_model: &'static str,
}

pub const RERANK_PRESETS: &[RerankPreset] = &[
    RerankPreset {
        key: "jina",
        name: "Jina AI",
        icon_color: "#FF6B6B",
        default_api_base: "https://api.jina.ai/v1",
        default_model: "jina-reranker-v2-base-multilingual",
    },
    RerankPreset {
        key: "siliconflow",
        name: "SiliconFlow",
        icon_color: "#6C5CE7",
        default_api_base: "https://api.siliconflow.cn/v1",
        default_model: "BAAI/bge-reranker-v2-m3",
    },
    RerankPreset {
        key: "voyage",
        name: "Voyage AI",
        icon_color: "#00B4D8",
        default_api_base: "https://api.voyageai.com/v1",
        default_model: "rerank-2",
    },
    RerankPreset {
        key: "pinecone",
        name: "Pinecone",
        icon_color: "#1DB954",
        default_api_base: "https://api.pinecone.io",
        default_model: "pinecone-rerank-v0",
    },
    RerankPreset {
        key: "vllm",
        name: "vLLM",
        icon_color: "#FF9F1C",
        default_api_base: "http://localhost:8000/v1",
        default_model: "BAAI/bge-reranker-v2-m3",
    },
    RerankPreset {
        key: "cohere",
        name: "Cohere",
        icon_color: "#A78BFA",
        default_api_base: "https://api.cohere.com/v2",
        default_model: "rerank-v3.5",
    },
];
