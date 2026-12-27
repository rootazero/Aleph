//! Session Handlers
//!
//! RPC handlers for session management using the SQLite-backed `SessionManager`.

mod db_handlers;
#[cfg(unix)]
pub(crate) use db_handlers::create_main;
pub(crate) use db_handlers::{
    checked_selection, commit_directory, directory_committed, is_room, personal_key,
    project_directory, read_directory, switch_model_directory,
};

pub use db_handlers::{
    handle_acknowledge_db, handle_branch_checkpoint_db, handle_compact_db, handle_create_db,
    handle_delete_db, handle_delete_db_with_capture, handle_delete_db_with_runtime_capture,
    handle_directory, handle_history_db, handle_list_checkpoints_db, handle_list_db,
    handle_list_with_activity, handle_new_session_db, handle_patch_db, handle_patch_with_thinking,
    handle_preview_db, handle_reset_db, handle_restore_checkpoint_db, handle_set_topic_db,
    handle_truncate_db, handle_usage_db, ActivitySources, HistoryMessage,
};
