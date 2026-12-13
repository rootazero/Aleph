//! One fixed Git dialogue per existing supervised process row.
use super::shell_authority::ShellAuthority;
use crate::approval::OperatorApprovalRequester;
use crate::builtin_tools::{
    bash_interaction::{Interaction, Prompt},
    code_exec::CodeExecOutput,
    process_registry::{encode_session_label, process_registry, RegisterOutcome},
};
use crate::sandbox::{
    provider::{GitJob, GitSubmission},
    shell_lifecycle::{ShellEffectDenied as Denied, ShellLifecycle},
};
use crate::tools::ScopedToolService;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const LIFETIME: Duration = Duration::from_secs(180);

pub(crate) struct Dialogue {
    started: Instant,
    authorization: Arc<ShellAuthority>,
    repository: Repository,
    control: Arc<ShellLifecycle>,
    state: Mutex<State>,
}
struct State {
    job: Option<GitJob>,
    question: Prompt,
    closed: bool,
}

struct CancelOnDrop(Option<Arc<ShellLifecycle>>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(control) = self.0.take() {
            control.request_cancel();
        }
    }
}

fn prompt(id: u64, question: &Prompt, result: Option<&str>) -> Value {
    json!({"process_id":id,"status":"awaiting_input","prompt_id":question.id,"object_id_hex_len":question.field,"object_type":result})
}

fn finish(id: u64, started: Instant, success: bool) {
    process_registry().complete(
        id,
        CodeExecOutput {
            success,
            exit_code: if success { 0 } else { -1 },
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: started.elapsed().as_millis() as u64,
            language: "bash".into(),
            truncated: None,
            stdout_truncated_bytes: 0,
            stderr_truncated_bytes: 0,
            advisory: None,
        },
    );
}

