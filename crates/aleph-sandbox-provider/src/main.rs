mod sandbox;
mod session;

fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("sandbox-init") => sandbox::sandbox_init::run_init(args.collect()),
        Some("sandbox-init-windows") => sandbox::windows_init::run_init(args.collect()),
        Some("serve") => match serve(args.collect()) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("sandbox provider: {error}");
                std::process::ExitCode::FAILURE
            }
        },
        _ => std::process::ExitCode::FAILURE,
    }
}

fn serve(args: Vec<String>) -> std::io::Result<()> {
    let trace_started = (cfg!(windows)
        && std::env::var_os("ALEPH_SANDBOX_PROVIDER_STARTUP_TRACE").as_deref()
            == Some(std::ffi::OsStr::new("1")))
    .then(std::time::Instant::now);
    let startup = |phase: &str| {
        if let Some(started) = trace_started {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "provider IPC startup pid={} elapsed={:?} {phase}",
                std::process::id(),
                started.elapsed()
            );
        }
    };
    startup("entered serve");
    let invalid = || std::io::Error::other("invalid sandbox provider arguments");
    let generation = args
        .first()
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let descriptors = {
        let fd = args
            .get(1)
            .ok_or_else(invalid)?
            .parse::<i32>()
            .map_err(|_| invalid())?;
        if args.len() != 2 || fd < 3 {
            return Err(invalid());
        }
        // SAFETY: serve mode is launched with a uniquely inherited endpoint.
        std::sync::Arc::new(unsafe {
            aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket::from_inherited(fd)?
        })
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    if args.len() != 1 {
        return Err(invalid());
    }
    startup("arguments validated");
    #[cfg(windows)]
    {
        seal_protocol_handles()?;
        startup("protocol handles sealed");
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .init();
    startup("tracing initialized");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    startup("runtime initialized");
    let result = runtime.block_on(session::serve(
        generation,
        tokio::io::stdin(),
        tokio::io::stdout(),
        startup,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        descriptors,
    ));
    // Tokio stdin uses a blocking system read. An internal session failure
    // must still exit when the parent holds its pipe open.
    runtime.shutdown_timeout(std::time::Duration::from_millis(200));
    result
}

#[cfg(windows)]
fn seal_protocol_handles() -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the provider owns the private standard handles in serve mode.
        // Native children receive their own pipes explicitly.
        if unsafe { SetHandleInformation(GetStdHandle(stream), HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use std::process::{Command, Stdio};

    #[test]
    fn provider_stderr_is_private_with_redirected_child_stderr() {
        const FIXTURE: &str = "ALEPH_TEST_PROVIDER_PRIVATE_STDERR";
        if std::env::var_os(FIXTURE).is_some() {
            use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
            use windows_sys::Win32::System::Console::{
                GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
            };

            let flags = |stream| {
                let mut flags = 0;
                // SAFETY: the fixture owns redirected standard handles and flags is writable.
                assert_ne!(
                    unsafe { GetHandleInformation(GetStdHandle(stream), &mut flags) },
                    0
                );
                flags
            };
            assert_ne!(flags(STD_ERROR_HANDLE) & HANDLE_FLAG_INHERIT, 0);
            super::seal_protocol_handles().unwrap();
            for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                assert_eq!(flags(stream) & HANDLE_FLAG_INHERIT, 0);
            }
            let child = Command::new(std::env::var_os("COMSPEC").unwrap())
                .args(["/D", "/C", "echo explicit-child-stderr 1>&2"])
                .output()
                .unwrap();
            assert!(child.status.success());
            assert!(String::from_utf8_lossy(&child.stderr).contains("explicit-child-stderr"));
            eprintln!("provider-private-stderr");
            return;
        }

        let fixture = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::provider_stderr_is_private_with_redirected_child_stderr",
                "--nocapture",
            ])
            .env(FIXTURE, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(
            fixture.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&fixture.stdout),
            String::from_utf8_lossy(&fixture.stderr)
        );
        let stderr = String::from_utf8_lossy(&fixture.stderr);
        assert!(stderr.contains("provider-private-stderr"), "{stderr}");
        assert!(!stderr.contains("explicit-child-stderr"), "{stderr}");
    }
}
