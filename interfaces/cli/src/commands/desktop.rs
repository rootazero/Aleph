//! Paired Desktop Capability requests and CLI receipts.

use std::{ffi::OsString, io::Read, path::Path, process::ExitCode};

use aleph_client::{AlephClient, CliConfig, CliError, DeviceCredentialStore};
use aleph_protocol::{
    desktop_bridge::methods::ax::AxMutation,
    desktop_capability::{
        DesktopActRequest, DesktopBatchPlan, DesktopBatchReceipt, DesktopBatchRequest,
        DesktopCaptureTarget, DesktopCommandError, DesktopDelivery, DesktopErrorCode,
        DesktopReceipt, DesktopReceiptState, DesktopRecovery, DesktopResponse,
        DesktopScreenshotRequest, DesktopSessionOpenRequest, DesktopSessionRequest,
        DesktopSnapshotRequest, DesktopStatusRequest, DesktopVerifyRequest, ACT, BATCH,
        MAX_BATCH_BYTES, MAX_VALUE_BYTES, SCREENSHOT, SESSION_CLOSE, SESSION_OPEN, SNAPSHOT,
        STATUS, VERIFY, WINDOWS,
    },
    jsonrpc::{AUTH_REQUIRED, INVALID_PARAMS, METHOD_NOT_FOUND, PERMISSION_DENIED},
};
use clap::{
    error::{ContextKind, ContextValue, ErrorKind},
    Parser,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::cli_args::{DesktopAction, DesktopSessionAction};

impl DesktopAction {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Status { .. } => "status",
            Self::Session {
                action: DesktopSessionAction::Open,
            } => "session.open",
            Self::Session {
                action: DesktopSessionAction::Close { .. },
            } => "session.close",
            Self::Windows { .. } => "windows",
            Self::Snapshot { .. } => "snapshot",
            Self::Act { .. } => "act",
            Self::Batch { .. } => "batch",
            Self::Verify { .. } => "verify",
            Self::Screenshot { .. } => "screenshot",
        }
    }
}

pub(crate) fn parse_error(args: &[OsString], error: &clap::Error) -> Option<ExitCode> {
    // Let Clap distinguish the root command from values like `--server desktop`.
    let (global, tail) = args.iter().enumerate().skip(1).find_map(|(index, arg)| {
        if arg != "desktop" {
            return None;
        }
        let prefix = parse_global_prefix(&args[..index]).or_else(|| {
            if args[index - 1] == "help" {
                parse_global_prefix(&args[..index - 1])
            } else {
                None
            }
        })?;
        prefix
            .command
            .is_none()
            .then_some((prefix, &args[index + 1..]))
    })?;
    let tail = tail.iter().take_while(|arg| *arg != "--");
    if !global.json && !tail.clone().any(|arg| arg == "--json") {
        return None;
    }
    let message = error.to_string();
    if error.kind() == ErrorKind::DisplayHelp {
        return Some(render(
            "desktop",
            DesktopResponse {
                data: Some(json!({"help": message})),
                error: None,
            },
            true,
        ));
    }
    let mut command = tail.filter(|arg| *arg != "--json");
    let name = match command.next().and_then(|arg| arg.to_str()) {
        Some(
            name @ ("status" | "windows" | "snapshot" | "act" | "batch" | "verify" | "screenshot"),
        ) => name,
        Some("session") => match command.next().and_then(|arg| arg.to_str()) {
            Some("open") => "session.open",
            Some("close") => "session.close",
            _ => "desktop",
        },
        _ => "desktop",
    };
    Some(render_error(name, invalid_input(message), true))
}

fn parse_global_prefix(args: &[OsString]) -> Option<crate::Cli> {
    let mut args: Vec<_> = args.iter().collect();
    loop {
        match crate::Cli::try_parse_from(&args) {
            Ok(cli) => return Some(cli),
            Err(error) if error.kind() == ErrorKind::UnknownArgument => {
                let ContextValue::String(invalid) = error.get(ContextKind::InvalidArg)? else {
                    return None;
                };
                if !invalid.starts_with('-') || invalid == "--" {
                    return None;
                }
                let index = args
                    .iter()
                    .skip(1)
                    .position(|arg| *arg == invalid.as_str())?;
                args.remove(index + 1);
            }
            Err(_) => return None,
        }
    }
}

pub(crate) async fn run(
    action: DesktopAction,
    server_url: &str,
    config: &CliConfig,
    json: bool,
) -> ExitCode {
    let command = action.name();
    match execute(action, server_url, config).await {
        Ok(response) => render(command, response, json),
        Err(error) => render_error(command, error, json),
    }
}

