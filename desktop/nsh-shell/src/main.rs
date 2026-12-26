#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> std::process::ExitCode {
    // GTK 4.18 + Lavapipe can block the UI thread when NSH downloads a
    // backdrop. Selecting GSK's GL renderer alone does not prevent this.
    #[cfg(all(target_os = "linux", feature = "tsx-panel"))]
    if std::env::var_os("GDK_DISABLE").is_none() && std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: first step in the binary, before GTK or any worker starts.
        unsafe { std::env::set_var("GDK_DISABLE", "vulkan") };
    }
    aleph_nsh_shell::run_command_line()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn main() -> std::process::ExitCode {
    eprintln!("The NSH host is unsupported on this target");
    std::process::ExitCode::FAILURE
}
