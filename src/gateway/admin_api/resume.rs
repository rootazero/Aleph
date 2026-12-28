//! `POST /v1/admin/resume` — on-demand resume from the CLI over IPC.
//!
//! The CLI half of `agent.resume`. Both land in
//! [`crate::gateway::handlers::resume::resume_named_session`], so the gate, the
//! status vocabulary and the counters are decided once; this module is
//! transport only.
//!
//! `aleph-server resume` is deliberately **not** a `LockOrIpc` command with a
//! local fallback. Resuming a run means re-entering the harness with the
//! session's provider, tools and workspace — there is no meaningful "do it
//! locally without the server" path, and a fallback that pretended otherwise
//! would either do nothing or start a second runtime beside the singleton. When
//! no server is running the honest answer is to say so.

use aleph_protocol::resume::ResumeReceipt;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;

use crate::gateway::admin_api::AdminApiState;
use crate::gateway::handlers::resume::{resume_named_session, ResumeOutcome, ResumeParams};
use crate::gateway::resume_coordinator::ResumeSurface;
use crate::gateway::router::SessionKey;

pub fn router() -> Router<AdminApiState> {
    Router::new()
        .route("/inspect", post(inspect_session))
        .route("/", post(resume_session))
}

#[derive(Debug, Deserialize)]
pub struct ResumeRequest {
    pub session_key: String,
}

async fn inspect_session(
    Json(body): Json<ResumeRequest>,
) -> Result<Json<ResumeParams>, (StatusCode, String)> {
    let id = SessionKey::from_key_string(&body.session_key)
        .ok_or((StatusCode::BAD_REQUEST, "invalid session_key".into()))?;
    let coordinator = crate::gateway::global_resume_coordinator().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "resume is unavailable".into(),
    ))?;
    let (incarnation, revision) = coordinator
        .admin_confirmation(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session unavailable".into()))?;
    Ok(Json(ResumeParams {
        session_key: body.session_key,
        incarnation,
        revision,
    }))
}

async fn resume_session(
    State(state): State<AdminApiState>,
    Json(body): Json<ResumeParams>,
) -> Result<Json<ResumeReceipt>, (StatusCode, String)> {
    // Both routes are protected by admin_auth_middleware. A local operator
    // has no WS identity and may act as every agent.
    let outcome =
        resume_named_session(&body, &state.session_store, None, ResumeSurface::Admin).await;
    match &outcome {
        ResumeOutcome::InvalidKey => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid session_key: {}", body.session_key),
        )),
        ResumeOutcome::NotFound => Err((
            StatusCode::NOT_FOUND,
            format!("no such session: {}", body.session_key),
        )),
        // Unreachable from this route today — the gate above is a no-op here
        // for the reason given at the call — but rendered rather than folded
        // into another arm. Folding it would mean this transport silently
        // reported a permission verdict as a 404 the day it *did* become
        // reachable (a future scoped admin identity), and that shape is a
        // puzzle, not a refusal.
        ResumeOutcome::AgentForbidden(agent_id) => Err((
            StatusCode::FORBIDDEN,
            format!("not authorized to run as agent '{agent_id}'"),
        )),
        ResumeOutcome::Unavailable => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "resume is unavailable: this server has no run executor wired".to_string(),
        )),
        ResumeOutcome::Failed(e) => Err((StatusCode::CONFLICT, e.clone())),
        // One constructor with the JSON-RPC face — see
        // [`crate::gateway::handlers::resume::ResumeOutcome::receipt`]. The
        // struct this route used to declare carried four of the nine counters,
        // so `delegated`, `busy`, `refused`, `skipped_unknown_age` and
        // `contradictions` were unreachable from the only surface an operator
        // actually calls.
        ResumeOutcome::Done { .. } => Ok(Json(outcome.receipt(&body.session_key))),
    }
}