async fn execute(
    action: DesktopAction,
    server_url: &str,
    config: &CliConfig,
) -> Result<DesktopResponse, DesktopCommandError> {
    let request = Request::prepare(action)?;
    let credential = DeviceCredentialStore::for_gateway(server_url)
        .and_then(|store| store.load())
        .map_err(preflight_failure)?
        .ok_or_else(|| pairing_required("No paired device credential for this Gateway"))?;
    let (client, mut events) = AlephClient::connect_with_credential(server_url, config, credential)
        .await
        .map_err(|err| match err {
            CliError::Rpc {
                code: AUTH_REQUIRED,
                ..
            } => pairing_required("The Gateway rejected the paired device credential"),
            _ => preflight_failure(err),
        })?;
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let response = request.send(&client).await;
    drop(client);
    drain.abort();
    response
}

struct Request {
    method: &'static str,
    params: Value,
    action_ids: Option<(String, String)>,
}

impl Request {
    fn new(method: &'static str, params: impl Serialize) -> Result<Self, DesktopCommandError> {
        Ok(Self {
            method,
            params: serde_json::to_value(params).map_err(|err| invalid_input(err.to_string()))?,
            action_ids: None,
        })
    }

    fn prepare(action: DesktopAction) -> Result<Self, DesktopCommandError> {
        match action {
            DesktopAction::Status {
                session,
                request_id,
            } => Self::new(
                STATUS,
                DesktopStatusRequest {
                    session_id: session,
                    request_id,
                },
            ),
            DesktopAction::Session {
                action: DesktopSessionAction::Open,
            } => Self::new(SESSION_OPEN, DesktopSessionOpenRequest {}),
            DesktopAction::Session {
                action: DesktopSessionAction::Close { session },
            } => Self::new(
                SESSION_CLOSE,
                DesktopSessionRequest {
                    session_id: session,
                },
            ),
            DesktopAction::Windows { session } => Self::new(
                WINDOWS,
                DesktopSessionRequest {
                    session_id: session,
                },
            ),
            DesktopAction::Snapshot {
                session,
                pid,
                window_id,
            } => Self::new(
                SNAPSHOT,
                DesktopSnapshotRequest {
                    session_id: session,
                    pid,
                    window_id,
                },
            ),
            DesktopAction::Act {
                session,
                element,
                request_id,
                action,
                value,
                stdin,
            } => {
                let mutation = match (action, value, stdin) {
                    (Some(action), None, false) => AxMutation::Perform { action },
                    (None, Some(value), false) => AxMutation::SetValue {
                        value: check_value_size(value)?,
                    },
                    (None, None, true) => AxMutation::SetValue {
                        value: read_value()?,
                    },
                    _ => {
                        return Err(invalid_input(
                            "Specify one of --action, --value, or --stdin",
                        ))
                    }
                };
                let request = DesktopActRequest {
                    session_id: session,
                    request_id: request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    element,
                    mutation,
                };
                let mut prepared = Self::new(ACT, &request)?;
                prepared.action_ids = Some((request.session_id, request.request_id));
                Ok(prepared)
            }
            DesktopAction::Batch {
                session,
                request_id,
                file,
            } => {
                let request = DesktopBatchRequest {
                    session_id: session,
                    request_id: request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    plan: read_batch_plan(&file)?,
                };
                let mut prepared = Self::new(BATCH, &request)?;
                prepared.action_ids = Some((request.session_id, request.request_id));
                Ok(prepared)
            }
            DesktopAction::Verify {
                session,
                pid,
                window_id,
                expect,
                timeout_ms,
                stable_samples,
            } => {
                let expect = serde_json::from_str(&expect).map_err(|err| {
                    invalid_input(format!(
                        "--expect must be a JSON array of state predicates ({err})"
                    ))
                })?;
                Self::new(
                    VERIFY,
                    DesktopVerifyRequest {
                        session_id: session,
                        pid,
                        window_id,
                        expect,
                        timeout_ms,
                        stable_samples,
                    },
                )
            }
            DesktopAction::Screenshot {
                session,
                display_id,
                window_id,
                pid,
            } => {
                let target = match (display_id, window_id, pid) {
                    (Some(display_id), None, None) => DesktopCaptureTarget::Display { display_id },
                    (None, Some(window_id), Some(pid)) => {
                        DesktopCaptureTarget::Window { pid, window_id }
                    }
                    _ => {
                        return Err(invalid_input(
                            "Specify --display-id or both --window-id and --pid",
                        ))
                    }
                };
                Self::new(
                    SCREENSHOT,
                    DesktopScreenshotRequest {
                        session_id: session,
                        target,
                    },
                )
            }
        }
    }

