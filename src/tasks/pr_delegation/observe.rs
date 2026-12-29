use super::{
    domain::{DelegationError as Error, Grant, Result, Snapshot},
    identity::Permit,
    registration::TOOL,
    transition::Attempt,
};
use crate::{
    capability::{backend::TOOL_NAMESPACE, descriptor::CapabilityId},
    session::{
        tool_execution::{ToolExecutionInputEvidence, ToolExecutionSettlement},
        SessionService,
    },
    tools::{
        execution_journal::ExecutionJournal, handlers::mcp::qualified_tool_name,
        scoped::McpReadScope, service::ToolError,
    },
};
use aleph_mcp_provider_ipc::{Diagnosis, WireFailure};
use aleph_protocol::pr_delegation::Reason;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};

pub(crate) struct Observer {
    #[cfg(test)]
    pub(super) reserved: tokio::sync::Notify,
    sessions: Arc<dyn SessionService>,
    scope: McpReadScope,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Grant {
    pub(super) fn read_arguments(&self) -> Value {
        json!({"repository": self.draft().repository, "pr": self.draft().pr})
    }
}

impl Observer {
    pub(crate) fn new(
        sessions: Arc<dyn SessionService>,
        scope: McpReadScope,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            #[cfg(test)]
            reserved: tokio::sync::Notify::new(),
            sessions,
            scope,
            clock: Arc::new(clock),
        }
    }

    pub(super) fn prepare(&self, permit: Permit) -> Result<Permit> {
        let (binding, revision, grant) = permit.read_target()?;
        let name = qualified_tool_name(&grant.draft().source, TOOL);
        let remote = format!("{}:{TOOL}", grant.draft().source);
        let entry = self
            .scope
            .capture(binding, revision, &remote, &name)
            .map_err(|error| permit.read_entry_error(error))?;
        Ok(permit.with_read_entry(entry))
    }

    pub(crate) async fn read(&self, attempt: &Attempt, permit: Permit) -> Result<Snapshot> {
        if ExecutionJournal::current().is_some() || ExecutionJournal::in_handler().is_some() {
            return Err(Error::ScopeMismatch);
        }
        let permit = self.prepare(permit)?;
        let (binding, revision, grant) = permit.read_target()?;
        let name = qualified_tool_name(&grant.draft().source, TOOL);
        let remote = format!("{}:{TOOL}", grant.draft().source);
        let binding = binding.clone();
        let grant = grant.clone();
        let deadline = grant.draft().deadline;
        let start = attempt.admitted_at;
        let clock = self.clock.clone();
        let target = CapabilityId {
            namespace: TOOL_NAMESPACE.into(),
            name: name.clone(),
        };
        let stop = permit.stop.clone();
        let journal = ExecutionJournal::start_tracked_operation(
            self.sessions.clone(),
            &name,
            Some(permit.principal().into()),
            attempt.id.0.clone(),
        )
        .await
        .map_err(|_| Error::Unavailable)?
        .with_entry_authorization(move || {
            // ProviderSession repeats this guard while holding its queue lock.
            if (start..deadline).contains(&clock())
                && stop.as_ref().is_none_or(|s| s.check().is_ok())
            {
                Ok(())
            } else {
                Err(ToolError::PermissionDenied {
                    name: name.clone(),
                    reason: "outside delegated read window".into(),
                })
            }
        });
        // A receipt write may fail after the durable dispatch. Preserve a later
        // retry deadline and never tell the runner that the attempt is still new.
        let dispatched = OnceLock::new();
        let storage_error = || match dispatched.get() {
            Some((retry_at, not_dispatched)) => Error::ReadFailed {
                reason: Reason::Unavailable,
                retry_at: *retry_at,
                not_dispatched: *not_dispatched,
            },
            None => Error::Unavailable,
        };
        let result = ExecutionJournal::invoke_typed(
            Some(journal.clone()),
            target,
            ToolExecutionInputEvidence::Withheld,
            None,
            || Ok(()),
            async {
                let slot = binding
                    .reserve_tool(revision)
                    .await
                    .map_err(|_| permit.read_unavailable())?;
                #[cfg(test)]
                self.reserved.notify_one();
                let submission = permit
                    .dispatch(
                        attempt,
                        || (self.clock)(),
                        |current, authorized| {
                            slot.enqueue(current, remote, authorized.read_arguments())
                        },
                    )
                    .await?;
                let result = match submission {
                    Ok(reply) => reply
                        .await
                        .map_err(wire_error)
                        .and_then(|v| parse(&grant, v)),
                    Err(error) => Err(wire_error(error)),
                };
                let _ = dispatched.set(match &result {
                    Err(Error::ReadFailed {
                        retry_at,
                        not_dispatched,
                        ..
                    }) => (*retry_at, *not_dispatched),
                    _ => (None, false),
                });
                result
            },
            |_| storage_error(),
            |result| match result {
                Ok(_) => ToolExecutionSettlement::Succeeded,
                Err(Error::ScopeMismatch | Error::BindingChanged) => {
                    ToolExecutionSettlement::AuthorizationRefusedBeforeEntry
                }
                Err(_) => ToolExecutionSettlement::Failed,
            },
        )
        .await;
        journal
            .finish_operation(result.is_ok())
            .await
            .map_err(|_| storage_error())?;
        result
    }
}

fn wire_error(error: WireFailure) -> Error {
    let not_dispatched = matches!(error, WireFailure::NotDispatched { .. });
    let reason = match error {
        // An official isError result is non-retryable. Its diagnostic is untrusted.
        WireFailure::ToolError { .. } => Reason::InvalidSnapshot,
        WireFailure::NotDispatched { diagnosis }
        | WireFailure::Definitive { diagnosis }
        | WireFailure::OutcomeUnknown { diagnosis } => match diagnosis {
            Diagnosis::Unauthorized | Diagnosis::AuthExpired | Diagnosis::PreflightFailed => {
                Reason::Forbidden
            }
            Diagnosis::InvalidRequest | Diagnosis::ProtocolError => Reason::InvalidSnapshot,
            _ => Reason::Unavailable,
        },
    };
    Error::ReadFailed {
        reason,
        retry_at: None,
        not_dispatched,
    }
}

fn parse(grant: &Grant, content: Value) -> Result<Snapshot> {
    let invalid = || Error::ReadFailed {
        reason: Reason::InvalidSnapshot,
        retry_at: None,
        not_dispatched: false,
    };
    let [block] = content["content"]
        .as_array()
        .ok_or_else(invalid)?
        .as_slice()
    else {
        return Err(invalid());
    };
    let text = block["text"].as_str().ok_or_else(invalid)?;
    if content != json!({"content":[{"type":"text", "text":text}]}) {
        return Err(invalid());
    }
    let report: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    if report["status"] == "rate_limited" {
        let retry_at = report["retry_at"]
            .as_i64()
            .filter(|at| *at >= 0)
            .ok_or_else(invalid)?;
        if report != json!({"status":"rate_limited", "retry_at":retry_at}) {
            return Err(invalid());
        }
        return Err(Error::ReadFailed {
            reason: Reason::RateLimited,
            retry_at: Some(retry_at),
            not_dispatched: false,
        });
    }
    Snapshot::parse(grant, report).map_err(|error| match error {
        Error::ScopeMismatch => Error::ReadFailed {
            reason: Reason::Forbidden,
            retry_at: None,
            not_dispatched: false,
        },
        _ => invalid(),
    })
}
