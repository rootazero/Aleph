use std::{collections::BTreeMap, fs::File, path::PathBuf, time::Instant};

use async_trait::async_trait;
use futures::{stream::FuturesUnordered, StreamExt};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    artifacts::{ArtifactError, ArtifactStore},
    capability::codemode::{current_invocation, Invocation},
    error::{AlephError, Result},
    tools::{execution_journal::ExecutionJournal, turn_context, AlephTool},
};

use super::{
    apply::{self, ApplyError},
    batch::{
        apply_target, digest, repository_id, trusted_checkout, CandidateRef, WorkerBatchRequest,
        WorkerRun, WorkerStatus,
    },
    candidate::{CandidateDiff, Checkout},
    receipts::{
        Claim, FileOperationReceiptStore, OperationKey, OperationReceipt, OperationReceiptStore,
        ReceiptError, ReceiptState,
    },
    APPLY, START, STATUS,
};

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkerStatusRequest {
    pub operation_id: String,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplyCandidateRequest {
    pub operation_id: String,
    pub artifact_id: String,
    pub target_checkout: PathBuf,
}

#[derive(Clone)]
pub(crate) struct CodeWorkerStart;
#[derive(Clone)]
pub(crate) struct CodeWorkerStatus;
#[derive(Clone)]
pub(crate) struct CodeWorkerApply;

#[derive(Serialize, Deserialize)]
struct BatchStatus {
    base_oid: String,
    workers: BTreeMap<String, WorkerStatus>,
}

#[derive(Serialize, Deserialize)]
struct ApplyExpectation {
    repository_id: String,
    base_oid: String,
    tree: String,
}

#[derive(Clone)]
struct Ledger {
    root: PathBuf,
    session: String,
}

impl Ledger {
    async fn io<T: Send + 'static>(
        &self,
        operation: String,
        work: impl FnOnce(
                &FileOperationReceiptStore,
                OperationKey<'_>,
            ) -> std::result::Result<T, ReceiptError>
            + Send
            + 'static,
    ) -> Result<T> {
        let ledger = self.clone();
        tokio::task::spawn_blocking(move || {
            let store = FileOperationReceiptStore::new(ledger.root.join("receipts"));
            work(&store, OperationKey::new(&ledger.session, &operation))
        })
        .await
        .map_err(tool_error)?
        .map_err(tool_error)
    }

    async fn read(&self, operation: &str) -> Result<Option<OperationReceipt>> {
        self.io(operation.into(), |store, key| store.status(key))
            .await
    }

    async fn claim(&self, operation: &str, fingerprint: String, status: Value) -> Result<Claim> {
        self.io(operation.into(), move |store, key| {
            store.claim(key, &fingerprint, status)
        })
        .await
    }

    async fn write(
        &self,
        receipt: OperationReceipt,
        state: ReceiptState,
        status: Value,
    ) -> Result<OperationReceipt> {
        self.io(receipt.operation_id, move |store, key| {
            store.compare_and_transition(
                key,
                &receipt.request_fingerprint,
                receipt.revision,
                state,
                status,
            )
        })
        .await
    }

    async fn lock(&self, scope: &str, identity: &str) -> Result<Option<File>> {
        let directory = self.root.join("active");
        let filename = digest(&encode(&(scope, identity))?);
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&directory)?;
            let file = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(directory.join(filename))?;
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => Ok(Some(file)),
                Err(error)
                    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
        .await
        .map_err(tool_error)?
        .map_err(tool_error)
    }
}

fn tool_error(error: impl std::fmt::Display) -> AlephError {
    AlephError::tool(error.to_string())
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(tool_error)
}

fn wire(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(tool_error)
}

fn operation_id(id: &str) -> Result<&str> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(tool_error(
            "operation_id must have 1–128 ASCII letters, digits, dots, hyphens or underscores",
        ));
    }
    Ok(id)
}

fn worker_context() -> Result<(Invocation, Ledger, String, &'static ArtifactStore)> {
    let invocation = current_invocation()?;
    if ExecutionJournal::in_handler().is_none() {
        return Err(tool_error("Code workers require an execution journal"));
    }
    let turn =
        turn_context::current_turn_context().ok_or_else(|| tool_error("no active session turn"))?;
    if let Some(files) =
        crate::tools::fs_scope::current().filter(|scope| scope.task_session.is_some())
    {
        if files.outside_task(&files.base)
            || crate::sandbox::context::current_exec_workspace().as_deref()
                != Some(files.base.as_path())
        {
            return Err(tool_error(
                "Code worker workspace differs from worktree session",
            ));
        }
    }
    let root = crate::utils::paths::get_data_dir()
        .map_err(tool_error)?
        .join("code-workers");
    let artifacts =
        ArtifactStore::shared().ok_or_else(|| tool_error("artifact store unavailable"))?;
    Ok((
        invocation,
        Ledger {
            root,
            session: turn.session_key.to_key_string(),
        },
        turn.run_id,
        artifacts,
    ))
}

