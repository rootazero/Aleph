//! Caller-visible operations that use, but never return, a local credential.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::RwLock;
use tokio::time::{timeout_at, Instant};
use tokio_util::sync::CancellationToken;
use url::Url;
use zeroize::Zeroizing;

use crate::config::Config;
use crate::error::Result;
use crate::gateway::execution_engine::tool_service_builder::operator_approval_requester;
use crate::gateway::security::shared_token::SharedTokenManager;
use crate::sandbox::exec_approval::{ApprovalAction, ApprovalOutcome};
use crate::secrets::shell_access::{CredentialTarget, SshConfigSources};
use crate::secrets::{ssh_config, VaultSecretResolver};
use crate::sync_primitives::Arc;
use crate::tools::AlephTool;

const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const APPROVAL_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShellAccessArgs {
    /// Configured HTTPS target.
    CredentialGet { target: String },
    /// Static SSH connection metadata.
    SshConfig { alias: String },
}

#[derive(Clone)]
pub(crate) struct ShellAccessTool {
    config: Option<Arc<RwLock<Config>>>,
    vault: Option<Arc<VaultSecretResolver>>,
}

#[cfg(windows)]
mod fixed;
#[cfg(windows)]
pub use fixed::fixed_key_consumers;

fn single_use_action(summary: String) -> ApprovalAction {
    let mut action = ApprovalAction::for_tool_call(
        ShellAccessTool::NAME,
        &Value::Null,
        "This operation requires single-use operator approval",
    )
    .offering(crate::exec::allowed_decisions::once_only());
    action.summary = summary;
    action.grant_key = None;
    action
}

impl ShellAccessTool {
    pub(crate) fn new(
        config: Option<Arc<RwLock<Config>>>,
        vault: Option<Arc<SharedTokenManager>>,
    ) -> Self {
        Self {
            config,
            vault: vault.map(|manager| Arc::new(VaultSecretResolver::new(manager))),
        }
    }
}

#[async_trait]
impl AlephTool for ShellAccessTool {
    const NAME: &'static str = "shell_access";
    const DESCRIPTION: &'static str = "Request one operator-approved use of an explicitly configured local credential for a fixed HTTPS GET, or look up static connection metadata for an SSH alias in approved config sources without contacting a host or agent. Returns filtered results and never returns credentials.";
    type Args = ShellAccessArgs;
    type Output = Value;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        Ok(match self.run(args).await {
            Ok(result) => serde_json::json!({"success": true, "result": result}),
            Err(error) => serde_json::json!({"success": false, "error": error}),
        })
    }
}

