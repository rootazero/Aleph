fn main() -> std::process::ExitCode {
    #[cfg(unix)]
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--terminal-execution")) {
        use aleph_terminal_provider::process::unix::GuardianOutcome;
        return match aleph_terminal_provider::process::unix::supervise_stdio() {
            Ok(GuardianOutcome::Stopped) => std::process::ExitCode::SUCCESS,
            Ok(GuardianOutcome::ReclaimedExecutorCrash) => std::process::ExitCode::from(
                aleph_protocol::terminal_provider::UNIX_GUARDIAN_RECLAIMED_EXECUTOR_CRASH,
            ),
            Err(error) => exit(Err(error)),
        };
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return exit(Err(error)),
    };
    #[cfg(unix)]
    let result = runtime.block_on(aleph_terminal_provider::run_stdio());
    #[cfg(windows)]
    let result = runtime.block_on(aleph_terminal_provider::run(
        tokio::io::stdin(),
        tokio::io::stdout(),
    ));
    // Tokio's standard input can have a blocking read outstanding after Stop.
    // Native session and pipe work has already settled at this point.
    runtime.shutdown_background();
    exit(result)
}

fn exit(result: Result<(), impl std::fmt::Display>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("aleph-terminal-provider: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