async fn batch_view(
    ledger: &Ledger,
    artifacts: &ArtifactStore,
    id: &str,
    receipt: OperationReceipt,
    active: bool,
) -> Result<Value> {
    let mut status: BatchStatus = serde_json::from_value(receipt.status).map_err(tool_error)?;
    let records = artifacts.list(&ledger.session).await.map_err(tool_error)?;
    for worker in status.workers.values_mut() {
        match worker {
            WorkerStatus::Pending if !active => *worker = WorkerStatus::Interrupted,
            WorkerStatus::Candidate { candidate }
                if !records
                    .iter()
                    .any(|record| record.id == candidate.artifact_id) =>
            {
                *worker = WorkerStatus::Evicted {
                    artifact_id: candidate.artifact_id.clone(),
                };
            }
            _ => {}
        }
    }
    Ok(
        json!({"operation_id": id, "active": active, "base_oid": status.base_oid, "workers": status.workers}),
    )
}

async fn persist_candidate(ledger: &Ledger, candidate: &CandidateRef) -> Result<()> {
    let key = format!("candidate/{}", candidate.artifact_id);
    let claim = ledger
        .claim(&key, candidate.patch_sha256.clone(), wire(candidate)?)
        .await?;
    let receipt = claim.into_receipt();
    if receipt.state == ReceiptState::Pending {
        let status = receipt.status.clone();
        ledger.write(receipt, ReceiptState::Settled, status).await?;
    }
    Ok(())
}

#[async_trait]
impl AlephTool for CodeWorkerStart {
    const NAME: &'static str = START;
    const DESCRIPTION: &'static str = "Run independently selected native models or configured ACP harnesses in separate Git worktrees pinned to one commit. Retain operation_id for status or a retry. Results can include reviewable candidate artifacts. The batch never applies candidates.";
    type Args = WorkerBatchRequest;
    type Output = Value;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        args.validate().map_err(tool_error)?;
        let id = operation_id(&args.operation_id)?.to_owned();
        let fingerprint = digest(&encode(&args)?);
        let operation = format!("batch/{id}");
        let (invocation, ledger, run_id, artifacts) = worker_context()?;
        let lock_id = format!("{}:{id}", ledger.session);
        let owner = ledger.lock("batch", &lock_id).await?;
        if let Some(receipt) = ledger.read(&operation).await? {
            if receipt.request_fingerprint != fingerprint {
                return Err(tool_error(ReceiptError::FingerprintMismatch));
            }
            let active = owner.is_none() && receipt.state == ReceiptState::Pending;
            return batch_view(&ledger, artifacts, &id, receipt, active).await;
        }
        let Some(_owner) = owner else {
            return Ok(json!({"status": "busy", "operation_id": id}));
        };
        let base = trusted_checkout().await.map_err(tool_error)?;
        let mut status = BatchStatus {
            base_oid: base.head.clone(),
            workers: args
                .workers
                .iter()
                .map(|worker| (worker.worker_id.clone(), WorkerStatus::Pending))
                .collect(),
        };
        let claim = ledger
            .claim(&operation, fingerprint, wire(&status)?)
            .await?;
        let mut receipt = match claim {
            Claim::Claimed(receipt) => receipt,
            Claim::Existing(receipt) => {
                return batch_view(&ledger, artifacts, &id, receipt, false).await
            }
        };
        let cancel = invocation.cancel.child_token();
        let _cancel_guard = cancel.clone().drop_guard();
        let run = WorkerRun {
            tools: &invocation.tools,
            artifacts,
            base: &base,
            session_key: &ledger.session,
            run_id: &run_id,
            cancel: cancel.clone(),
            deadline: invocation.deadline,
        };
        let mut running: FuturesUnordered<_> = args
            .workers
            .into_iter()
            .map(|worker| {
                let run = &run;
                async move { (worker.worker_id.clone(), run.run(worker).await) }
            })
            .collect();
        let timeout = tokio::time::sleep_until(tokio::time::Instant::from_std(invocation.deadline));
        tokio::pin!(timeout);
        while !running.is_empty() {
            let Some((worker, mut outcome)) = (tokio::select! {
                biased;
                () = &mut timeout, if !cancel.is_cancelled() => { cancel.cancel(); continue; }
                outcome = running.next() => outcome,
            }) else {
                break;
            };
            if let WorkerStatus::Candidate { candidate } = &outcome {
                if let Err(error) = persist_candidate(&ledger, candidate).await {
                    outcome = WorkerStatus::PublicationFailed {
                        error: error.to_string(),
                    };
                }
            }
            status.workers.insert(worker, outcome);
            let state = if running.is_empty() {
                ReceiptState::Settled
            } else {
                ReceiptState::Pending
            };
            receipt = ledger.write(receipt, state, wire(&status)?).await?;
        }
        batch_view(&ledger, artifacts, &id, receipt, false).await
    }
}

