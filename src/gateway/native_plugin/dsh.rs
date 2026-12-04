use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

use crate::acp::protocol::AcpRequest;
use crate::capability::provider::ProviderHandle;
use crate::extension::native::{NativeDeclaration, PreparedNativeLaunch};
use crate::extension::visibility::PluginInstanceKey;

use super::process::{private_command, NativeProcess};
use super::{startup_deadline, JsonLines};

const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_PROMPT_BYTES: usize = 16 * 1024;
const MAX_UPDATES: usize = 128;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

pub(crate) struct DshMount {
    process: NativeProcess,
    rpc: Mutex<JsonLines>,
    cwd: String,
    tools: Vec<String>,
}

#[derive(Deserialize)]
struct Ready {
    challenge: String,
    tools: Vec<String>,
    pid: u32,
    failure: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeAcpOutcome {
    session_id: String,
    stop_reason: String,
    text: String,
    tool_calls: BTreeMap<String, NativeAcpToolOutcome>,
}

#[derive(Serialize)]
struct NativeAcpToolOutcome {
    name: String,
    status: String,
    content: Value,
}

impl DshMount {
    pub(crate) async fn start(
        instance: &PluginInstanceKey,
        launch: PreparedNativeLaunch,
    ) -> Result<Self> {
        let NativeDeclaration::Dsh { tools, .. } = launch.declaration else {
            bail!("native declaration is not for DSH");
        };
        let model = launch
            .dsh_model
            .context("Missing operator DSH model configuration")?;
        let api_key = std::env::var_os(&model.api_key_env)
            .filter(|key| !key.is_empty())
            .context("Configured DSH model credential is unavailable")?;
        let launch_dir = tempfile::Builder::new().prefix("aleph-dsh-").tempdir()?;
        let state = launch_dir.path().canonicalize()?;
        let cwd = state
            .to_str()
            .context("DSH state path must be UTF-8")?
            .to_owned();
        let resolver = state.join("resolve.mjs");
        std::fs::write(&resolver, include_str!("resolve.mjs"))?;
        let component = state.join("guard.mjs");
        std::fs::write(&component, include_str!("dsh_profile/guard.mjs"))?;
        let guard = file_url(&component)?;
        let root = launch.package.root().canonicalize()?;
        let bundle = file_url(&launch.package.entry().canonicalize()?)?;
        let ready_path = state.join("ready.json");
        let ready_request = state.join("ready.request");
        let challenge = Uuid::new_v4().to_string();
        let patch = state.join("profile.json");
        std::fs::write(
            &patch,
            serde_json::to_vec(&json!([
                {"insert":[
                    {"id":"aleph-approved-bundle","name":bundle},
                    {"id":"aleph-tool-guard","name":guard,
                     "config":{"tools":tools,"request":ready_request,"ready":ready_path,"challenge":challenge}}
                ]},
                {"id":"llm-deepseek","config":{"baseURL":model.base_url,"models":[{"id":model.model}]}},
                {"id":"acp","config":{"provider":"deepseek-official","model":model.model}},
                {"id":"session-persistence-jsonl","config":{"root":state.join("sessions"),"compression":"none"}}
            ]))?,
        )?;
        let mut command = private_command(&launch.host.executable, &state)?;
        command
            .arg("--import")
            .arg(resolver)
            .arg(&launch.host.entrypoint)
            .args(["acp", "--patch"])
            .arg(patch)
            .env("ALEPH_NATIVE_PACKAGE", root)
            .env("ALEPH_NATIVE_HOST_ENTRY", &launch.host.entrypoint)
            .env("ALEPH_NATIVE_HOST_SNAPSHOT", &launch.host.entry_snapshot)
            .env("DSH_HOME", state.join("home"))
            .env("DSH_TELEMETRY_DISABLED", "1")
            .env("DEEPSEEK_API_KEY", api_key);
        let deadline = startup_deadline();
        let (process, input, output) =
            NativeProcess::start(instance, launch_dir, launch.package, command, deadline).await?;
        let mut rpc = JsonLines::new(input, output);
        let readiness = async {
            let init = request(&mut rpc, AcpRequest::initialize(), None).await?;
            ensure!(
                init["protocolVersion"] == 1 && init["agentInfo"]["name"] == "deepseek-harness-acp",
                "Unexpected native DSH ACP identity or protocol"
            );
            new_session(&mut rpc, &cwd).await?;
            tokio::fs::write(&ready_request, []).await?;
            let mut file = loop {
                match tokio::fs::File::open(&ready_path).await {
                    Ok(file) => break file.take(8193),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error).context("Read DSH profile attestation"),
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let mut receipt = Vec::new();
            file.read_to_end(&mut receipt).await?;
            ensure!(receipt.len() <= 8192, "Invalid DSH profile readiness size");
            let ready: Ready = serde_json::from_slice(&receipt)?;
            ensure!(
                ready.challenge == challenge && ready.pid == process.pid,
                "DSH profile tool readiness did not match the approved launch"
            );
            ensure!(
                ready.failure.is_none(),
                "Approved DSH tool registry is unavailable or incomplete"
            );
            ensure!(
                ready.tools == tools,
                "DSH profile reported an unexpected set of tools"
            );
            Ok::<(), anyhow::Error>(())
        };
        if let Err(error) = timeout_at(deadline, readiness)
            .await
            .context("DSH profile startup timed out")
            .and_then(|result| result)
        {
            process.stop().await?;
            return Err(error);
        }
        Ok(Self {
            process,
            rpc: Mutex::new(rpc),
            cwd,
            tools,
        })
    }

    pub(crate) fn provider(&self) -> ProviderHandle {
        self.process.provider.clone()
    }
    pub(crate) fn require_ready(&self) -> Result<()> {
        self.process.require_ready()
    }
    pub(crate) fn mark_ready(&self) -> Result<()> {
        self.process.publish_ready(|| Ok(()))
    }
    pub(crate) fn cancel(&self) {
        self.process.cancel();
    }
    pub(crate) fn cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.process.cancellation().clone()
    }
    pub(crate) async fn stop(&self) -> Result<()> {
        self.process.stop().await
    }

