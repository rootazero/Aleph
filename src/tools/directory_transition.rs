//! One user-authorized directory change per run. A completed store write is
//! resumable only after Act has committed the corresponding tool result.

use std::future::Future;
use std::path::{Component, Path};
use std::pin::Pin;

use crate::approval::CallIdentity;
use crate::projects::RunDirectory;
use crate::providers::adapter::NativeToolCall;
use crate::session::events::RunOutcome;
use crate::sync_primitives::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Call = (NativeToolCall, Option<serde_json::Value>);
type Commit = Box<
    dyn FnOnce(String) -> Pin<Box<dyn Future<Output = Result<RunDirectory, String>> + Send>> + Send,
>;

pub(crate) struct DirectoryTransition {
    pub directory: RunDirectory,
    pub remaining_iterations: Option<u32>,
}

enum Stage {
    Fresh {
        input: String,
        commit: Commit,
    },
    Armed {
        id: CallIdentity,
        path: String,
        cancel: CancellationToken,
        commit: Commit,
    },
    Committed(RunDirectory),
    Ready(DirectoryTransition),
    Closed,
}

type Closer = Box<dyn FnOnce(RunOutcome) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

enum Journal {
    Initial,
    Pending(Closer),
    Closing,
    Transferred,
}

pub(crate) struct DirectoryTurn {
    session: String,
    stage: Mutex<Stage>,
    journal: Mutex<Journal>,
}

impl DirectoryTurn {
    pub(crate) fn new<F, Fut>(session: String, input: String, commit: F) -> Arc<Self>
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = Result<RunDirectory, String>> + Send + 'static,
    {
        let commit: Commit = Box::new(move |path| Box::pin(commit(path)));
        Arc::new(Self {
            session,
            stage: Mutex::new(Stage::Fresh { input, commit }),
            journal: Mutex::new(Journal::Initial),
        })
    }

    pub(crate) fn defer_close<F, Fut>(&self, close: F)
    where
        F: FnOnce(RunOutcome) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        *self.journal.lock().unwrap() =
            Journal::Pending(Box::new(move |outcome| Box::pin(close(outcome))));
    }

    pub(crate) fn take_closer(&self) -> Option<Closer> {
        let mut journal = self.journal.lock().unwrap();
        if !matches!(*journal, Journal::Pending(_)) {
            return None;
        }
        match std::mem::replace(&mut *journal, Journal::Closing) {
            Journal::Pending(close) => Some(close),
            _ => None,
        }
    }

    pub(crate) fn switching(&self) -> bool {
        self.ready()
            || matches!(
                *self.journal.lock().unwrap(),
                Journal::Pending(_) | Journal::Closing
            )
    }

    fn ready(&self) -> bool {
        self.stage
            .lock()
            .is_ok_and(|stage| matches!(*stage, Stage::Ready(_)))
    }

    pub(crate) fn take(&self) -> Option<DirectoryTransition> {
        let mut stage = self.stage.lock().ok()?;
        if !matches!(*stage, Stage::Ready(_)) {
            return None;
        }
        match std::mem::replace(&mut *stage, Stage::Closed) {
            Stage::Ready(outcome) => Some(outcome),
            _ => None,
        }
    }
}

tokio::task_local! {
    static TURN: Option<Arc<DirectoryTurn>>;
}

pub(crate) fn current() -> Option<Arc<DirectoryTurn>> {
    TURN.try_with(Clone::clone).ok().flatten()
}

pub(crate) fn record_start<T, E>(result: Result<T, E>) -> Result<(), E> {
    if let Some(turn) = current() {
        let mut journal = turn.journal.lock().unwrap();
        if !matches!(*journal, Journal::Initial) {
            result?;
            *journal = Journal::Transferred;
        }
    }
    Ok(())
}

pub(crate) fn for_call(id: &CallIdentity) -> Option<Arc<DirectoryTurn>> {
    current().filter(|turn| {
        turn.stage.lock().is_ok_and(|stage| {
            matches!(&*stage, Stage::Armed { id: expected, cancel, .. }
                if id == expected && !cancel.is_cancelled())
        })
    })
}

pub(crate) async fn scope<F: Future>(turn: Option<Arc<DirectoryTurn>>, future: F) -> F::Output {
    TURN.scope(turn, future).await
}

pub(crate) fn ready_turn() -> Option<Arc<DirectoryTurn>> {
    current().filter(|turn| turn.ready())
}