#[async_trait]
impl AlephTool for CodeWorkerStatus {
    const NAME: &'static str = STATUS;
    const DESCRIPTION: &'static str = "Read the current session's Code worker batch by operation_id. Returns worker outcomes and published candidate artifacts.";
    type Args = WorkerStatusRequest;
    type Output = Value;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let id = operation_id(&args.operation_id)?;
        let (_, ledger, _, artifacts) = worker_context()?;
        let owner = ledger
            .lock("batch", &format!("{}:{id}", ledger.session))
            .await?;
        let Some(receipt) = ledger.read(&format!("batch/{id}")).await? else {
            return Ok(
                json!({"status": if owner.is_some() { "not_found" } else { "busy" }, "operation_id": id}),
            );
        };
        let active = owner.is_none() && receipt.state == ReceiptState::Pending;
        batch_view(&ledger, artifacts, id, receipt, active).await
    }
}

#[async_trait]
impl AlephTool for CodeWorkerApply {
    const NAME: &'static str = APPLY;
    const DESCRIPTION: &'static str = "Apply one reviewed candidate artifact to the current trusted checkout. Supply its absolute path and a unique operation_id. The checkout must match the candidate base and be clean. Success stages the candidate without committing. Use the same operation_id to recover an interrupted response.";
    type Args = ApplyCandidateRequest;
    type Output = Value;

    fn requires_confirmation(&self) -> bool {
        true
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let id = operation_id(&args.operation_id)?;
        let artifact_id = operation_id(&args.artifact_id)?;
        let (invocation, ledger, _, artifacts) = worker_context()?;
        let target = apply_target(&args.target_checkout)
            .await
            .map_err(tool_error)?;
        let target_id = digest(target.root.as_os_str().as_encoded_bytes());
        let operation = format!("apply/{id}");
        let fingerprint = digest(&encode(&(artifact_id, &target_id))?);
        let Some(_owner) = ledger.lock("checkout", &target_id).await? else {
            return Ok(json!({"status": "busy", "operation_id": id}));
        };
        if let Some(receipt) = ledger.read(&operation).await? {
            return recover_application(&ledger, &target, receipt, &fingerprint).await;
        }
        let Some(receipt) = ledger.read(&format!("candidate/{artifact_id}")).await? else {
            return Ok(json!({"status": "candidate_not_found", "artifact_id": artifact_id}));
        };
        if receipt.state != ReceiptState::Settled {
            return Ok(json!({"status": "candidate_not_found", "artifact_id": artifact_id}));
        }
        let candidate: CandidateRef = serde_json::from_value(receipt.status).map_err(tool_error)?;
        let expectation = ApplyExpectation {
            repository_id: candidate.repository_id,
            base_oid: candidate.base_oid,
            tree: candidate.result_tree_oid,
        };
        if expectation.repository_id != repository_id(&target) {
            return Ok(json!({"status": "wrong_repository", "artifact_id": artifact_id}));
        }
        let (record, patch) = match artifacts.read(&ledger.session, artifact_id).await {
            Ok(artifact) => artifact,
            Err(ArtifactError::NotFound(_)) => {
                return Ok(json!({"status": "evicted", "artifact_id": artifact_id}))
            }
            Err(error) => return Err(tool_error(error)),
        };
        if record.run_id.as_deref() != Some(candidate.run_id.as_str())
            || digest(&patch) != candidate.patch_sha256
        {
            return Ok(json!({"status": "invalid_artifact", "artifact_id": artifact_id}));
        }
        if invocation.cancel.is_cancelled() || Instant::now() >= invocation.deadline {
            return Ok(json!({"status": "cancelled", "operation_id": id}));
        }
        let receipt = match ledger
            .claim(&operation, fingerprint.clone(), wire(&expectation)?)
            .await?
        {
            Claim::Claimed(receipt) => receipt,
            Claim::Existing(receipt) => {
                return recover_application(&ledger, &target, receipt, &fingerprint).await
            }
        };
        let base = Checkout {
            root: target.root.clone(),
            repository: target.repository.clone(),
            head: expectation.base_oid,
        };
        let diff = CandidateDiff {
            patch,
            tree: expectation.tree,
        };
        let result = apply::apply(&target.root, &base, &diff, &invocation.cancel).await;
        let status = match result {
            Ok(()) => json!({"status": "applied", "result_tree_oid": diff.tree}),
            Err(ApplyError::Uncertain) => {
                return Ok(json!({"status": "uncertain", "operation_id": id}))
            }
            Err(error) => json!({"status": apply_failure(&error), "error": error.to_string()}),
        };
        let settled = ledger.write(receipt, ReceiptState::Settled, status).await?;
        Ok(settled.status)
    }
}