impl Dialogue {
    pub(crate) async fn start(
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        cancel: &CancellationToken,
    ) -> Result<Value, Denied> {
        let started = Instant::now();
        let deadline = started + LIFETIME;
        let auth = Arc::new(ShellAuthority::bind(service, deadline).await?);
        let route = service.shell_route()?;
        let disconnected = route.origin.disconnected.clone();
        let session = route.session.clone();
        let workspace = auth
            .workspace()
            .directory()
            .try_clone()
            .map_err(|_| Denied::Stale)?;
        let repository = tokio::task::spawn_blocking(move || Repository::pin(&workspace))
            .await
            .map_err(|_| Denied::Stale)??;
        let question = Prompt::git(repository.hex_len).map_err(|_| Denied::NotWritable)?;
        auth.check_before_approval(service, cancel).await?;
        let prepared = auth
            .sandbox()
            .prepare_git(
                auth.workspace(),
                session.clone(),
                deadline.saturating_duration_since(Instant::now()),
            )
            .await
            .map_err(|_| Denied::PolicyBlocked)?;
        auth.check_before_approval(service, cancel).await?;
        repository.current(auth.workspace().path())?;
        let launch = prepared
            .confirm(&super::shell_authority::WorkspaceRule {
                authority: &auth,
                service,
                cancel,
            })
            .await
            .map_err(|_| Denied::PolicyBlocked)?;
        repository.current(auth.workspace().path())?;
        let attempt = auth
            .prepare_start(service, &launch, approval, cancel)
            .await?;
        let control = Arc::new(ShellLifecycle::default());
        let registry = process_registry();
        let RegisterOutcome::Registered(id) = registry.reserve_shell(
            "git (git_object_type)",
            Some(encode_session_label(&session)),
            control.clone(),
        ) else {
            return Err(Denied::Busy);
        };
        let mut guard = CancelOnDrop(Some(control.clone()));
        let result = attempt
            .commit_git(|| {
                control.with_live_shell(|| {
                    let identity = repository.current(auth.workspace().path())?;
                    let job = launch.start(auth.workspace(), identity, repository.hex_len as u8)?;
                    control.dispatched_to_provider();
                    Ok(job)
                })
            })
            .await;
        let (job, publication) = match result {
            Ok(job) => job,
            Err(error) => {
                let _ = control.cancel_before_spawn();
                finish(id, started, false);
                return Err(error);
            }
        };
        let retired = job.retirement();
        let dialogue = Arc::new(Self {
            started,
            authorization: auth.clone(),
            repository,
            control: control.clone(),
            state: Mutex::new(State {
                job: Some(job),
                question,
                closed: false,
            }),
        });
        let mut state = dialogue.state.lock().await;
        let supervisor = dialogue.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = supervisor.control.cancelled() => (),
                _ = disconnected.cancelled() => supervisor.control.request_cancel(),
                _ = retired.cancelled() => supervisor.control.request_cancel(),
                _ = tokio::time::sleep_until(deadline.into()) => supervisor.control.request_cancel(),
            }
            let mut state = supervisor.state.lock().await;
            let Some(mut job) = state.job.take() else {
                return;
            };
            if job.stop().await {
                supervisor.control.reaped(true);
            }
            finish(id, started, false);
        });
        let job = state.job.as_mut().ok_or(Denied::Stale)?;
        tokio::select! {biased; _=cancel.cancelled()=>return Err(Denied::Expired),_=control.cancelled()=>return Err(Denied::Expired), result=job.ready()=>result?}
        control.ready();
        let first = publication
            .publish(|| {
                dialogue.repository.current(auth.workspace().path())?;
                let _job = state.job.as_ref().ok_or(Denied::Stale)?.approval_guard()?;
                // The registry may cancel while holding its lock. Do not hold the
                // lifecycle fence while attaching the dialogue.
                if !registry.attach_dialogue(id, &control, dialogue.clone())
                    || control.cancellation_requested()
                {
                    return Err(Denied::Stale);
                }
                Ok(prompt(id, &state.question, None))
            })
            .await?;
        guard.0 = None;
        Ok(first)
    }

    pub(crate) async fn interact(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        cancel: &CancellationToken,
        action: Interaction,
    ) -> Result<Value, Denied> {
        let mut state = self.state.try_lock().map_err(|_| Denied::Busy)?;
        let (id, bytes) = match &action {
            Interaction::Answer {
                id,
                prompt_id,
                answer,
            } if !state.closed => (
                *id,
                Some(
                    state
                        .question
                        .encode(prompt_id, answer)
                        .map_err(|_| Denied::NotWritable)?,
                ),
            ),
            Interaction::Close { id } if state.closed => {
                if !self.authorization.same_route(service) {
                    return Err(Denied::Stale);
                }
                return Ok(json!({"status":"already_closed","process_id":id}));
            }
            Interaction::Close { id } => (*id, None),
            _ => return Err(Denied::NotWritable),
        };
        let close = bytes.is_none();
        let job = state.job.as_mut().ok_or(Denied::Stale)?;
        let attempt = tokio::select! {
            biased;
            _ = self.control.cancelled() => return Err(Denied::Stale),
            r = self.authorization.prepare(service, &action, || {
                let live = self.control.live_guard().ok()?;
                self.repository.current(self.authorization.workspace().path()).ok()?;
                Some((live, job.approval_guard().ok()?))
            }, approval, cancel) => r?,
        };
        let (submission, publication) = attempt
            .commit_git(|| {
                self.control.with_live_shell(|| {
                    self.repository
                        .current(self.authorization.workspace().path())?;
                    job.send(bytes)
                })
            })
            .await?;
        let mut guard = CancelOnDrop(Some(self.control.clone()));
        if matches!(submission, GitSubmission::Unknown) {
            return Ok(json!({"process_id":id,"status":"outcome_unknown","stopping":true}));
        }
        let reply = tokio::select! {biased; _=cancel.cancelled()=>Err(Denied::Expired),_=self.control.cancelled()=>Err(Denied::Expired),r=job.reply(close)=>r};
        let Ok(reply) = reply else {
            return Ok(json!({"process_id":id,"status":"outcome_unknown","stopping":true}));
        };
        // A terminal receipt has already retired its transport route. Recheck
        // the requester for both results and the active route for a new prompt.
        let result = publication
            .publish(|| {
                let _live = self.control.live_guard()?;
                self.repository
                    .current(self.authorization.workspace().path())?;
                if close {
                    Ok(json!({"process_id":id,"status":"closed"}))
                } else {
                    let State { job, question, .. } = &mut *state;
                    let _job = job.as_ref().ok_or(Denied::Stale)?.approval_guard()?;
                    *question = Prompt::git(question.field).map_err(|_| Denied::Stale)?;
                    Ok(prompt(id, question, reply))
                }
            })
            .await;
        if close {
            state.closed = true;
            state.job.take();
            self.control.reaped(false);
            finish(id, self.started, true);
            self.control.request_cancel();
        }
        if close || result.is_ok() {
            guard.0 = None;
        }
        Ok(result.unwrap_or_else(
            |_| json!({"process_id":id,"status":"outcome_unknown","stopping":true}),
        ))
    }
}

