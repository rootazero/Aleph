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
    authorization: ShellAuthority,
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
    json!({"process_id":id,"status":"awaiting_input","prompt_id":question.id,"object_id_hex_len":question.hex_len,"object_type":result})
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
        let auth = ShellAuthority::bind(service, deadline).await?;
        let route = service.shell_route()?;
        let disconnected = route.origin.disconnected.clone();
        let session = route.session.clone();
        let root = auth.workspace().path().to_owned();
        let hex_len = tokio::task::spawn_blocking(move || object_width(&root))
            .await
            .map_err(|_| Denied::Stale)??;
        let question = Prompt::git(hex_len).map_err(|_| Denied::NotWritable)?;
        let launch = auth
            .sandbox()
            .prepare_git(
                auth.workspace(),
                session.clone(),
                deadline.saturating_duration_since(Instant::now()),
            )
            .await
            .map_err(|_| Denied::PolicyBlocked)?;
        let attempt = auth
            .prepare(service, &Interaction::Start, approval, cancel)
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
        let result = attempt.commit(|| {
            control.with_live_shell(|| {
                let job = launch.start(auth.workspace(), hex_len as u8)?;
                control.dispatched_to_provider();
                Ok(job)
            })
        });
        let job = match result {
            Ok(job) => job,
            Err(error) => {
                let _ = control.cancel_before_spawn();
                finish(id, started, false);
                return Err(error);
            }
        };
        let dialogue = Arc::new(Self {
            started,
            authorization: auth,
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
        if !registry.attach_dialogue(id, &control, dialogue.clone())
            || control.cancellation_requested()
        {
            return Err(Denied::Stale);
        }
        guard.0 = None;
        Ok(prompt(id, &state.question, None))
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
        let attempt = tokio::select! {biased; _=self.control.cancelled()=>return Err(Denied::Stale), r=self.authorization.prepare(service,&action,approval,cancel)=>r?};
        let submission = attempt.commit(|| self.control.with_live_shell(|| job.send(bytes)))?;
        let mut guard = CancelOnDrop(Some(self.control.clone()));
        if matches!(submission, GitSubmission::Unknown) {
            return Ok(json!({"process_id":id,"status":"outcome_unknown","stopping":true}));
        }
        let reply = tokio::select! {biased; _=cancel.cancelled()=>Err(Denied::Expired),_=self.control.cancelled()=>Err(Denied::Expired),r=job.reply(close)=>r};
        let Ok(reply) = reply else {
            return Ok(json!({"process_id":id,"status":"outcome_unknown","stopping":true}));
        };
        guard.0 = None;
        if close {
            state.closed = true;
            state.job.take();
            self.control.reaped(false);
            finish(id, self.started, true);
            self.control.request_cancel();
            Ok(json!({"process_id":id,"status":"closed"}))
        } else {
            state.question = Prompt::git(state.question.hex_len).map_err(|_| Denied::Stale)?;
            Ok(prompt(id, &state.question, reply))
        }
    }
}

// Inspect only a bounded regular local config. Never ask Git to evaluate includes.
fn object_width(root: &std::path::Path) -> Result<usize, Denied> {
    use std::io::Read;
    let dir = root.join(".git");
    let path = dir.join("config");
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 65536)
    {
        return Err(Denied::Stale);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(&path).map_err(|_| Denied::Stale)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(Denied::Stale);
    }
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
