use std::{collections::HashMap, path::Path, process::Stdio, sync::Arc};

use aleph_mcp_provider_ipc::Diagnosis;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex as AsyncMutex,
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;

use super::{Events, McpTransport, PendingRequests, malformed, process::ChildTree, result_message};
use crate::{
    error::{EngineError, Result, mark_dispatched, transport_lost},
    jsonrpc::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse},
};

const MAX_LINE: usize = 8 * 1024 * 1024;

const UNSAFE_ENV_KEYS: &[&str] = &[
    "ALEPH_MCP_GUARDIAN_FD",
    "ALEPH_MCP_PROVIDER_OWNER_TOKEN",
    "ALEPH_MCP_PROVIDER_GUARDIAN",
    // Dynamic-loader hijacking (glibc / macOS dyld)
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    // Interpreter prelude / module injection
    "NODE_OPTIONS",
    "NODE_REPL_EXTERNAL_MODULE",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PYTHONINSPECT",
    "PERL5OPT",
    "PERL5LIB",
    "RUBYOPT",
    "RUBYLIB",
    // Shell startup / tracing hooks
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "PS4",
    "GIT_EXTERNAL_DIFF",
    // JVM / Java agent injection
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "JAVA_OPTS",
    "JVM_OPTS",
];

/// Returns `true` if `key` is an interpreter/loader bootstrap variable that
/// must not be forwarded to a spawned MCP server process. Case-insensitive to
/// match OS env-var lookup semantics on case-insensitive platforms.
fn is_unsafe_env_key(key: &str) -> bool {
    UNSAFE_ENV_KEYS
        .iter()
        .any(|denied| denied.eq_ignore_ascii_case(key))
}

/// Map of in-flight request ids to the channel awaiting their response.
type Pending = Arc<PendingRequests<Result<JsonRpcResponse>>>;

pub(crate) struct StdioTransport {
    child: AsyncMutex<Child>,
    tree: ChildTree,
    input: Arc<AsyncMutex<ChildStdin>>,
    pending: Pending,
    reader: AsyncMutex<Option<JoinHandle<ChildStdout>>>,
    events: Events,
    diagnostic_secrets: Option<Vec<String>>,
}

impl StdioTransport {
    pub async fn spawn(
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: Option<&Path>,
        runtime: Option<&str>,
        events: Events,
    ) -> Result<Self> {
        check_runtime(runtime, &events).await?;
        if events.lost.is_cancelled() {
            return Err(EngineError::Local(Diagnosis::Cancelled));
        }
        let (mut child, tree) = super::process::spawn(
            command,
            args,
            |process| {
                configure_environment(process, env);
                process
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                if let Some(cwd) = cwd {
                    process.current_dir(cwd);
                }
            },
            &events.lost,
            events.timeout,
        )
        .await?;
        let input = Arc::new(AsyncMutex::new(child.stdin.take().expect("piped stdin")));
        let output = child.stdout.take().expect("piped stdout");
        let pending = Pending::default();
        let reader = tokio::spawn(read_loop(
            output,
            input.clone(),
            pending.clone(),
            events.clone(),
        ));
        Ok(Self {
            child: AsyncMutex::new(child),
            tree,
            input,
            pending,
            reader: AsyncMutex::new(Some(reader)),
            events,
            diagnostic_secrets: diagnostic_secrets(args, env),
        })
    }
}

fn diagnostic_secrets(args: &[String], env: &HashMap<String, String>) -> Option<Vec<String>> {
    let mut secrets: Vec<_> = env
        .iter()
        .filter(|(name, _)| !is_unsafe_env_key(name))
        .map(|(_, value)| value.clone())
        .collect();
    for argument in args {
        // Collect the whole argument and the value in unambiguous attached options.
        // Opaque arguments can hide a credential inside syntax we cannot interpret.
        let value = match argument.split_once(['=', ':']) {
            Some((name, value))
                if name
                    .strip_prefix("--")
                    .or_else(|| name.strip_prefix('/'))
                    .or_else(|| name.strip_prefix('-').filter(|name| name.len() == 1))
                    .is_some_and(|name| !name.is_empty() && plain_argument(name)) =>
            {
                value
            }
            // A leading slash can introduce a compact option even on Unix.
            // Without an explicit separator its operand cannot be redacted reliably.
            None if argument.starts_with('/') && argument.len() > 2 => return None,
            None if !argument.starts_with('-') || argument.starts_with("--") => argument,
            None if argument.len() == 2 => argument,
            _ => return None,
        };
        if !plain_argument(value) {
            return None;
        }
        secrets.push(argument.clone());
        if value != argument {
            secrets.push(value.to_owned());
        }
    }
    Some(secrets)
}

