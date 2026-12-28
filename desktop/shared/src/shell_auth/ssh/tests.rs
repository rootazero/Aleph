use super::super::{NativeStatus, TargetLabel};
use super::*;

#[test]
fn guided_ssh_fixed_target() {
    let target = NativeTarget {
        binding: super::super::HostBinding::new("fixture", "operator").unwrap(),
        operation: NativeRequest::SshConnect {
            host: TargetLabel::new("127.0.0.1").unwrap(),
            account: TargetLabel::new("fixture").unwrap(),
        },
    };
    let mut observation = SshObservation {
        target: target.clone(),
        protection: Protection {
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            cancelled: Default::default(),
            retired: Default::default(),
            #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
            console: None,
        },
        authenticated: false,
    };
    let unknown_host = target
        .preflight(verify_connection(&target, &observation))
        .break_value()
        .unwrap();
    assert_ne!(unknown_host, NativeStatus::Verified);
    observation.authenticated = true;
    assert!(
        matches!(verify_connection(&target, &observation), Observation::Present(ref proof) if target.verifies(proof))
    );
    if let NativeRequest::SshConnect { account, .. } = &mut observation.target.operation {
        *account = TargetLabel::new("different").unwrap();
    }
    assert!(matches!(
        verify_connection(&target, &observation),
        Observation::Unknown
    ));
    observation.target = target.clone();
    observation.protection.cancelled.cancel();
    assert!(matches!(
        verify_connection(&target, &observation),
        Observation::Unknown
    ));
    let forwarded_agents = OPTIONS
        .iter()
        .filter(|v| v.eq_ignore_ascii_case("ForwardAgent=yes"))
        .count();
    assert_eq!(forwarded_agents, 0);
    assert!(OPTIONS.contains(&"ForwardAgent=no"));
}

#[test]
fn guided_ssh_requires_one_exact_trusted_record() {
    let host = "127.0.0.1";
    let record = format!(
        "{host} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}",
        "A".repeat(43)
    );
    assert!(trusted_record(record.as_bytes(), host));
    assert!(!trusted_record(b"", host));
    assert!(!trusted_record(record.as_bytes(), "localhost"));
    assert!(!trusted_record(
        format!("{record}\n{record}").as_bytes(),
        host
    ));
    for invalid in ["-V", "a@localhost", "*", "host:22", "host\n"] {
        assert!(!valid(invalid, "fixture"));
    }
}

#[test]
fn guided_ssh_only_accepts_local_publickey_confirmation() {
    let line = b"Authenticated to 127.0.0.1 ([127.0.0.1]:22) using \"publickey\".\r\n";
    assert!(authenticated(line, "127.0.0.1"));
    assert!(!authenticated(line, "localhost"));
    assert!(!authenticated(
        b"Host key verification failed.\n",
        "127.0.0.1"
    ));
    assert!(!authenticated(
        b"Authenticated to 127.0.0.1 ([127.0.0.1]:22) using \"none\".\n",
        "127.0.0.1"
    ));
    assert!(!authenticated(
        &[b"debug1: banner: ".as_slice(), line].concat(),
        "127.0.0.1"
    ));
}

#[cfg(windows)]
#[test]
fn guided_ssh_early_exit_requires_live_authority_and_authentication() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("client.log");
    let observe = |bytes: &[u8], current: bool| {
        std::fs::write(&log, bytes).unwrap();
        let mut child = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/d", "/c", "exit 0"])
            .spawn()
            .unwrap();
        assert!(child.wait().unwrap().success());
        windows::Session(child).finish_observation(|| current, &log, "127.0.0.1")
    };
    let line = b"Authenticated to 127.0.0.1 ([127.0.0.1]:22) using \"publickey\".\r\n";
    assert_eq!(observe(line, true), Some(true));
    assert_eq!(observe(line, false), None);
    assert_eq!(
        observe(b"Host key verification failed.\n", true),
        Some(false)
    );
}
