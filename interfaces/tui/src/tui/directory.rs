//! The Core owns path resolution and authorization. Only a keyless draft can
//! have a provisional directory, carried once by its first send.
use aleph_client::AlephClient;
use aleph_protocol::{DirectoryState as Status, SessionDirectory};
use serde::Deserialize;
use serde_json::{json, Value};

use super::app::AppState;

pub(super) const RPC: &str = "sessions.directory";
pub(super) const TOPIC: &str = "sessions.directory.changed";

#[derive(Deserialize)]
struct Reply {
    #[serde(flatten)]
    directory: SessionDirectory,
    error: Option<String>,
    suggestions: Option<Vec<String>>,
    confirmation: Option<String>,
}

#[derive(Debug, Default)]
enum View {
    #[default]
    Pending,
    Failed,
    Restricted,
    Ready(String),
    Draft {
        path: String,
        label: String,
    },
}

#[derive(Debug, Default)]
pub(super) struct Directory {
    view: View,
    revision: Option<u64>,
    confirmation: Option<(String, String)>,
    generation: u64,
}

impl Directory {
    pub fn draft(&self) -> Option<&str> {
        match &self.view {
            View::Draft { path, .. } => Some(path),
            _ => None,
        }
    }

    pub fn label(&self) -> Option<&str> {
        match &self.view {
            View::Pending => None,
            View::Failed => Some("unavailable · /cwd"),
            View::Restricted => Some("restricted"),
            View::Ready(label) | View::Draft { label, .. } => Some(label),
        }
    }

    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn invalidate(&mut self, revision: Option<u64>) {
        if self.draft().is_some() || (revision.is_some() && revision <= self.revision) {
            return;
        }
        self.revision = revision.or(self.revision);
        self.generation = self.generation.wrapping_add(1);
        self.view = View::Pending;
        self.confirmation = None;
    }

    pub fn registration_failed(&self, revision: Option<u64>) -> bool {
        revision.is_some() && revision == self.revision
    }

    pub fn catalog_revision(&self) -> Option<u64> {
        match self.view {
            View::Ready(_) => self.revision,
            _ => None,
        }
    }

    pub fn refresh(&self) -> Option<String> {
        matches!(self.view, View::Pending).then(|| self.generation.to_string())
    }

    pub fn finish_refresh(&mut self, identity: &str, result: Option<Value>) {
        if self.refresh().as_deref() != Some(identity) {
            return;
        }
        let reply = result.and_then(|v| serde_json::from_value(v).ok());
        self.apply(reply, None);
    }

    fn apply(&mut self, reply: Option<Reply>, target: Option<&str>) -> String {
        self.confirmation = None;
        let Some(reply) = reply else {
            self.view = View::Failed;
            return "Core directory unavailable. Retry /cwd.".into();
        };
        let directory = reply.directory;
        if Some(directory.revision) < self.revision {
            if matches!(self.view, View::Pending) {
                self.view = View::Failed;
            }
            return "Directory changed. Retry /cwd.".into();
        }
        self.revision = Some(directory.revision);
        let label = match directory.state {
            Status::Restricted => {
                self.view = View::Restricted;
                return "Core directory restricted".into();
            }
            Status::Unavailable => "unavailable · /cwd --reset".to_string(),
            Status::Default | Status::Selected => directory
                .cwd
                .as_deref()
                .filter(|p| safe(p))
                .unwrap_or("default")
                .to_string(),
        };
        let mut message = format!("Core · {label}");
        self.view = View::Ready(label);
        if let Some(root) = directory.project_root.as_deref().filter(|p| safe(p)) {
            if directory.cwd.as_deref() != Some(root) {
                message.push_str(&format!("\nProject · {root}"));
            }
        }
        if let Some(error) = reply.error.filter(|e| safe(e)) {
            message.push_str(&format!("\nDirectory error · {error}"));
        }
        for path in reply
            .suggestions
            .unwrap_or_default()
            .iter()
            .filter(|p| safe(p))
            .take(5)
        {
            message.push_str(&format!("\n/cwd {path}"));
        }
        if let (Some(path), Some(token)) = (target, reply.confirmation.filter(|t| !t.is_empty())) {
            self.confirmation = Some((path.to_owned(), token));
            message.push_str(&format!(
                "\nCreate on Core {path}?\n/cwd --create · Confirm   /cwd --cancel · Cancel"
            ));
        }
        message
    }
}