// Inspect only a bounded regular local config. Never ask Git to evaluate includes.
use aleph_sandbox_provider_ipc::git_workspace::WorkspaceIdentity;
struct Repository {
    directory: std::fs::File,
    identity: WorkspaceIdentity,
    hex_len: usize,
}
impl Repository {
    #[cfg(unix)]
    fn pin(workspace: &std::fs::File) -> Result<Self, Denied> {
        use aleph_sandbox_provider_ipc::git_workspace::{open_git_config, open_git_directory};
        let directory = open_git_directory(workspace).map_err(|_| Denied::Stale)?;
        let identity = WorkspaceIdentity::from_file(&directory).map_err(|_| Denied::Stale)?;
        let config = open_git_config(&directory).map_err(|_| Denied::Stale)?;
        Ok(Self {
            directory,
            identity,
            hex_len: object_width(config)?,
        })
    }
    #[cfg(not(unix))]
    fn pin(_: &std::fs::File) -> Result<Self, Denied> {
        Err(Denied::UnverifiedPolicy)
    }
    fn current(&self, root: &std::path::Path) -> Result<WorkspaceIdentity, Denied> {
        self.identity
            .verify(&self.directory, &root.join(".git"))
            .map_err(|_| Denied::Stale)?;
        Ok(self.identity)
    }
}
fn object_width(file: std::fs::File) -> Result<usize, Denied> {
    use std::io::Read;
    let mut text = String::new();
    file.take(65537)
        .read_to_string(&mut text)
        .map_err(|_| Denied::Stale)?;
    if text.len() > 65536 {
        return Err(Denied::TooLarge);
    }
    let mut width = None;
    let mut extensions = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            extensions = line.eq_ignore_ascii_case("[extensions]");
            if line.to_ascii_lowercase().starts_with("[include") {
                return Err(Denied::UnverifiedPolicy);
            }
        } else if let Some((key, value)) = line.split_once('=') {
            if extensions && key.trim().eq_ignore_ascii_case("objectformat") {
                if width.is_some() {
                    return Err(Denied::Stale);
                }
                width = Some(match value.trim() {
                    "sha256" => 64,
                    "sha1" => 40,
                    _ => return Err(Denied::UnverifiedPolicy),
                });
            }
        }
    }
    Ok(width.unwrap_or(40))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn shell_dialogue_rejects_replaced_repository_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = root.join(".git");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("config"), "[core]\n").unwrap();
        let workspace = std::fs::File::open(root).unwrap();
        let pinned = Repository::pin(&workspace).unwrap();
        assert_eq!(pinned.hex_len, 40);
        assert!(pinned.current(root).is_ok());
        std::fs::rename(&repo, root.join("archived")).unwrap();
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("config"), "[extensions]\nobjectformat = sha256\n").unwrap();
        assert!(pinned.current(root).is_err());
        assert_eq!(Repository::pin(&workspace).unwrap().hex_len, 64);
    }
}
