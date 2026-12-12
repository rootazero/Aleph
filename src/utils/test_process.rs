use std::time::Duration;

/// Re-run the current libtest case before it installs a process-wide fixture.
/// The parent returns after checking the isolated child's result.
pub(crate) async fn in_fresh_test_process() -> bool {
    const CHILD_TEST: &str = "ALEPH_LIBTEST_CHILD";
    let thread = std::thread::current();
    let test = thread.name().expect("libtest test thread");
    if std::env::var(CHILD_TEST).ok().as_deref() == Some(test) {
        return true;
    }

    let home = tempfile::tempdir().expect("isolated test HOME");
    let aleph_home = home.path().join("aleph");
    std::fs::create_dir(&aleph_home).expect("isolated ALEPH_HOME");
    let mut child =
        tokio::process::Command::new(std::env::current_exe().expect("libtest executable"));
    child
        .args(["--exact", test, "--test-threads=1"])
        .env(CHILD_TEST, test)
        .env("ALEPH_HOME", aleph_home)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(60), child.output())
        .await
        .unwrap_or_else(|_| panic!("isolated test timed out: {test}"))
        .expect("run isolated libtest");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|row| row == format!("test {test} ... ok"))
            && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
        "isolated test {test} did not pass exactly once: {}\n{stdout}\n{stderr}",
        output.status
    );
    false
}