impl ShellAccessTool {
    async fn run(&self, args: ShellAccessArgs) -> std::result::Result<Value, &'static str> {
        let scope =
            CallScope::current().ok_or("Shell access requires an attended agent tool call")?;
        let config = self
            .config
            .as_ref()
            .ok_or("Shell access is not configured")?;
        let requester = operator_approval_requester().ok_or("Operator approval is unavailable")?;
        let (operation, summary) = {
            let config = config.read().await;
            match args {
                ShellAccessArgs::CredentialGet { target } => {
                    if !target_identifier(&target) {
                        return Err("Invalid credential target identifier");
                    }
                    let policy = config
                        .shell_access
                        .targets
                        .get(&target)
                        .ok_or("Credential target is not configured")?;
                    let url = checked_target(policy)?;
                    let cli = config.shell_access.one_password_cli.clone();
                    let summary = format!("Use credential target {target} once: GET {url}");
                    (
                        Operation::Get {
                            target,
                            policy: policy.clone(),
                            url,
                            cli,
                        },
                        summary,
                    )
                }
                ShellAccessArgs::SshConfig { alias } => {
                    if !ssh_config::valid_alias(&alias) {
                        return Err("Invalid SSH alias");
                    }
                    let sources = config.shell_access.ssh.clone();
                    if sources.files.is_empty() {
                        return Err("No SSH configuration sources are authorized");
                    }
                    let summary = format!("Read static SSH HostName, User and Port for {alias}");
                    (Operation::Ssh { sources, alias }, summary)
                }
            }
        };
        let action = single_use_action(summary);
        let deadline = Instant::now() + APPROVAL_WINDOW;
        let decision = requester
            .request_operator_once(&action, &CancellationToken::new(), deadline)
            .await;
        if decision.outcome != ApprovalOutcome::Approved || !scope.is_current(deadline) {
            return Err("Single-use operator approval was not granted");
        }
        timeout_at(deadline, self.consume(operation, config, &scope, deadline))
            .await
            .map_err(|_| "The approved operation expired")?
    }

    async fn consume(
        &self,
        operation: Operation,
        config: &RwLock<Config>,
        scope: &CallScope,
        deadline: Instant,
    ) -> std::result::Result<Value, &'static str> {
        match operation {
            Operation::Get {
                target,
                policy,
                url,
                cli,
            } => {
                let guard = config.read().await;
                if guard.shell_access.targets.get(&target) != Some(&policy)
                    || guard.shell_access.one_password_cli != cli
                    || !scope.is_current(deadline)
                {
                    return Err("The approved credential operation changed or expired");
                }
                // Pin the approved configuration through the authorized side effects.
                let client = checked_client(&url).await?;
                if !scope.is_current(deadline) {
                    return Err("The approved credential operation changed or expired");
                }
                let secret = policy
                    .source
                    .resolve(
                        self.vault
                            .as_deref()
                            .map(|vault| vault as &dyn crate::secrets::AsyncSecretResolver),
                        cli.as_deref(),
                        deadline,
                    )
                    .await?;
                if !scope.is_current(deadline) {
                    return Err("The approved credential operation changed or expired");
                }
                let result = fetch_fields(client, url, &policy.fields, secret.expose()).await?;
                drop(secret);
                drop(guard);
                if !scope.is_current(deadline) {
                    return Err("The approved credential operation changed or expired");
                }
                Ok(result)
            }
            Operation::Ssh { sources, alias } => {
                let guard = config.read().await;
                if guard.shell_access.ssh != sources || !scope.is_current(deadline) {
                    return Err("The approved SSH operation changed or expired");
                }
                let read = tokio_util::task::AbortOnDropHandle::new(tokio::task::spawn_blocking(
                    move || {
                        (Instant::now() < deadline).then(|| {
                            ssh_config::resolve_ssh_config(
                                &sources.files,
                                &sources.include_roots,
                                &alias,
                            )
                        })
                    },
                ));
                let metadata = read
                    .await
                    .map_err(|_| "SSH configuration resolution failed")?
                    .ok_or("The approved SSH operation changed or expired")?
                    .map_err(|error| match error {
                        ssh_config::SshConfigError::Unresolved => {
                            "SSH configuration requires dynamic resolution"
                        }
                        ssh_config::SshConfigError::UnsupportedPlatform => {
                            "Secure SSH configuration reads are unsupported on this platform"
                        }
                        ssh_config::SshConfigError::LimitExceeded => {
                            "SSH configuration exceeded its resolution limits"
                        }
                        _ => "Could not safely resolve the authorized SSH configuration",
                    })?;
                drop(guard);
                if !scope.is_current(deadline) {
                    return Err("The approved SSH operation changed or expired");
                }
                Ok(serde_json::json!({
                    "HostName": metadata.host_name.map(|value| publish(&value)),
                    "User": metadata.user.map(|value| publish(&value)),
                    "Port": metadata.port,
                }))
            }
        }
    }
}

struct CallScope {
    session: String,
    identity: crate::approval::CallIdentity,
    originator: Option<String>,
}

impl CallScope {
    fn current() -> Option<Self> {
        let turn = crate::tools::turn_context::current_turn_context()?;
        if turn.unattended {
            return None;
        }
        Some(Self {
            session: turn.session_key.to_key_string(),
            identity: crate::approval::current_call_identity()?,
            originator: crate::tools::turn_context::current_originator(),
        })
    }