pub(crate) fn ready() -> bool {
    ready_turn().is_some()
}

pub(crate) fn is_switch(name: &str, args: &serde_json::Value) -> bool {
    name == "project_manage"
        && args.get("action").and_then(|v| v.as_str()) == Some("switch_directory")
}

/// Run after identifier repair, before concurrency planning or admission.
pub(crate) fn isolate(calls: &mut Vec<Call>) -> Option<Vec<Call>> {
    let index = calls
        .iter()
        .position(|(call, _)| is_switch(&call.name, &call.arguments))?;
    let switch = calls.remove(index);
    Some(std::mem::replace(calls, vec![switch]))
}

fn explicit_path(input: &str, path: &str) -> bool {
    let target = Path::new(path);
    if !target.is_absolute()
        || path.chars().any(char::is_control)
        || target.components().any(|c| c == Component::ParentDir)
    {
        return false;
    }
    input.match_indices(path).any(|(index, _)| {
        let left = input[..index].chars().next_back();
        let right = input[index + path.len()..].chars().next();
        match left {
            Some('"') => right == Some('"'),
            Some('\'') => right == Some('\''),
            Some('`') => right == Some('`'),
            Some('‘') => right == Some('’'),
            Some('“') => right == Some('”'),
            _ => {
                let suffix = input[index + path.len()..].trim_start();
                left.is_none_or(|c| c.is_whitespace() || "(:：".contains(c))
                    && suffix
                        .chars()
                        .next()
                        .is_none_or(|c| ",，。；;)".contains(c))
            }
        }
    })
}

pub(crate) fn arm(
    session: &str,
    id: CallIdentity,
    args: &serde_json::Value,
    cancel: &CancellationToken,
) {
    let Some(turn) = current().filter(|turn| turn.session == session) else {
        return;
    };
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return;
    };
    let Ok(mut stage) = turn.stage.lock() else {
        return;
    };
    if let Stage::Fresh { input, commit } = std::mem::replace(&mut *stage, Stage::Closed) {
        if explicit_path(&input, path) {
            *stage = Stage::Armed {
                id,
                path: path.to_owned(),
                cancel: cancel.clone(),
                commit,
            };
        }
    }
}

const REFUSED: &str = "Directory switch requires the exact absolute path in the current user request. Quote the path when followed by more text, or select it with /cwd.";

pub(crate) async fn switch(
    session: &str,
    id: &CallIdentity,
    path: &str,
) -> Result<RunDirectory, String> {
    let turn = current()
        .filter(|turn| turn.session == session)
        .ok_or(REFUSED)?;
    let commit = {
        let mut stage = turn.stage.lock().map_err(|_| REFUSED)?;
        if !matches!(&*stage, Stage::Armed { id: expected, path: target, cancel, .. } if id == expected && path == target && !cancel.is_cancelled())
        {
            return Err(REFUSED.into());
        }
        let Stage::Armed { commit, .. } = std::mem::replace(&mut *stage, Stage::Closed) else {
            return Err(REFUSED.into());
        };
        commit
    };
    let directory = commit(path.to_owned()).await?;
    *turn.stage.lock().map_err(|_| REFUSED)? = Stage::Committed(directory.clone());
    Ok(directory)
}

pub(crate) fn finish(
    executed: usize,
    iteration: usize,
    limit: Option<usize>,
) -> Result<(), &'static str> {
    let turn = current().ok_or(REFUSED)?;
    let mut stage = turn.stage.lock().map_err(|_| REFUSED)?;
    let Stage::Committed(directory) = std::mem::replace(&mut *stage, Stage::Closed) else {
        return Err("Directory switch was not completed. Remaining calls were not run.");
    };
    if executed != 1 {
        return Err("Directory changed but the tool result was not recorded. Stopping.");
    }
    let remaining_iterations = limit.filter(|&n| n > 0).map(|n| {
        n.saturating_sub(iteration.saturating_add(1))
            .min(u32::MAX as usize) as u32
    });
    if remaining_iterations == Some(0) {
        return Err("Directory changed but the iteration budget is exhausted.");
    }
    *stage = Stage::Ready(DirectoryTransition {
        directory,
        remaining_iterations,
    });
    Ok(())
}

#[cfg(test)]
#[path = "directory_transition/tests.rs"]
mod tests;
