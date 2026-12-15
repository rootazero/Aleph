//! One fixed Git dialogue per existing supervised process row.
use super::shell_authority::ShellAuthority;
use crate::approval::OperatorApprovalRequester;
use crate::builtin_tools::{
    bash_interaction::{Interaction, Prompt, TerminalAdapter, TerminalPrompts},
    code_exec::CodeExecOutput,
    process_registry::{encode_session_label, process_registry, RegisterOutcome},
};
use crate::sandbox::{
    provider::{GitJob, GitSubmission, TerminalJob},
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
    job: Option<DialogueJob>,
    output: Option<crate::builtin_tools::process_registry::TerminalOutput<'static>>,
    question: Prompt,
    closed: bool,
}

enum DialogueJob {
    Typed(GitJob),
    Terminal(TerminalJob, TerminalPrompts),
}

impl DialogueJob {
    fn retirement(&self) -> CancellationToken {
        match self {
            Self::Typed(job) => job.retirement(),
            Self::Terminal(job, _) => job.retirement(),
        }
    }

    async fn stop(&mut self) -> bool {
        match self {
            Self::Typed(job) => job.stop().await,
            Self::Terminal(job, _) => job.stop().await,
        }
    }

    fn approval_guard(&self) -> Result<impl Sized + '_, Denied> {
        use futures::future::Either;
        match self {
            Self::Typed(job) => job.approval_guard().map(Either::Left),
            Self::Terminal(job, _) => job.approval_guard().map(Either::Right),
        }
    }

    async fn ready(&mut self, wait: Duration) -> Result<(), Denied> {
        match self {
            Self::Typed(job) => job.ready().await,
            Self::Terminal(job, prompts) => {
                // The initial transition contains no user input or output credits.
                if let Ok(result) = tokio::time::timeout(wait, job.next_state()).await {
                    let (binding, state, _) = result?;
                    prompts
                        .update(binding, state)
                        .map_err(|_| Denied::NotWritable)?;
                }
                Ok(())
            }
        }
    }
}

fn terminal_prompt(id: u64, prompts: &TerminalPrompts, reply: Option<&str>) -> Value {
    match prompts.input_id() {
        Some(input_id) => {
            json!({"process_id":id,"status":"awaiting_input","input_id":input_id,"object_type":reply,"supports_eof":false})
        }
        None => json!({"process_id":id,"status":"running","supports_eof":false}),
    }
}

