mod held_inputs;
mod operations;

#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{io, sync::Arc, time::Duration};

use aleph_desktop::computer_use_ipc::{
    read_frame, write_frame, write_response, ProviderCapabilities, ProviderFrame, ProviderRequest,
    COMPUTER_USE_PROVIDER_PROTOCOL,
};
use aleph_desktop::{DesktopError, DesktopPlatform};
use tokio::io::{AsyncWrite, Stdout};
use tokio::sync::{mpsc, oneshot, Mutex};

use held_inputs::HeldInputs;

fn main() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run());
    // Tokio's standard-input reader can remain blocked until the parent
    // consumes our final receipt and closes the pipe.
    runtime.shutdown_background();
    result
}

async fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let revision = args
        .next()
        .and_then(|arg| arg.into_string().ok())
        .ok_or_else(invalid_frame)?;
    #[cfg(target_os = "macos")]
    let (platform, bridge) = {
        let helper = PathBuf::from(args.next().ok_or_else(invalid_frame)?);
        if !helper.is_absolute() {
            return Err(invalid_frame());
        }
        let platform = aleph_desktop_macos::MacOSPlatform::with_owned_helper(helper);
        let bridge = platform.bridge();
        (platform, bridge)
    };
    #[cfg(target_os = "linux")]
    let platform = aleph_desktop_linux::LinuxPlatform::new();
    #[cfg(target_os = "windows")]
    let platform = aleph_desktop_windows::WindowsPlatform::new();
    if args.next().is_some() {
        return Err(invalid_frame());
    }

    let platform: Arc<dyn DesktopPlatform> = Arc::new(platform);
    let held = Arc::new(HeldInputs::default());
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
    let (tx, mut rx) = mpsc::channel(4);
    let reader = tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        while let Ok(frame) = read_frame(&mut stdin).await {
            if tx.send(frame).await.is_err() {
                break;
            }
        }
    });

    let outcome = serve(&mut rx, &stdout, &platform, &held, &revision).await;
    reader.abort();
    if let Some(listener) = platform.escape_listener() {
        listener.stop();
    }
    let release = held.release(platform.as_ref(), None).await;
    #[cfg(target_os = "macos")]
    let release = release.and(bridge.close_owned().await);
    if matches!(outcome, Ok(true)) {
        send(
            &stdout,
            ProviderFrame::Retired {
                release_error: release.err().map(|error| error.to_string()),
            },
        )
        .await?;
    }
    outcome.map(|_| ())
}

async fn serve(
    rx: &mut mpsc::Receiver<ProviderFrame>,
    stdout: &Arc<Mutex<Stdout>>,
    platform: &Arc<dyn DesktopPlatform>,
    held: &Arc<HeldInputs>,
    revision: &str,
) -> io::Result<bool> {
    let Some(ProviderFrame::Hello { identity }) = rx.recv().await else {
        return Err(invalid_frame());
    };
    if identity.protocol != COMPUTER_USE_PROVIDER_PROTOCOL
        || identity.revision != revision
        || identity.generation == 0
    {
        return Err(invalid_frame());
    }
    let escape_monitor = platform
        .escape_listener()
        .is_some_and(|listener| listener.start().is_ok());
    let capabilities = ProviderCapabilities {
        screen: platform.screen().is_some(),
        system: platform.system().is_some(),
        accessibility: platform.ax().is_some(),
        permissions: platform.permission().is_some(),
        targeted_input: platform
            .screen()
            .is_some_and(|screen| screen.supports_targeted_input()),
        escape_monitor,
    };
    send(
        stdout,
        ProviderFrame::Ready {
            identity: identity.clone(),
            capabilities,
        },
    )
    .await?;
    let sequence = Arc::new(AtomicU64::new(0));
    let (stop_escape, mut stopping) = oneshot::channel::<()>();
    let escape = escape_monitor.then(|| {
        let platform = Arc::clone(platform);
        let held = Arc::clone(held);
        let stdout = Arc::clone(stdout);
        let sequence = Arc::clone(&sequence);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(25));
            let Some(listener) = platform.escape_listener() else {
                return;
            };
            loop {
                tokio::select! {
                    _ = &mut stopping => break,
                    _ = interval.tick() => {}
                }
                if listener.is_aborted() {
                    let current = sequence.fetch_add(1, Ordering::SeqCst) + 1;
                    listener.reset();
                    let reported = send(&stdout, ProviderFrame::Escape { sequence: current }).await;
                    if let Err(error) = held.release(platform.as_ref(), None).await {
                        eprintln!(
                            "Computer Use could not release all held inputs after Escape: {error}"
                        );
                    }
                    if reported.is_err() {
                        break;
                    }
                }
            }
        })
    });
    let outcome = serve_requests(rx, stdout, platform, held, identity.generation, &sequence).await;
    let _ = stop_escape.send(());
    if let Some(escape) = escape {
        let _ = escape.await;
    }
    outcome
}

