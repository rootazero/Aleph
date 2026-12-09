use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

use crate::extension::native::{NativeDeclaration, PreparedNativeLaunch};
use crate::extension::visibility::PluginInstanceKey;

use super::process::{private_command, NativeProcess};
use super::{startup_deadline, JsonLines};

const CALL_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_ARGUMENT_BYTES: usize = 8192;
const MAX_NOTIFICATIONS: usize = 16;
const MAX_NOTIFICATION_BYTES: usize = 4096;

pub(crate) struct PiMount {
    process: NativeProcess,
    rpc: Mutex<JsonLines>,
    commands: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct PiCommandOutcome {
    status: &'static str,
    notifications: Vec<String>,
}

impl PiMount {
    pub(crate) async fn start(
        instance: &PluginInstanceKey,
        launch: PreparedNativeLaunch,
    ) -> Result<Self> {
        let NativeDeclaration::Pi { commands, .. } = launch.declaration else {
            bail!("native declaration is not for Pi");
        };
        let launch_dir = tempfile::Builder::new().prefix("aleph-pi-").tempdir()?;
        let state = launch_dir.path().canonicalize()?;
        let resolver = state.join("resolve.mjs");
        std::fs::write(&resolver, include_str!("resolve.mjs"))?;
        let agent_dir = state.join("agent");
        std::fs::create_dir(&agent_dir)?;
        let root = launch.package.root().canonicalize()?;
        let entry = launch.package.entry().canonicalize()?;
        let mut command = private_command(&launch.host.executable, &state)?;
        command
            .arg("--import")
            .arg(resolver)
            .arg(&launch.host.entrypoint)
            .args(["--mode", "rpc", "--agent-dir"])
            .arg(agent_dir)
            .args([
                "--no-session",
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-prompt-templates",
                "--no-themes",
                "--extension",
            ])
            .arg(&entry)
            .env("ALEPH_NATIVE_PACKAGE", root)
            .env("ALEPH_NATIVE_HOST_ENTRY", &launch.host.entrypoint)
            .env("ALEPH_NATIVE_HOST_SNAPSHOT", &launch.host.entry_snapshot);
        let deadline = startup_deadline();
        let (process, input, output) =
            NativeProcess::start(instance, launch_dir, launch.package, command, deadline).await?;
        let mut rpc = JsonLines::new(input, output);
        let ready = timeout_at(deadline, discover(&mut rpc, &commands, &entry))
            .await
            .context("Pi native host discovery timed out")
            .and_then(|result| result);
        if let Err(error) = ready {
            process.stop().await?;
            return Err(error);
        }
        Ok(Self {
            process,
            rpc: Mutex::new(rpc),
            commands,
        })
    }

    pub(crate) fn commands(&self) -> &[String] {
        &self.commands
    }

    pub(crate) fn require_ready(&self) -> Result<()> {
        self.process.require_ready()
    }

    pub(crate) fn command_admission(&self) -> crate::tools::registry::NativeToolAdmission {
        crate::tools::registry::NativeToolAdmission::new(
            self.process.provider.clone(),
            self.process.generation,
        )
    }

    pub(crate) fn publish_with_withdrawal<T, F: FnOnce() + Send + 'static>(
        &self,
        commit: impl FnOnce() -> Result<(T, F)>,
    ) -> Result<T> {
        self.process.publish_with_withdrawal(commit)
    }

    pub(crate) fn cancel(&self) {
        self.process.cancel();
    }

    pub(crate) async fn stop(&self) -> Result<()> {
        self.process.stop().await
    }

    pub(crate) async fn invoke(&self, name: &str, args: &str) -> Result<PiCommandOutcome> {
        ensure!(
            self.commands.iter().any(|command| command == name),
            "Pi command is outside the approval"
        );
        ensure!(
            args.len() <= MAX_ARGUMENT_BYTES,
            "Pi command arguments exceed size limit"
        );
        self.process.require_ready()?;
        let cancel = self.process.cancellation();
        let deadline = Instant::now() + CALL_TIMEOUT;
        let mut rpc = tokio::select! {
            _ = cancel.cancelled() => bail!("Pi native host retired"),
            result = timeout_at(deadline, self.rpc.lock()) => result.context("Pi native host is busy")?,
        };
        self.process.require_ready()?;
        let mut unfinished = super::process::CancelUnfinished::new(&self.process);
        let result = tokio::select! {
            _ = cancel.cancelled() => bail!("Pi native host retired"),
            result = timeout_at(deadline, invoke(&mut rpc, name, args)) => result.context("Pi command timed out")?,
        };
        match result {
            Ok(outcome) => {
                unfinished.complete();
                self.process.require_ready()?;
                outcome
            }
            Err(error) => Err(error),
        }
    }
}

