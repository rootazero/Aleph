use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::artifacts::{ArtifactOrigin, ArtifactStore, MAX_ARTIFACT_BYTES};
use crate::sandbox::{context, worktree};
use crate::tools::scoped::ScopedToolService;

use super::candidate::{snapshot, CandidateError, Checkout};

const MAX_WORKERS: usize = 4;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkerBatchRequest {
    pub operation_id: String,
    pub workers: Vec<WorkerSpec>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkerSpec {
    pub worker_id: String,
    pub task: String,
    pub runtime: WorkerRuntime,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum WorkerRuntime {
    Native { model: String },
    Acp { harness_id: String },
}

impl WorkerBatchRequest {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if self.workers.is_empty() || self.workers.len() > MAX_WORKERS {
            return Err("choose between one and four workers");
        }
        let mut ids = BTreeSet::new();
        for worker in &self.workers {
            if !valid_worker_id(&worker.worker_id) || !ids.insert(&worker.worker_id) {
                return Err("worker IDs must be unique and consist of 1–64 ASCII letters, digits, hyphens or underscores");
            }
            if worker.task.trim().is_empty() || worker.task.len() > 16 * 1024 {
                return Err("worker task must contain between 1 and 16384 bytes of text");
            }
            let runtime = match &worker.runtime {
                WorkerRuntime::Native { model } => model,
                WorkerRuntime::Acp { harness_id } => harness_id,
            };
            if runtime.trim().is_empty() || runtime.len() > 256 {
                return Err("select a model or ACP harness for each worker");
            }
        }
        Ok(())
    }
}

fn valid_worker_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CandidateRef {
    pub artifact_id: String,
    pub repository_id: String,
    pub base_oid: String,
    pub result_tree_oid: String,
    pub worker_id: String,
    pub run_id: String,
    pub patch_sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum WorkerStatus {
    Pending,
    Interrupted,
    Cancelled,
    Empty,
    Oversize { max_bytes: usize },
    Failed { error: String },
    PublicationFailed { error: String },
    Candidate { candidate: CandidateRef },
    Evicted { artifact_id: String },
}

pub(super) fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn repository_id(checkout: &Checkout) -> String {
    digest(checkout.repository.as_os_str().as_encoded_bytes())
}

pub(super) async fn trusted_checkout() -> Result<Checkout, String> {
    let path = context::current_exec_workspace_binding()
        .map(|binding| binding.root().to_path_buf())
        .or_else(crate::projects::current_project_root)
        .ok_or("Code workers require a trusted checkout in the current session")?;
    let canonical = tokio::fs::canonicalize(&path)
        .await
        .map_err(|error| error.to_string())?;
    let checkout = Checkout::resolve(&canonical)
        .await
        .map_err(|error| error.to_string())?;
    if canonical != checkout.root {
        return Err("the trusted workspace must be a Git checkout root".into());
    }
    Ok(checkout)
}

pub(super) async fn apply_target(path: &Path) -> Result<Checkout, String> {
    if !path.is_absolute() {
        return Err("select the absolute path of the current checkout".into());
    }
    let target = tokio::fs::canonicalize(path)
        .await
        .map_err(|error| error.to_string())?;
    let checkout = trusted_checkout().await?;
    if target != checkout.root {
        return Err("the target must match the trusted checkout of the current session".into());
    }
    Ok(checkout)
}

pub(super) struct WorkerRun<'a> {
    pub tools: &'a ScopedToolService,
    pub artifacts: &'a ArtifactStore,
    pub base: &'a Checkout,
    pub session_key: &'a str,
    pub run_id: &'a str,
    pub cancel: CancellationToken,
    pub deadline: Instant,
}

impl WorkerRun<'_> {
    pub(super) async fn run(&self, worker: WorkerSpec) -> WorkerStatus {
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return WorkerStatus::Cancelled;
        }
        let mut checkout =
            match worktree::create_at(&self.base.root, &self.base.head, &worker.worker_id, None)
                .await
            {
                Ok(checkout) => checkout,
                Err(error) => return failed(error),
            };
        if let Some(context::ExecWorkspace::OwnedWorktree(parent)) =
            context::current_exec_workspace_binding()
        {
            checkout.retain_parent(parent);
        }
        let checkout = Arc::new(checkout);
        let status = self.execute_and_snapshot(&worker, &checkout).await;
        // Other owners may still be settling a cancelled invocation. The
        // handle cleans up once its final lease is released.
        if let Ok(checkout) = Arc::try_unwrap(checkout) {
            if let Err(error) = checkout.cleanup().await {
                tracing::warn!(worker_id = %worker.worker_id, %error, "worker checkout cleanup deferred");
            }
        }
        status
    }

    async fn execute_and_snapshot(
        &self,
        worker: &WorkerSpec,
        checkout: &Arc<worktree::WorktreeHandle>,
    ) -> WorkerStatus {
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return WorkerStatus::Cancelled;
        }
        let (tool, input) = match &worker.runtime {
            WorkerRuntime::Native { model } => (
                "subagent",
                json!({
                    "action": "run", "task": worker.task, "model": model,
                    "context": "fresh", "run_in_background": false,
                    "timeout_secs": self.deadline.saturating_duration_since(Instant::now()).as_secs().max(1),
                }),
            ),
            WorkerRuntime::Acp { harness_id } => {
                let Some(cwd) = checkout.path().to_str() else {
                    return failed("ACP requires a UTF-8 checkout path");
                };
                (
                    "acp_delegate",
                    json!({
                        "harness": harness_id, "prompt": worker.task, "cwd": cwd,
                        "session_name": worker.worker_id, "reuse_session": false,
                    }),
                )
            }
        };
        let output = context::with_exec_workspace_binding(
            Some(checkout.exec_workspace()),
            self.tools
                .execute_code_worker_child(tool, input, self.cancel.child_token()),
        )
        .await;
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return WorkerStatus::Cancelled;
        }
        match output {
            Err(error) => return failed(error),
            Ok(output)
                if output
                    .value
                    .get("hit_iteration_limit")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true) =>
            {
                return failed("native worker hit its iteration limit");
            }
            Ok(_) => {}
        }
        let resolved = match Checkout::resolve(checkout.path()).await {
            Ok(resolved) => resolved,
            Err(error) => return failed(error),
        };
        let candidate = match snapshot(&resolved, self.base, MAX_ARTIFACT_BYTES as usize).await {
            Ok(Some(candidate)) => candidate,
            Ok(None) => return WorkerStatus::Empty,
            Err(CandidateError::Oversize { limit }) => {
                return WorkerStatus::Oversize { max_bytes: limit }
            }
            Err(error) => return failed(error),
        };
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return WorkerStatus::Cancelled;
        }
        match self
            .artifacts
            .put(
                self.session_key,
                Some(self.run_id),
                ArtifactOrigin::Outbound,
                &format!("{}.diff", worker.worker_id),
                "text/x-diff",
                &candidate.patch,
            )
            .await
        {
            Ok(artifact) => WorkerStatus::Candidate {
                candidate: CandidateRef {
                    artifact_id: artifact.id,
                    repository_id: repository_id(self.base),
                    base_oid: self.base.head.clone(),
                    result_tree_oid: candidate.tree,
                    worker_id: worker.worker_id.clone(),
                    run_id: self.run_id.to_owned(),
                    patch_sha256: digest(&candidate.patch),
                },
            },
            Err(error) => WorkerStatus::PublicationFailed {
                error: error.to_string(),
            },
        }
    }
}

fn failed(error: impl std::fmt::Display) -> WorkerStatus {
    WorkerStatus::Failed {
        error: error.to_string().chars().take(512).collect(),
    }
}