// Created before the output writer so cancellation seals the tail before settlement.
struct PendingStart<'a> {
    id: u64,
    started: Instant,
    control: Option<&'a ShellLifecycle>,
}
impl Drop for PendingStart<'_> {
    fn drop(&mut self) {
        if let Some(control) = self.control {
            let _ = control.cancel_before_spawn();
            finish(self.id, self.started, false);
        }
    }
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
        terminal: Option<(TerminalAdapter, Option<u64>)>,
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
        if let Some((adapter, _)) = terminal {
            if adapter != TerminalAdapter::GitObjectType
                || !launch.terminal_adapters().contains(&adapter)
            {
                return Err(Denied::NotWritable);
            }
        }
        let attempt = auth
            .prepare_start(service, &launch, terminal.is_some(), approval, cancel)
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
        let mut reservation = PendingStart {
            id,
            started,
            control: Some(&control),
        };
        let output = terminal
            .map(|_| {
                crate::builtin_tools::process_registry::attach_terminal_output(id, &control)
                    .ok_or(Denied::Stale)
            })
            .transpose()?;
        let (job, publication) = attempt
            .commit_git(|| {
                control.with_live_shell(|| {
                    let identity = repository.current(auth.workspace().path())?;
                    let job = match terminal {
                        Some((adapter, _)) => DialogueJob::Terminal(
                            launch.start_terminal(
                                auth.workspace(),
                                identity,
                                repository.hex_len as u8,
                            )?,
                            TerminalPrompts::new(id, adapter),
                        ),
                        None => DialogueJob::Typed(launch.start(
                            auth.workspace(),
                            identity,
                            repository.hex_len as u8,
                        )?),
                    };
                    control.dispatched_to_provider();
                    Ok(job)
                })
            })
            .await?;
        reservation.control = None;
        let mut guard = CancelOnDrop(Some(control.clone()));
        let retired = job.retirement();
        let dialogue = Arc::new(Self {
            started,
            authorization: auth.clone(),
            repository,
            control: control.clone(),
            state: Mutex::new(State {
                job: Some(job),
                output,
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
            let reaped = job.stop().await;
            // Cancellation cannot certify EOF. Drop seals the frame before settlement.
            drop(state.output.take());
            if reaped {
                supervisor.control.reaped(true);
            }
            finish(id, started, false);
        });
        let job = state.job.as_mut().ok_or(Denied::Stale)?;
        let wait = Duration::from_millis(terminal.and_then(|(_, ms)| ms).unwrap_or(1000));
        tokio::select! {biased; _=cancel.cancelled()=>return Err(Denied::Expired),_=control.cancelled()=>return Err(Denied::Expired), result=job.ready(wait)=>result?}
        control.ready();
        let first = publication
            .publish(|| {
                dialogue.repository.current(auth.workspace().path())?;
                let job = state.job.as_ref().ok_or(Denied::Stale)?;
                let pending =
                    matches!(job, DialogueJob::Terminal(job, _) if job.binding().is_none());
                let _job = (!pending).then(|| job.approval_guard()).transpose()?;
                // The registry may cancel while holding its lock. Do not hold the
                // lifecycle fence while attaching the dialogue.
                if !registry.attach_dialogue(id, &control, dialogue.clone())
                    || control.cancellation_requested()
                {
                    return Err(Denied::Stale);
                }
                Ok(match job {
                    DialogueJob::Typed(_) => prompt(id, &state.question, None),
                    DialogueJob::Terminal(_, prompts) => terminal_prompt(id, prompts, None),
                })
            })
            .await?;
        guard.0 = None;
        Ok(first)
    }

    async fn terminal(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        cancel: &CancellationToken,
        action: Interaction,
        state: &mut State,
    ) -> Result<Value, Denied> {
        let Some(DialogueJob::Terminal(job, prompts)) = state.job.as_mut() else {
            return Err(Denied::Stale);
        };
        let id = match &action {
            Interaction::Input {
                id,
                input_id,
                frame,
            } => {
                if prompts.input_id() != Some(input_id.as_str()) {
                    return Err(Denied::NotWritable);
                }
                job.validate_frame(frame)?;
                *id
            }
            Interaction::Observe { id } | Interaction::Interrupt { id } => *id,
            _ => return Err(Denied::NotWritable),
        };
        let attempt = tokio::select! {
            biased;
            _ = self.control.cancelled() => return Err(Denied::Stale),
            result = self.authorization.prepare(service, &action, || {
                let live = self.control.live_guard().ok()?;
                self.repository.current(self.authorization.workspace().path()).ok()?;
                Some((live, job.approval_guard().ok()?))
            }, approval, cancel) => result?,
        };
        let observe = matches!(action, Interaction::Observe { .. });
        let interrupt = matches!(action, Interaction::Interrupt { .. });
        let mut guard = CancelOnDrop(None);
        let (sent, publication) = attempt
            .commit_git(|| {
                self.control.with_live_shell(|| {
                    self.repository
                        .current(self.authorization.workspace().path())?;
                    let sent = match action {
                        Interaction::Observe { .. } => return Ok(true),
                        Interaction::Input {
                            input_id, frame, ..
                        } => {
                            let binding = job.binding().ok_or(Denied::NotWritable)?;
                            job.validate_frame(&frame)?;
                            prompts
                                .consume(id, &input_id, binding)
                                .map_err(|_| Denied::NotWritable)?;
                            guard.0 = Some(self.control.clone());
                            job.submit(frame)
                        }
                        Interaction::Interrupt { .. } => {
                            guard.0 = Some(self.control.clone());
                            job.interrupt()
                        }
                        _ => return Err(Denied::NotWritable),
                    };
                    match sent {
                        Ok(()) => Ok(true),
                        Err(Denied::ReaderGone) => Ok(false),
                        Err(error) => Err(error),
                    }
                })
            })
            .await?;
        let unknown = || json!({"process_id":id,"status":"outcome_unknown","stopping":true});
        if !sent {
            return Ok(unknown());
        }
        if interrupt {
            if let Some(output) = state.output.take() {
                output.drain(async |_| job.drain_interrupt().await).await;
            }
            let reaped = job.stop().await;
            if reaped {
                self.control.reaped(true);
            }
            return Ok(if reaped {
                json!({"process_id":id,"status":"interrupted"})
            } else {
                unknown()
            });
        }
        let mut reply = None;
        if job.binding().is_none() {
            let wait = if observe {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(5)
            };
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                _ = self.control.cancelled() => None,
                result = tokio::time::timeout(wait, job.next_state()) => result.ok(),
            };
            match next {
                Some(Ok((binding, transition, value))) => {
                    prompts
                        .update(binding, transition)
                        .map_err(|_| Denied::NotWritable)?;
                    reply = value;
                }
                None if observe => (),
                _ if !observe => return Ok(unknown()),
                _ => {
                    self.control.request_cancel();
                    return Err(Denied::ReaderGone);
                }
            }
        }
        let result = publication
            .publish(|| {
                let _live = self.control.live_guard()?;
                self.repository
                    .current(self.authorization.workspace().path())?;
                let _job = job.binding().map(|_| job.approval_guard()).transpose()?;
                if let Some(value) = reply {
                    let output = state.output.as_mut().ok_or(Denied::Stale)?;
                    output.push(value.as_bytes());
                    output.push(b"\n");
                }
                Ok(terminal_prompt(id, prompts, reply))
            })
            .await;
        match result {
            Ok(value) => {
                guard.0 = None;
                Ok(value)
            }
            Err(_) if !observe => Ok(unknown()),
            Err(reason) => Err(reason),
        }
    }

    pub(crate) async fn interact(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        cancel: &CancellationToken,
        action: Interaction,
    ) -> Result<Value, Denied> {
        let mut state = self.state.try_lock().map_err(|_| Denied::Busy)?;
        if matches!(state.job, Some(DialogueJob::Terminal(..))) {
            return self
                .terminal(service, approval, cancel, action, &mut state)
                .await;
        }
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
        let Some(DialogueJob::Typed(job)) = state.job.as_mut() else {
            return Err(Denied::Stale);
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_policy_terminal_failed_admission_releases_reservation() {
        use crate::builtin_tools::process_registry::{attach_terminal_output, PollOutcome};
        let _journal = crate::builtin_tools::process_journal::test_gate();
        let registry = process_registry();
        let control = Arc::new(ShellLifecycle::default());
        let RegisterOutcome::Registered(id) = registry.reserve_shell("git", None, control.clone())
        else {
            panic!()
        };
        {
            let _reservation = PendingStart {
                id,
                started: Instant::now(),
                control: Some(&control),
            };
            let _output = attach_terminal_output(id, &control).unwrap();
        }
        assert!(matches!(registry.poll(id, None), PollOutcome::Killed));
    }

    #[cfg(unix)]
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