fn plain_argument(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.\\/".contains(&byte))
}

fn configure_environment(command: &mut Command, env: &HashMap<String, String>) {
    command.env_clear();
    command.envs(std::env::vars_os().filter(|(key, _)| {
        let name = key.to_string_lossy();
        !super::secret_env::is_secret_env(&name) && !is_unsafe_env_key(&name)
    }));
    command.envs(env.iter().filter(|(key, _)| !is_unsafe_env_key(key)));
}

async fn check_runtime(runtime: Option<&str>, events: &Events) -> Result<()> {
    let kinds = runtime.unwrap_or_default().to_ascii_lowercase();
    let commands: &[&str] = match kinds.as_str() {
        "node" | "nodejs" => &["node"],
        "python" | "python3" => &["python3", "python"],
        "bun" => &["bun"],
        "deno" => &["deno"],
        _ => return Ok(()),
    };
    let args = ["--version".to_owned()];
    for command in commands {
        match super::process::probe(
            command,
            &args,
            |probe| {
                configure_environment(probe, &HashMap::new());
                probe
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            },
            &events.lost,
            events.timeout,
        )
        .await
        {
            Ok(true) => return Ok(()),
            Ok(false)
            | Err(EngineError::Local(Diagnosis::ConnectionUnavailable | Diagnosis::TimedOut)) => {}
            Err(error) => return Err(error),
        }
    }
    Err(EngineError::Local(Diagnosis::ConnectionUnavailable))
}

async fn write_line(
    input: &AsyncMutex<ChildStdin>,
    message: &impl Serialize,
    lost: &CancellationToken,
    dispatch: bool,
) -> Result<()> {
    let mut bytes =
        serde_json::to_vec(message).map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
    if bytes.len() > MAX_LINE {
        return Err(EngineError::Local(Diagnosis::Capacity));
    }
    bytes.push(b'\n');
    let mut input = input.lock().await;
    if lost.is_cancelled() {
        return Err(transport_lost());
    }
    let guard = lost.clone().drop_guard();
    if dispatch {
        mark_dispatched();
    }
    input
        .write_all(&bytes)
        .await
        .map_err(|_| transport_lost())?;
    guard.disarm();
    Ok(())
}

#[async_trait]
impl McpTransport for StdioTransport {
    async fn send_request_with_headers(
        &self,
        request: &JsonRpcRequest,
        _: &[(String, String)],
    ) -> Result<JsonRpcResponse> {
        let (_pending, receive) = self.pending.insert(request.id);
        tokio::time::timeout(self.events.timeout, async {
            write_line(&self.input, request, &self.events.lost, true).await?;
            tokio::select! {
                biased;
                response = receive => response.map_err(|_| transport_lost())?,
                () = self.events.lost.cancelled() => Err(transport_lost()),
            }
        })
        .await
        .map_err(|_| EngineError::Transport(Diagnosis::TimedOut))?
    }

    async fn send_notification(&self, notification: &JsonRpcNotification) -> Result<()> {
        tokio::time::timeout(
            self.events.timeout,
            write_line(&self.input, notification, &self.events.lost, false),
        )
        .await
        .map_err(|_| EngineError::Transport(Diagnosis::TimedOut))?
    }

    fn diagnostic_secrets(&self) -> Option<Vec<String>> {
        self.diagnostic_secrets.clone()
    }

    async fn close(&self) -> Result<()> {
        self.events.lost.cancel();
        // Stop I/O while retaining stdout through the process census. Closing
        // the pipe first can make a healthy leader exit on a concurrent write.
        let reader = self
            .reader
            .lock()
            .await
            .take()
            .ok_or(EngineError::Cleanup)?;
        let stdout = reader.await;
        let cleanup = self.tree.close(&mut *self.child.lock().await).await;
        drop(stdout.map_err(|_| EngineError::Cleanup)?);
        cleanup
    }
}

