use std::process::Command;

pub(super) fn command(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    // Single-threaded libtest otherwise prints a test name on the first marker line.
    command.args(["--ignored", "--exact", name, "--nocapture", "--quiet"]);
    command
}

#[test]
#[ignore = "subprocess for fault_marker_is_a_standalone_line"]
fn emit_marker() {
    println!("INVALIDATION commit");
}

#[test]
fn fault_marker_is_a_standalone_line() {
    for threads in ["1", "2"] {
        let output = command("fault_worker::emit_marker")
            .env("RUST_TEST_THREADS", threads)
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success() && stdout.lines().any(|line| line == "INVALIDATION commit"),
            "RUST_TEST_THREADS={threads}: {stdout:?}",
        );
    }
}