async fn discover(rpc: &mut JsonLines, commands: &[String], entry: &Path) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    rpc.send(json!({"id": id, "type": "get_commands"})).await?;
    loop {
        let frame = rpc.receive().await?;
        match frame["type"].as_str() {
            Some("response") if frame["id"] == id => {
                ensure!(
                    frame["command"] == "get_commands" && frame["success"] == true,
                    "Pi command discovery failed"
                );
                let discovered = frame["data"]["commands"]
                    .as_array()
                    .context("Pi command discovery omitted the inventory")?;
                for approved in commands {
                    let mut matches = discovered
                        .iter()
                        .filter(|command| command["name"] == *approved);
                    let command = matches
                        .next()
                        .with_context(|| format!("approved Pi command {approved} is missing"))?;
                    ensure!(
                        matches.next().is_none()
                            && command["source"] == "extension"
                            && command["sourceInfo"]["path"]
                                .as_str()
                                .is_some_and(|path| Path::new(path) == entry),
                        "approved Pi command {approved} is not owned by the prepared entry"
                    );
                }
                return Ok(());
            }
            Some("extension_error") | Some("extension_ui_request") => {
                bail!("Pi extension failed during initialization")
            }
            _ => {}
        }
    }
}

// Outer errors mean the transport can no longer be safely reused. A matching
// command error plus terminal response is an ordinary completed protocol call.
async fn invoke(rpc: &mut JsonLines, name: &str, args: &str) -> Result<Result<PiCommandOutcome>> {
    let id = Uuid::new_v4().to_string();
    let envelope = json!({"alephCallId": id, "args": args});
    let input = format!("/{name} {envelope}");
    rpc.send(json!({"id": id, "type": "prompt", "message": input}))
        .await?;
    let mut call = PiCall::new(id, name);
    loop {
        if let Some(outcome) = call.accept(rpc.receive().await?)? {
            return Ok(outcome);
        }
    }
}

struct PiCall {
    id: String,
    extension_path: String,
    failed: bool,
    notifications: Vec<String>,
}

impl PiCall {
    fn new(id: String, name: &str) -> Self {
        Self {
            id,
            extension_path: format!("command:{name}"),
            failed: false,
            notifications: Vec::new(),
        }
    }

    fn accept(&mut self, frame: Value) -> Result<Option<Result<PiCommandOutcome>>> {
        match frame["type"].as_str() {
            Some("response") => {
                ensure!(
                    frame["id"] == self.id && frame["command"] == "prompt",
                    "unrelated Pi terminal response"
                );
                ensure!(
                    frame["success"] == true && frame["data"]["disposition"] == "handled",
                    "Pi command has no confirmed terminal result"
                );
                let result = if self.failed {
                    Err(anyhow!("Pi extension command reported an error"))
                } else {
                    Ok(PiCommandOutcome {
                        status: "handled",
                        notifications: std::mem::take(&mut self.notifications),
                    })
                };
                return Ok(Some(result));
            }
            Some("extension_error") if frame["event"] == "command" => {
                ensure!(
                    frame["extensionPath"] == self.extension_path,
                    "unrelated Pi command error"
                );
                self.failed = true;
            }
            Some("extension_ui_request") if frame["method"] == "notify" => {
                if let Some(message) = frame["message"].as_str() {
                    if let Ok(marker) = serde_json::from_str::<Value>(message) {
                        if marker["alephCallId"] == self.id {
                            let text = marker["text"]
                                .as_str()
                                .context("invalid Pi command notification")?;
                            ensure!(
                                text.len() <= MAX_NOTIFICATION_BYTES
                                    && self.notifications.len() < MAX_NOTIFICATIONS,
                                "Pi command notifications exceed size limit"
                            );
                            self.notifications.push(text.to_owned());
                        }
                    }
                }
            }
            Some("extension_ui_request") | Some("agent_start") | Some("turn_start") => {
                bail!("Pi command attempted unsupported interaction");
            }
            _ => {}
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(id: &str) -> Value {
        json!({"id":id,"type":"response","command":"prompt","success":true,"data":{"disposition":"handled"}})
    }

    #[test]
    fn handled_with_command_error_fails() {
        let mut call = PiCall::new("current".into(), "greet");
        assert!(call
            .accept(
                json!({"type":"extension_error","event":"command","extensionPath":"command:greet"})
            )
            .unwrap()
            .is_none());
        assert!(call.accept(response("current")).unwrap().unwrap().is_err());
    }

    #[test]
    fn unrelated_notification_is_not_the_next_result() {
        let mut call = PiCall::new("current".into(), "greet");
        for id in ["previous", "current"] {
            let message = json!({"alephCallId":id,"text":id}).to_string();
            assert!(call
                .accept(json!({"type":"extension_ui_request","method":"notify","message":message}))
                .unwrap()
                .is_none());
        }
        let result = call.accept(response("current")).unwrap().unwrap().unwrap();
        assert_eq!(result.notifications, ["current"]);
        assert!(call.accept(response("previous")).is_err());
    }
}