async fn serve_requests(
    rx: &mut mpsc::Receiver<ProviderFrame>,
    stdout: &Arc<Mutex<Stdout>>,
    platform: &Arc<dyn DesktopPlatform>,
    held: &Arc<HeldInputs>,
    generation: u64,
    sequence: &Arc<AtomicU64>,
) -> io::Result<bool> {
    let mut previous = 0;
    loop {
        let request = match rx.recv().await {
            Some(ProviderFrame::Request { request })
                if request.generation == generation && request.call_id > previous =>
            {
                request
            }
            Some(ProviderFrame::Shutdown) => return Ok(true),
            None => return Ok(false),
            _ => return Err(invalid_frame()),
        };
        let ProviderRequest {
            call_id,
            session,
            operation,
            ..
        } = *request;
        previous = call_id;
        let (commit, permission) = oneshot::channel();
        let (preflight, mut request_nonce) = oneshot::channel();
        let child_platform = Arc::clone(platform);
        let child_held = Arc::clone(held);
        let sequence = Arc::clone(sequence);
        let accepted_sequence = sequence.load(Ordering::SeqCst);
        let mut operation = tokio::spawn(async move {
            let submission_platform = Arc::clone(&child_platform);
            operations::run(
                &child_platform,
                &child_held,
                session,
                operation,
                move || async move {
                    if preflight.send(()).is_err() || permission.await != Ok(true) {
                        return false;
                    }
                    // The local monitor still gets a final check after Core grants
                    // submission and before the native adapter accepts the call.
                    sequence.load(Ordering::SeqCst) == accepted_sequence
                        && !submission_platform
                            .escape_listener()
                            .is_some_and(|listener| listener.is_aborted())
                },
            )
            .await
        });
        let mut commit = Some(commit);
        let mut asked = false;
        let mut ending = None;
        let response = loop {
            tokio::select! {
                result = &mut operation => break result.unwrap_or_else(|error| {
                    Err(DesktopError::BridgeFailed(format!("native operation task failed: {error}")))
                }),
                signal = &mut request_nonce, if !asked && ending.is_none() => {
                    asked = true;
                    if signal.is_ok() && send(stdout, ProviderFrame::Preflight { call_id }).await.is_err() {
                        commit.take();
                        ending = Some(Ok(false));
                    }
                }
                frame = rx.recv(), if ending.is_none() => match frame {
                    Some(ProviderFrame::Commit { call_id: committed, permit }) if asked && committed == call_id && commit.is_some() => {
                        if let Some(sender) = commit.take() { let _ = sender.send(permit); }
                    }
                    frame => {
                        commit.take();
                        ending = Some(match frame {
                            None => Ok(false),
                            Some(ProviderFrame::Shutdown) => Ok(true),
                            _ => Err(invalid_frame()),
                        });
                    }
                }
            }
        };
        if let Some(ending) = ending {
            return ending;
        }
        write_response(&mut *stdout.lock().await, call_id, &response).await?;
    }
}

async fn send(stdout: &Mutex<impl AsyncWrite + Unpin>, frame: ProviderFrame) -> io::Result<()> {
    write_frame(&mut *stdout.lock().await, &frame).await
}

fn invalid_frame() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Computer Use supervisor message",
    )
}