#[test]
fn directory_catalog_drops_old_project_commands_while_refreshing() {
    let mut dir = Directory::default();
    let read = dir.refresh().unwrap();
    dir.finish_refresh(
        &read,
        Some(json!({"state":"selected","revision":1,"cwd":"/one"})),
    );
    assert_eq!(dir.catalog_revision(), Some(1));
    dir.invalidate(Some(2));
    assert_eq!(dir.catalog_revision(), None);
    dir.finish_refresh(
        &read,
        Some(json!({"state":"selected","revision":1,"cwd":"/one"})),
    );
    assert_eq!(dir.catalog_revision(), None);
    dir.finish_refresh(
        &dir.refresh().unwrap(),
        Some(json!({"state":"default","revision":2})),
    );
    assert_eq!(dir.catalog_revision(), Some(2));
}

fn safe(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

// The host OS may differ from the terminal's. Keep spelling and separators
// intact, including drive letters and UNC shares. Core validates the path.
fn absolute_path(input: &str) -> Option<&str> {
    let path = if let Some(quote @ ('\'' | '"')) = input.chars().next() {
        input[1..].strip_suffix(quote)?
    } else if input.ends_with(['\'', '"']) {
        return None;
    } else {
        input
    };
    let drive = matches!(
        path.as_bytes(),
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\' | b'/', ..]
    );
    (safe(path) && (path.starts_with('/') || path.starts_with(r"\\") || drive)).then_some(path)
}

pub fn inspect(key: &str) -> Value {
    json!({"session_key":key,"action":"inspect"})
}

pub(super) async fn execute(state: &mut AppState, client: &AlephClient, args: &str) {
    let message = command(&mut state.directory, &state.session_key, client, args).await;
    state.add_system_message(message);
}

async fn command(dir: &mut Directory, key: &str, client: &AlephClient, args: &str) -> String {
    let pending = dir.confirmation.take();
    let target = match args {
        "--cancel" => return "Creation cancelled".into(),
        "--create" if pending.is_none() => return "No pending creation".into(),
        "" | "--reset" | "--create" => None,
        _ => match absolute_path(args) {
            Some(path) => Some(path),
            None => return "Use /cwd <absolute path> or /cwd --reset.".into(),
        },
    };
    if key.is_empty() {
        if !args.is_empty() {
            dir.view = match target {
                Some(path) => View::Draft {
                    path: path.to_owned(),
                    label: format!("draft · {path}"),
                },
                None => View::Pending,
            };
        }
        let path = dir.draft().unwrap_or("default");
        return format!("Core · {path}\nDraft, checked on first send");
    }
    // A manual read or edit supersedes any queued background inspection.
    dir.generation = dir.generation.wrapping_add(1);
    if args.is_empty() || !matches!(dir.view, View::Ready(_)) {
        let reply = client.call::<_, Reply>(RPC, Some(inspect(key))).await.ok();
        let message = dir.apply(reply, None);
        if args.is_empty() || !matches!(dir.view, View::Ready(_)) {
            return message;
        }
    }
    let mut params = json!({"session_key":key,"expected_revision":dir.revision});
    if let Some(path) = target {
        params["action"] = json!("switch");
        params["path"] = json!(path);
    } else if args == "--reset" {
        params["action"] = json!("reset");
    } else if let Some((path, token)) = pending {
        params["action"] = json!("create");
        params["path"] = json!(path);
        params["confirmation"] = json!(token);
    }
    let result = client.call::<_, Reply>(RPC, Some(params)).await.ok();
    dir.apply(result, target)
}

#[test]
fn cwd_failure_and_restriction_are_english() {
    let mut directory = Directory::default();
    assert_eq!(
        directory.apply(None, None),
        "Core directory unavailable. Retry /cwd."
    );
    assert_eq!(directory.label(), Some("unavailable · /cwd"));
    directory.view = View::Restricted;
    assert_eq!(directory.label(), Some("restricted"));
}