    async fn send(self, client: &AlephClient) -> Result<DesktopResponse, DesktopCommandError> {
        if client
            .verified_identity()
            .and_then(|identity| identity.user_id)
            .is_none_or(|id| id.is_empty())
        {
            return Err(pairing_required(
                "The paired device must be bound to a user",
            ));
        }
        if client.role() != "operator" {
            return Err(error(
                DesktopErrorCode::PermissionDenied,
                "The paired user must have the operator role",
                None,
            ));
        }
        if !client.is_connected() {
            return Err(error(
                DesktopErrorCode::TransportFailed,
                "The Gateway connection closed before the request",
                None,
            ));
        }

        // The shared client cannot distinguish every write failure from a lost
        // reply. Treat an ambiguous error after entering `call` as recoverable
        // by receipt lookup, with no automatic retry.
        let result = client.call(self.method, Some(self.params)).await;
        match result {
            Ok(response) => Ok(match self.action_ids {
                Some((session_id, request_id)) => {
                    project_write(self.method, response, &session_id, &request_id)
                }
                None => response,
            }),
            Err(err) => {
                if let Some(refusal) = rpc_refusal(&err) {
                    return Err(refusal);
                }
                if let Some((session_id, request_id)) = self.action_ids {
                    return Ok(uncertain_write(self.method, &session_id, &request_id));
                }
                let code = if matches!(err, CliError::Rpc { .. }) {
                    DesktopErrorCode::OperationFailed
                } else {
                    DesktopErrorCode::TransportFailed
                };
                Err(error(code, err.to_string(), None))
            }
        }
    }
}

fn read_batch_plan(path: &Path) -> Result<DesktopBatchPlan, DesktopCommandError> {
    let read = |input: &mut dyn Read| {
        let mut bytes = Vec::new();
        input
            .take(MAX_BATCH_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| invalid_input(format!("Could not read the batch plan ({err})")))?;
        if bytes.len() > MAX_BATCH_BYTES {
            return Err(invalid_input(format!(
                "The batch plan exceeds {MAX_BATCH_BYTES} bytes"
            )));
        }
        Ok(bytes)
    };
    let bytes = if path == Path::new("-") {
        read(&mut std::io::stdin().lock())?
    } else {
        let mut file = std::fs::File::open(path)
            .map_err(|err| invalid_input(format!("Could not open the batch plan ({err})")))?;
        read(&mut file)?
    };
    let plan: DesktopBatchPlan = serde_json::from_slice(&bytes)
        .map_err(|err| invalid_input(format!("Invalid batch plan ({err})")))?;
    if !plan.valid() {
        return Err(invalid_input(
            "The batch plan needs 1–16 valid reference actions and an optional valid observation",
        ));
    }
    Ok(plan)
}

fn read_value() -> Result<String, DesktopCommandError> {
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_VALUE_BYTES as u64 + 1)
        .read_to_end(&mut input)
        .map_err(|err| invalid_input(format!("Could not read stdin ({err})")))?;
    if input.len() > MAX_VALUE_BYTES {
        return Err(value_too_large());
    }
    String::from_utf8(input).map_err(|_| invalid_input("stdin must contain valid UTF-8"))
}

fn check_value_size(value: String) -> Result<String, DesktopCommandError> {
    if value.len() > MAX_VALUE_BYTES {
        Err(value_too_large())
    } else {
        Ok(value)
    }
}

fn value_too_large() -> DesktopCommandError {
    invalid_input(format!(
        "The value must be at most {MAX_VALUE_BYTES} UTF-8 bytes"
    ))
}

fn rpc_refusal(err: &CliError) -> Option<DesktopCommandError> {
    let CliError::Rpc { code, message, .. } = err else {
        return None;
    };
    let code = match *code {
        INVALID_PARAMS => DesktopErrorCode::InvalidInput,
        METHOD_NOT_FOUND => DesktopErrorCode::CapabilityUnavailable,
        AUTH_REQUIRED | PERMISSION_DENIED => DesktopErrorCode::PermissionDenied,
        _ => return None,
    };
    Some(error(code, message, None))
}

fn project_write(
    method: &str,
    mut response: DesktopResponse,
    session_id: &str,
    request_id: &str,
) -> DesktopResponse {
    if response.data.is_none() && response.error.is_some() {
        return response;
    }
    let receipt = response.data.as_ref().and_then(|data| {
        if method == BATCH {
            let receipt = DesktopBatchReceipt::deserialize(data).ok()?;
            Some((
                receipt.session_id,
                receipt.request_id,
                receipt.state,
                receipt.error,
            ))
        } else {
            let receipt = DesktopReceipt::deserialize(data).ok()?;
            Some((
                receipt.session_id,
                receipt.request_id,
                receipt.state,
                receipt.error,
            ))
        }
    });
    let Some((_, _, state, receipt_error)) =
        receipt.filter(|(session, request, _, _)| session == session_id && request == request_id)
    else {
        return uncertain_write(method, session_id, request_id);
    };
    response.error = response
        .error
        .or(receipt_error)
        .or_else(|| write_state_error(method, state));
    response
}