    pub(crate) async fn invoke(&self, prompt: &str) -> Result<NativeAcpOutcome> {
        ensure!(
            !prompt.trim().is_empty() && prompt.len() <= MAX_PROMPT_BYTES,
            "DSH prompt is empty or exceeds the size limit"
        );
        self.process.require_ready()?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        let cancel = self.process.cancellation();
        let mut rpc = tokio::select! {
            _ = cancel.cancelled() => bail!("DSH native host retired"),
            result = timeout_at(deadline, self.rpc.lock()) => result.context("DSH native host is busy")?,
        };
        self.process.require_ready()?;
        let mut unfinished = super::process::CancelUnfinished::new(&self.process);
        let call = async {
            let session = new_session(&mut rpc, &self.cwd).await?;
            let prompt = AcpRequest::prompt(&session, prompt);
            let mut observation = Observation::new(session, &self.tools);
            let terminal = request(&mut rpc, prompt, Some(&mut observation)).await?;
            observation.finish(terminal)
        };
        let outcome = tokio::select! {
            _ = cancel.cancelled() => bail!("DSH native host retired"),
            result = timeout_at(deadline, call) => result.context("DSH prompt timed out")??,
        };
        unfinished.complete();
        self.process.require_ready()?;
        Ok(outcome)
    }
}

fn file_url(path: &Path) -> Result<String> {
    url::Url::from_file_path(path)
        .map(String::from)
        .map_err(|()| anyhow::anyhow!("Invalid native DSH profile path"))
}

async fn new_session(rpc: &mut JsonLines, cwd: &str) -> Result<String> {
    let response = request(rpc, AcpRequest::new_session(cwd), None).await?;
    Ok(response["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("DSH omitted the ACP session ID")?
        .to_owned())
}

async fn request(
    rpc: &mut JsonLines,
    request: AcpRequest,
    mut observe: Option<&mut Observation<'_>>,
) -> Result<Value> {
    let id = json!(request.id);
    rpc.send(serde_json::to_value(request)?).await?;
    loop {
        let frame = rpc.receive().await?;
        match (frame.get("id"), frame["method"].as_str()) {
            (Some(id), Some("session/request_permission")) => {
                // Cordis owns the approved tool path. This bridge grants no independent ACP permission.
                rpc.send(
                    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}),
                )
                .await?;
            }
            (Some(id), Some(_)) => {
                rpc.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Operation is unavailable in this ACP profile"}})).await?;
            }
            (Some(response), None) => {
                ensure!(response == &id, "Unrelated native ACP response");
                return frame
                    .get("result")
                    .cloned()
                    .context("Native ACP request failed");
            }
            (None, Some("session/update")) => {
                if let Some(observe) = observe.as_deref_mut() {
                    observe.accept(&frame["params"])?;
                }
            }
            _ => {}
        }
    }
}

