//! Memory module for context-aware local RAG
//!
//! This module provides functionality for storing and retrieving interaction memories
//! with context anchors (`window_title` + `session_id`).
//!
//! ## Architecture
//!
//! - **Storage**: `SQLite` + sqlite-vec via `store::sqlite::SqliteMemoryBackend`
//!
//! ## Storage Traits
//!
//! - `MemoryStore`: Fact CRUD, vector search, path operations
//! - `DreamStore`, `CompressionStore`: Specialized operations
//! - `NoteStore`: Knowledge Notes index operations

// Public submodules
pub mod assembler;
pub mod compression;
pub mod content_scanner;
pub mod context;
pub mod context_comptroller;
pub mod curated;
pub mod dreaming;
pub mod embedding_manager;
pub mod embedding_provider;
pub mod embedding_resolver;
pub mod embedding_signature;
pub mod events;
pub mod explain;
pub mod extensions;
pub mod flush;
pub mod insights;
mod markdown_frontmatter;
pub mod namespace;
pub mod note_retrieval;
pub mod notes;
pub mod project_scope;
pub mod reembed;
pub mod reflector;
pub mod rerank;
pub mod ripple;
pub mod runtime;
pub mod scratchpad;
pub mod session_compactor;
pub mod session_memory_mode;
pub mod session_reflection;
pub mod session_resume;
pub mod session_search_summary;
pub mod store;
pub mod streaming_scrubber;
pub mod tool_signal_sink;
pub mod transcript_indexer;
// workspace has been moved to gateway::agent_env (AgentEnvStore, SQLite-backed)

#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod proptest_enums;

// Re-export commonly used types
pub use compression::{
    CompressionScheduler, CompressionService, CompressionTrigger, SchedulerConfig,
};
pub use context::{
    CognitiveLayer, CompressionResult, FactSource, FactSpecificity, MemoryCategory, MemoryFact,
    MemoryLayer, NoteType, TemporalScope, compute_parent_path,
};
pub use context_comptroller::{
    ArbitratedContext, ComptrollerConfig, ContextComptroller, TokenBudget,
};
pub use dreaming::{DailyInsight, DreamStatus};
pub use embedding_manager::EmbeddingManager;
pub use embedding_provider::{
    EmbeddingProvider, RemoteEmbeddingProvider, create_provider as create_embedding_provider,
    truncate_and_normalize,
};
pub use events::{
    EventActor, MemoryEvent, MemoryEventEnvelope,
    commands::{
        ConsolidateCommand, CreateNoteCommand, DeleteNoteCommand, InvalidateNoteCommand,
        RecordNoteAccessCommand, RestoreNoteCommand, UpdateContentCommand,
    },
    handler::{DivergentFact, MemoryCommandHandler, ReconcileReport},
    projector::fold_events_to_note,
    traveler::MemoryTimeTraveler,
};
pub use explain::{ExplainedEvent, FactExplanation};
pub use insights::{ToolBreakdown, ToolUsageReport, aggregate_tool_usage};
pub use namespace::NamespaceScope;
pub use ripple::{RippleConfig, RippleResult, RippleTask};
pub use scratchpad::{PlanItem, PlanItemStatus, ScratchpadManager, ScratchpadSnapshot};
pub use streaming_scrubber::{DEFAULT_CLOSE_TAG, DEFAULT_OPEN_TAG, StreamingContextScrubber};
pub use transcript_indexer::{TranscriptIndexer, TranscriptIndexerConfig};
// SQLite store types (Phase 3)
pub use store::MemoryBackend;
pub use store::sqlite::SqliteMemoryBackend;
pub use store::types::ScoredFact;
// Workspace types are now canonical in gateway::agent_env; re-export for backward compatibility
pub use crate::gateway::agent_env::{AgentEnv, AgentEnvContext, AgentEnvFilter, DEFAULT_AGENT};
pub use session_compactor::{CompressResult, SessionCompactor, SessionCompactorConfig};