fn write_state_error(method: &str, state: DesktopReceiptState) -> Option<DesktopCommandError> {
    let kind = if method == BATCH { "batch" } else { "action" };
    match state {
        DesktopReceiptState::Succeeded => None,
        DesktopReceiptState::Pending => Some(error(
            DesktopErrorCode::ActionPending,
            format!("The {kind} is pending"),
            Some(DesktopRecovery::LookupReceipt),
        )),
        DesktopReceiptState::Unknown => Some(error(
            DesktopErrorCode::DeliveryUnknown,
            format!("The {kind} outcome is unknown"),
            Some(DesktopRecovery::LookupReceipt),
        )),
        DesktopReceiptState::Refused | DesktopReceiptState::Failed => Some(error(
            DesktopErrorCode::OperationFailed,
            format!("The {kind} did not succeed"),
            None,
        )),
    }
}

fn uncertain_write(method: &str, session_id: &str, request_id: &str) -> DesktopResponse {
    let kind = if method == BATCH { "batch" } else { "action" };
    DesktopResponse {
        data: Some(
            json!({"session_id": session_id, "request_id": request_id, "delivery": DesktopDelivery::Unknown}),
        ),
        error: Some(error(
            DesktopErrorCode::DeliveryUnknown,
            format!("Could not obtain the {kind} receipt from the Gateway"),
            Some(DesktopRecovery::LookupReceipt),
        )),
    }
}

fn error(
    code: DesktopErrorCode,
    message: impl Into<String>,
    recovery: Option<DesktopRecovery>,
) -> DesktopCommandError {
    DesktopCommandError {
        code,
        message: message.into(),
        recovery,
    }
}

fn invalid_input(message: impl Into<String>) -> DesktopCommandError {
    error(DesktopErrorCode::InvalidInput, message, None)
}

pub(crate) fn preflight_failure(err: CliError) -> DesktopCommandError {
    error(DesktopErrorCode::TransportFailed, err.to_string(), None)
}

fn pairing_required(message: &str) -> DesktopCommandError {
    error(
        DesktopErrorCode::PairingRequired,
        message,
        Some(DesktopRecovery::PairDevice),
    )
}

pub(crate) fn render_error(command: &str, error: DesktopCommandError, json: bool) -> ExitCode {
    render(
        command,
        DesktopResponse {
            data: None,
            error: Some(error),
        },
        json,
    )
}

fn render(command: &str, response: DesktopResponse, json: bool) -> ExitCode {
    let exit = match response.error.as_ref().map(|error| error.code) {
        None => ExitCode::SUCCESS,
        Some(DesktopErrorCode::InvalidInput) => ExitCode::from(2),
        Some(_) => ExitCode::FAILURE,
    };
    if json {
        #[derive(Serialize)]
        struct Envelope<'a> {
            version: u8,
            ok: bool,
            command: &'a str,
            #[serde(flatten)]
            response: DesktopResponse,
        }
        let envelope = Envelope {
            version: 1,
            ok: response.error.is_none(),
            command,
            response,
        };
        println!(
            "{}",
            serde_json::to_string(&envelope).expect("serialize desktop response")
        );
    } else {
        if let Some(data) = response.data {
            crate::output::print_json(&data);
        }
        if let Some(error) = response.error {
            eprintln!("Error: {}", error.message);
            if let Some(recovery) = error.recovery {
                eprintln!("{}", recovery_hint(recovery));
            }
        }
    }
    exit
}

fn recovery_hint(recovery: DesktopRecovery) -> &'static str {
    match recovery {
        DesktopRecovery::PairDevice => "Create a user-bound ticket with `aleph-server pair --user ID` and run `aleph-tui --pair` against this Gateway.",
        DesktopRecovery::PickWindow => "Select an exact window ID from `aleph desktop windows`.",
        DesktopRecovery::OpenSession => "Open a desktop session with `aleph desktop session open`.",
        DesktopRecovery::TakeSnapshot => "Take a new `aleph desktop snapshot` to refresh the reference.",
        DesktopRecovery::LookupReceipt => "Look up the receipt with `aleph desktop status --session ID --request-id ID`.",
        DesktopRecovery::VerifyState => "Use `aleph desktop verify` to establish the current state.",
        DesktopRecovery::RepeatObservation => "Repeat the read with `aleph desktop snapshot` or `aleph desktop verify`.",
    }
}