async fn read_loop(
    output: ChildStdout,
    input: Arc<AsyncMutex<ChildStdin>>,
    pending: Pending,
    events: Events,
) -> ChildStdout {
    let mut lines = BufReader::new(output);
    let mut line = Vec::new();
    let mut replies = JoinSet::new();
    loop {
        tokio::select! {
            () = events.lost.cancelled() => break,
            _ = replies.join_next(), if !replies.is_empty() => {},
            result = bounded_line(&mut lines, &mut line) => {
                match result {
                    Ok(true) => {},
                    _ => break,
                }
                if let Ok(message) = serde_json::from_slice::<Value>(&line) {
                    if message.get("jsonrpc").and_then(Value::as_str) == Some("2.0") {
                        match (message.get("method").and_then(Value::as_str), message.get("id")) {
                            (Some(_), Some(_)) => {
                                pending.spawn_reverse(&mut replies, None, || {
                                    let events = events.clone();
                                    let input = input.clone();
                                    async move {
                                        let response = events.reply(message).await;
                                        let _ = tokio::time::timeout(events.timeout, write_line(&input, &response, &events.lost, false)).await;
                                    }
                                });
                            }
                            (Some(method), None) => events.notification(method),
                            (None, Some(id)) => {
                                if let Some(id) = id.as_u64() && let Some(send) = pending.take(id) {
                                    let _ = send.send(result_message(message, id));
                                }
                            }
                            (None, None) => {},
                        }
                    }
                }
                line.clear();
            }
        }
    }
    events.lost.cancel();
    replies.shutdown().await;
    lines.into_inner()
}

// The buffer retains partial lines across select branches and caps allocation before copying.
async fn bounded_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> Result<bool> {
    loop {
        let next = reader.fill_buf().await.map_err(|_| transport_lost())?;
        if next.is_empty() {
            return Ok(false);
        }
        let newline = next.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(next.len(), |index| index + 1);
        if count > MAX_LINE.saturating_sub(line.len()) {
            return Err(malformed());
        }
        line.extend_from_slice(&next[..count]);
        reader.consume(count);
        if newline.is_some() {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_environment_preserves_configured_values_and_rejects_bootstrap_keys() {
        let mut command = Command::new("unused-server");
        let env = HashMap::from([
            ("PATH".into(), "/path with spaces:/another path".into()),
            ("FIXTURE_API_KEY".into(), "explicit credential".into()),
            ("Ld_PrElOaD".into(), "forbidden".into()),
            ("NODE_OPTIONS".into(), "forbidden".into()),
        ]);
        configure_environment(&mut command, &env);
        let vars: HashMap<_, _> = command.as_std().get_envs().collect();
        let get = |key: &str| vars.get(std::ffi::OsStr::new(key)).copied().flatten();
        assert_eq!(
            get("PATH"),
            Some(std::ffi::OsStr::new("/path with spaces:/another path"))
        );
        assert_eq!(
            get("FIXTURE_API_KEY"),
            Some(std::ffi::OsStr::new("explicit credential"))
        );
        assert!(
            !vars
                .keys()
                .any(|key| is_unsafe_env_key(&key.to_string_lossy()))
        );
    }

    #[tokio::test]
    async fn stdio_stdout_frame_limit_includes_delimiter_and_bounds_allocation() {
        let mut bytes = vec![b'x'; MAX_LINE];
        bytes[MAX_LINE - 1] = b'\n';
        let mut line = Vec::new();
        assert!(
            bounded_line(&mut BufReader::new(bytes.as_slice()), &mut line)
                .await
                .unwrap()
        );
        assert_eq!(line.len(), MAX_LINE);

        line.clear();
        bytes[MAX_LINE - 1] = b'x';
        bytes.push(b'\n');
        let error = bounded_line(&mut BufReader::new(bytes.as_slice()), &mut line)
            .await
            .expect_err("a delimiter beyond the bound is rejected");
        assert_eq!(error.diagnosis(), Diagnosis::ProtocolError);
        assert!(line.len() <= MAX_LINE);
    }
}
