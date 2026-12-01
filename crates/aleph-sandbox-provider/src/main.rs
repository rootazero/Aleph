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
    let invalid = || std::io::Error::other("invalid sandbox provider arguments");
    let generation = args
        .first()
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;
    #[cfg(target_os = "linux")]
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
    #[cfg(not(target_os = "linux"))]
    if args.len() != 1 {
        return Err(invalid());
    }
    #[cfg(windows)]
    seal_protocol_handles()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(session::serve(
            generation,
            tokio::io::stdin(),
            tokio::io::stdout(),
            #[cfg(target_os = "linux")]
            descriptors,
        ))
}

#[cfg(windows)]
fn seal_protocol_handles() -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
        // SAFETY: the provider owns both standard handles in serve mode.
        // Native children receive their own pipes explicitly.
        if unsafe { SetHandleInformation(GetStdHandle(stream), HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}