fn apply_failure(error: &ApplyError) -> &str {
    match error {
        ApplyError::WrongRepository => "wrong_repository",
        ApplyError::Stale => "stale",
        ApplyError::Dirty => "dirty",
        ApplyError::Conflict => "conflict",
        ApplyError::Cancelled => "cancelled",
        ApplyError::Uncertain => "uncertain",
        ApplyError::Git(_) => "git_error",
    }
}

async fn recover_application(
    ledger: &Ledger,
    target: &Checkout,
    receipt: OperationReceipt,
    fingerprint: &str,
) -> Result<Value> {
    if receipt.request_fingerprint != fingerprint {
        return Err(tool_error(ReceiptError::FingerprintMismatch));
    }
    if receipt.state == ReceiptState::Settled {
        return Ok(receipt.status);
    }
    let expectation: ApplyExpectation =
        serde_json::from_value(receipt.status.clone()).map_err(tool_error)?;
    if expectation.repository_id == repository_id(target) {
        let base = Checkout {
            root: target.root.clone(),
            repository: target.repository.clone(),
            head: expectation.base_oid,
        };
        if matches!(
            apply::applied(&target.root, &base, &expectation.tree).await,
            Ok(true)
        ) {
            let final_status = json!({"status": "applied", "result_tree_oid": expectation.tree, "recovered": true});
            return Ok(ledger
                .write(receipt, ReceiptState::Settled, final_status)
                .await?
                .status);
        }
    }
    Ok(json!({"status": "uncertain"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::code_workers::candidate::{git_bytes, snapshot};

    #[tokio::test]
    async fn apply_retry_recovers_without_a_second_write() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git_bytes(root, None, &["init", "--quiet"], 4096)
            .await
            .unwrap();
        tokio::fs::write(root.join("tracked.txt"), "start\n")
            .await
            .unwrap();
        git_bytes(root, None, &["add", "tracked.txt"], 4096)
            .await
            .unwrap();
        git_bytes(
            root,
            None,
            &[
                "-c",
                "user.name=Worker test",
                "-c",
                "user.email=worker@test.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "baseline",
            ],
            4096,
        )
        .await
        .unwrap();
        let base = Checkout::resolve(root).await.unwrap();
        let worktree = crate::sandbox::worktree::create_at(root, &base.head, "retry", None)
            .await
            .unwrap();
        tokio::fs::write(worktree.path().join("tracked.txt"), "candidate\n")
            .await
            .unwrap();
        let child = Checkout::resolve(worktree.path()).await.unwrap();
        let diff = snapshot(&child, &base, 65536).await.unwrap().unwrap();
        worktree.cleanup().await.unwrap();

        let state = tempfile::tempdir().unwrap();
        let ledger = Ledger {
            root: state.path().into(),
            session: "retry-session".into(),
        };
        let key = "apply/retry";
        let expected = ApplyExpectation {
            repository_id: repository_id(&base),
            base_oid: base.head.clone(),
            tree: diff.tree.clone(),
        };
        let pending = ledger
            .claim(key, "candidate-fingerprint".into(), wire(expected).unwrap())
            .await
            .unwrap()
            .into_receipt();
        assert_eq!(
            recover_application(&ledger, &base, pending.clone(), "candidate-fingerprint")
                .await
                .unwrap()["status"],
            "uncertain"
        );
        apply::apply(root, &base, &diff, &Default::default())
            .await
            .unwrap();

        // A restarted caller has a durable intent and the committed Git effects.
        let recovered = recover_application(&ledger, &base, pending, "candidate-fingerprint")
            .await
            .unwrap();
        assert_eq!(recovered["status"], "applied");
        assert_eq!(recovered["recovered"], true);
        let settled = ledger.read(key).await.unwrap().unwrap();
        assert_eq!(settled.state, ReceiptState::Settled);
        tokio::fs::write(root.join("tracked.txt"), "subsequent edit\n")
            .await
            .unwrap();
        assert_eq!(
            recover_application(&ledger, &base, settled, "candidate-fingerprint")
                .await
                .unwrap(),
            recovered
        );
        assert_eq!(
            tokio::fs::read_to_string(root.join("tracked.txt"))
                .await
                .unwrap(),
            "subsequent edit\n"
        );
        assert_eq!(Checkout::resolve(root).await.unwrap().head, base.head);
    }
}
