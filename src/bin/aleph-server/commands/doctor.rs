//! lock-policy: none
//!
//! `aleph doctor` — unified self-diagnosis + mechanical repair.
//!
//! Thin I/O shell over [`alephcore::diagnostics::DiagnosticEngine`]: build
//! the registry, run the chosen posture, render, and map "unresolved
//! problems" onto a non-zero exit code so CI can gate on it.
//!
//! The registry only reads `~/.aleph/data/` (the SQLite integrity check
//! opens read-only), and its two repairs cannot contend with a live
//! daemon: creating a missing data directory means no daemon is using it,
//! and clearing a stale holder sidecar happens only while the singleton
//! lock is free.

use alephcore::diagnostics::{DiagnosticEngine, Posture};

type CmdResult = Result<(), Box<dyn std::error::Error>>;

pub async fn handle_doctor_command(
    fix: bool,
    json: bool,
    only: Vec<String>,
    skip: Vec<String>,
    tool_operation: Option<String>,
) -> CmdResult {
    if let Some(key) = tool_operation {
        return read_tool_operation(&key, json).await;
    }
    let engine = DiagnosticEngine::default_registry()?;
    let posture = if fix {
        Posture::Fix
    } else if json {
        Posture::Lint
    } else {
        Posture::Inspect
    };

    let only_ref = if only.is_empty() {
        None
    } else {
        Some(only.as_slice())
    };
    let report = engine.run_with_filter(posture, only_ref, &skip).await;

    if json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.render_human());
    }

    // Exit non-zero when problems remain unresolved (CI / preflight gate).
    if !report.ok() {
        std::process::exit(1);
    }
    Ok(())
}

async fn read_tool_operation(key: &str, json: bool) -> CmdResult {
    use alephcore::session::store::SqliteEventStore;
    use alephcore::session::tool_execution::{read_operation_status, ToolOperationReader};
    use alephcore::session::SessionId;

    let session = SessionId::from_key_string(key).ok_or("invalid operation key")?;
    let db = alephcore::utils::paths::get_sessions_db_path()?;
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let status = read_operation_status(
        &SqliteEventStore::new(conn),
        &session,
        ToolOperationReader::Server,
    )
    .await?
    .ok_or("tool operation not found")?;
    if json {
        println!("{}", serde_json::to_string(&status)?);
    } else {
        println!("Tool execution {:?}", status.execution);
        println!("Delivery recorded {}", status.delivery_recorded);
    }
    Ok(())
}
