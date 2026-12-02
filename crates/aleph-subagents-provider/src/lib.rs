//! Private Subagents companion process and its duplex dispatcher.

mod children;
mod host;
mod runner;

use std::io;
use std::time::Duration;

use aleph_protocol::subagents_provider::{
    ChildOutcome, ChildPhase, ChildTerminal, CoreMessage, ProviderFault, ProviderMessage,
};
use aleph_subagents_provider_ipc::connect_provider;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;

use children::Children;
use host::HostClient;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Active,
    Draining,
    Acknowledged,
}

/// Serve a supervised generation on exclusive pipes. A graceful exit waits
/// for the supervisor to observe the shutdown acknowledgment and close stdin.
pub async fn serve<R, W>(reader: R, writer: W, startup_timeout: Duration) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (generation, mut connection) = connect_provider(reader, writer, startup_timeout).await?;
    let host = HostClient::new(connection.sender(), connection.closed());
    let mut children = Children::default();
    let mut runs = JoinSet::new();
    let mut state = State::Active;
    let result = loop {
        if state == State::Draining && runs.is_empty() {
            if host.send(ProviderMessage::ShutdownAck).await.is_err() {
                break Ok(());
            }
            state = State::Acknowledged;
        }
        tokio::select! {
            message = connection.recv() => match message {
                None => break Ok(()),
                Some(CoreMessage::Bootstrap(_)) => break Err(protocol_error("duplicate bootstrap")),
                Some(CoreMessage::StartChild(request)) => {
                    let child = request.child.clone();
                    let admitted = if state == State::Active {
                        children.start(child.handle, request.scope.clone())
                    } else {
                        Err(ProviderFault::Unavailable("Subagents generation is draining".into()))
                    };
                    match admitted {
                        Ok(cancel) => {
                            if host.send(ProviderMessage::ChildState { child: child.clone(), phase: ChildPhase::Accepted }).await.is_err() {
                                break Ok(());
                            }
                            let child_host = host.clone();
                            runs.spawn(async move {
                                let outcome = if child_host.send(ProviderMessage::ChildState { child: child.clone(), phase: ChildPhase::Running }).await.is_ok() {
                                    runner::run(child_host, request, cancel).await
                                } else {
                                    ChildOutcome::Cancelled
                                };
                                ChildTerminal { generation, child, outcome }
                            });
                        }
                        Err(ProviderFault::InvalidRequest(_)) => break Err(protocol_error("duplicate active child handle")),
                        Err(error) => {
                            let terminal = ChildTerminal { generation, child, outcome: ChildOutcome::Failed(error) };
                            if host.send(ProviderMessage::ChildTerminal(terminal)).await.is_err() {
                                break Ok(());
                            }
                        }
                    }
                }
                Some(CoreMessage::CancelChild(handle)) => children.cancel(handle),
                Some(CoreMessage::HostDelta { call, delta }) => host.delta(call, delta),
                Some(CoreMessage::HostResult { call, result }) => host.result(call, result),
                Some(CoreMessage::SetConcurrencyLimit { max_per_session }) => children.set_limit(max_per_session),
                Some(CoreMessage::Shutdown) if state == State::Active => {
                    state = State::Draining;
                    children.cancel_all();
                }
                Some(CoreMessage::Shutdown) => {}
            },
            Some(terminal) = runs.join_next(), if !runs.is_empty() => {
                let terminal = match terminal {
                    Ok(terminal) => terminal,
                    Err(error) => break Err(io::Error::other(error)),
                };
                if !children.settle(terminal.child.handle) {
                    break Err(protocol_error("terminal response has no admitted child"));
                }
                if host.send(ProviderMessage::ChildTerminal(terminal)).await.is_err() {
                    break Ok(());
                }
            }
        }
    };
    children.cancel_all();
    host.clear();
    runs.shutdown().await;
    if result.is_ok() {
        return connection.join().await;
    }
    let _ = connection.close().await;
    result
}

fn protocol_error(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