    fn is_current(&self, deadline: Instant) -> bool {
        Instant::now() < deadline
            && Self::current().is_some_and(|current| {
                current.session == self.session
                    && current.identity == self.identity
                    && current.originator == self.originator
            })
    }
}

enum Operation {
    Get {
        target: String,
        policy: CredentialTarget,
        url: Url,
        cli: Option<PathBuf>,
    },
    Ssh {
        sources: SshConfigSources,
        alias: String,
    },
}

fn target_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn checked_target(target: &CredentialTarget) -> std::result::Result<Url, &'static str> {
    const INVALID: &str =
        "Credential target requires a bounded HTTPS URL and explicit top-level JSON fields";
    if target.url.len() > 768
        || !target.url.is_ascii()
        || target
            .url
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || target.fields.is_empty()
        || target.fields.len() > 16
        || !target.fields.iter().all(|field| target_identifier(field))
    {
        return Err(INVALID);
    }
    // Reject ambiguous authority syntax before URL parsing normalizes it away.
    let (scheme, rest) = target.url.split_once("://").ok_or(INVALID)?;
    let authority = rest.split('/').next().ok_or(INVALID)?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || rest.contains('\\')
    {
        return Err(INVALID);
    }
    let url = Url::parse(&target.url).map_err(|_| INVALID)?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(INVALID);
    }
    Ok(url)
}

async fn checked_client(url: &Url) -> std::result::Result<reqwest::Client, &'static str> {
    const INVALID: &str = "Credential target is not an approved public HTTPS destination";
    let (_, pinned) = aleph_ssrf_connect::validate_url_with_pinned(
        url.as_str(),
        &crate::security::ssrf::SsrfPolicy::default(),
    )
    .await
    .map_err(|_| INVALID)?;
    let mut builder = credential_http_client();
    if let Some(addr) = pinned {
        builder = builder.resolve(url.host_str().ok_or(INVALID)?, addr);
    }
    builder
        .build()
        .map_err(|_| "HTTPS credential consumer is unavailable")
}

fn credential_http_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15))
}

async fn fetch_fields(
    client: reqwest::Client,
    url: Url,
    fields: &[String],
    secret: &str,
) -> std::result::Result<Value, &'static str> {
    let response = send_get(client, url, secret).await?;
    read_fields(response, fields, secret).await
}

async fn send_get(
    client: reqwest::Client,
    url: Url,
    secret: &str,
) -> std::result::Result<reqwest::Response, &'static str> {
    const FAILED: &str = "Configured credential request failed";
    if secret.is_empty() || secret.len() > 8192 || !secret.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("The credential is not a usable Bearer token");
    }
    let mut header =
        reqwest::header::HeaderValue::from_str(&Zeroizing::new(format!("Bearer {secret}")))
            .map_err(|_| "The credential is not a usable Bearer token")?;
    header.set_sensitive(true);
    let response = client
        .get(url)
        .header(reqwest::header::AUTHORIZATION, header)
        .send()
        .await
        .map_err(|_| FAILED)?;
    Ok(response)
}

async fn read_fields(
    mut response: reqwest::Response,
    fields: &[String],
    secret: &str,
) -> std::result::Result<Value, &'static str> {
    const FAILED: &str = "Configured credential request failed";
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
    {
        return Err(FAILED);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(FAILED);
        }
        body.extend_from_slice(&chunk);
    }
    project_fields(&body, fields, secret)
}

fn project_fields(
    body: &[u8],
    fields: &[String],
    secret: &str,
) -> std::result::Result<Value, &'static str> {
    let response = serde_json::from_slice::<Map<String, Value>>(body)
        .map_err(|_| "Credential response was not a JSON object")?;
    let mut output = Map::new();
    for field in fields {
        if field.contains(secret) {
            continue;
        }
        let value = match response.get(field) {
            Some(Value::String(value)) => {
                Value::String(publish(&value.replace(secret, "[REDACTED]")))
            }
            Some(value @ (Value::Bool(_) | Value::Number(_) | Value::Null)) => value.clone(),
            _ => continue,
        };
        if !value.to_string().contains(secret) {
            output.insert(field.clone(), value);
        }
    }
    Ok(Value::Object(output))
}