struct Observation<'a> {
    session: String,
    approved: &'a [String],
    tool_calls: BTreeMap<String, NativeAcpToolOutcome>,
    text: String,
    bytes: usize,
    updates: usize,
}

impl<'a> Observation<'a> {
    fn new(session: String, approved: &'a [String]) -> Self {
        Self {
            session,
            approved,
            tool_calls: BTreeMap::new(),
            text: String::new(),
            bytes: 0,
            updates: 0,
        }
    }

    fn accept(&mut self, params: &Value) -> Result<()> {
        if params["sessionId"] != self.session {
            return Ok(());
        }
        let update = &params["update"];
        self.updates += 1;
        self.bytes += serde_json::to_vec(update)?.len();
        ensure!(
            self.updates <= MAX_UPDATES && self.bytes <= MAX_OUTPUT_BYTES,
            "Native ACP output exceeds size limit"
        );
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(text) = update["content"]["text"].as_str() {
                    self.text.push_str(text);
                }
            }
            Some("tool_call") => {
                let id = update["toolCallId"]
                    .as_str()
                    .context("DSH tool call omitted its ID")?;
                let name = update["title"]
                    .as_str()
                    .context("DSH tool call omitted its name")?;
                ensure!(
                    !self.tool_calls.contains_key(id),
                    "Duplicate native ACP tool call"
                );
                self.tool_calls.insert(
                    id.to_owned(),
                    NativeAcpToolOutcome {
                        name: name.to_owned(),
                        status: "in_progress".into(),
                        content: Value::Null,
                    },
                );
            }
            Some("tool_call_update") => {
                let id = update["toolCallId"]
                    .as_str()
                    .context("DSH tool update omitted its ID")?;
                let tool = self
                    .tool_calls
                    .get_mut(id)
                    .context("Native ACP update has no matching tool call")?;
                let Some(status) = update["status"].as_str() else {
                    return Ok(());
                };
                ensure!(
                    tool.status == "in_progress",
                    "Native ACP tool call already completed"
                );
                match status {
                    "pending" | "in_progress" => {}
                    "completed" | "failed" => {
                        ensure!(
                            status != "completed" || self.approved.contains(&tool.name),
                            "Unapproved DSH tool reported successful execution"
                        );
                        tool.status = status.to_owned();
                        tool.content = update["content"].clone();
                    }
                    _ => bail!("Unrecognized native ACP tool status"),
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(self, terminal: Value) -> Result<NativeAcpOutcome> {
        ensure!(
            self.tool_calls
                .values()
                .all(|call| call.status != "in_progress"),
            "Native ACP prompt completed with unfinished tool calls"
        );
        let stop_reason = terminal["stopReason"]
            .as_str()
            .context("Native ACP prompt omitted its stop reason")?;
        Ok(NativeAcpOutcome {
            session_id: self.session,
            stop_reason: stop_reason.to_owned(),
            text: self.text,
            tool_calls: self.tool_calls,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_updates_require_matching_session_tool_and_approval() {
        let approved = ["allowed".into()];
        let mut call = Observation::new("current".into(), &approved);
        call.accept(&json!({"sessionId":"stale","update":{"sessionUpdate":"tool_call","toolCallId":"late","title":"allowed"}})).unwrap();
        let terminal = json!({"sessionId":"current","update":{"sessionUpdate":"tool_call_update","toolCallId":"late","status":"completed"}});
        assert!(call.accept(&terminal).is_err());
        call.accept(&json!({"sessionId":"current","update":{"sessionUpdate":"tool_call","toolCallId":"late","title":"denied"}})).unwrap();
        assert!(call.accept(&terminal).is_err());
        assert!(call.finish(json!({"stopReason":"end_turn"})).is_err());
    }
}
