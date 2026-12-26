//! One authenticated transaction per invocation. No command or path arguments.
fn main() {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    if aleph_desktop::shell_auth::install::fixed::install_once().is_ok() {
        return;
    }
    std::process::exit(1);
}