fn publish(text: &str) -> String {
    super::partial_output::with_global_policy(|policy| {
        super::partial_output::publish_bounded(text.as_bytes(), false, policy)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_withholds_echoed_tokens_and_unlisted_or_nested_values() {
        let fields = ["name", "object", "status"].map(str::to_owned);
        let value = project_fields(
            br#"{"name":"hello SYNTHETIC123", "status":true, "object":{"key":"SYNTHETIC123"}, "other":"hidden"}"#,
            &fields, "SYNTHETIC123",
        ).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"name":"hello [REDACTED]", "status":true})
        );
    }

    #[tokio::test]
    async fn fixed_https_consumer_projects_fields_refuses_redirect_and_bounds_body() {
        use axum::extract::Request;
        use axum::response::{IntoResponse, Redirect};
        use axum::{http::StatusCode, routing::get, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        const FIXTURE_TOKEN: &str = "SYNTHETIC123";
        let _ = rustls::crypto::ring::default_provider().install_default();
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let pem = cert.cert.pem();
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
            pem.as_bytes().to_vec(),
            cert.signing_key.serialize_pem().into_bytes(),
        )
        .await
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let redirected = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route(
                "/status",
                get(|request: Request| async move {
                    let auth = request
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok());
                    if auth == Some("Bearer SYNTHETIC123") && request.uri().query().is_none() {
                        (
                            StatusCode::OK,
                            "{\"state\":\"up SYNTHETIC123\",\"private\":\"omit\"}",
                        )
                    } else {
                        (StatusCode::UNAUTHORIZED, "fixture rejected the request")
                    }
                }),
            )
            .route(
                "/redirect",
                get(|| async { Redirect::temporary("/unexpected") }),
            )
            .route(
                "/unexpected",
                get({
                    let redirected = redirected.clone();
                    move || async move {
                        redirected.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/too-large",
                get(|| async { vec![b'x'; MAX_RESPONSE_BYTES + 1].into_response() }),
            );
        let server = tokio::spawn(
            axum_server::from_tcp_rustls(listener, tls)
                .unwrap()
                .serve(router.into_make_service()),
        );
        let client = credential_http_client()
            .add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).unwrap())
            .build()
            .unwrap();
        let url = |path| Url::parse(&format!("https://{addr}{path}")).unwrap();
        let fields = ["state".into()];
        let result = fetch_fields(client.clone(), url("/status"), &fields, FIXTURE_TOKEN).await;
        let redirect = fetch_fields(client.clone(), url("/redirect"), &fields, FIXTURE_TOKEN).await;
        let overflow = fetch_fields(client, url("/too-large"), &fields, FIXTURE_TOKEN).await;
        server.abort();
        assert_eq!(
            result.unwrap(),
            serde_json::json!({"state": "up [REDACTED]"})
        );
        assert!(redirect.is_err());
        assert_eq!(redirected.load(Ordering::SeqCst), 0);
        assert!(overflow.is_err());
    }

    #[tokio::test]
    async fn refuses_plaintext_urls_and_loopback() {
        let mut target = CredentialTarget {
            source: crate::secrets::shell_access::CredentialSource::Vault {
                name: "fake".into(),
            },
            url: "http://example.com/status".into(),
            fields: vec!["status".into()],
        };
        assert!(checked_target(&target).is_err());
        target.url = "https://example.com/status?credential=testing".into();
        assert!(checked_target(&target).is_err());
        for url in [
            "https://@example.com/status",
            "https://example.com/path\\status",
        ] {
            target.url = url.into();
            assert!(checked_target(&target).is_err());
        }
        target.url = "https://127.0.0.1/status".into();
        assert!(checked_client(&checked_target(&target).unwrap())
            .await
            .is_err());
    }
}
