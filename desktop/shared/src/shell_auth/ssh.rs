//! A released, single-target connection check. Discovery and preflight are offline.
use super::{protected_use::Protection, NativeTarget};
#[cfg(any(windows, test))]
use super::{NativeProof, NativeRequest, Observation};

pub(super) fn valid(host: &str, account: &str) -> bool {
    host.len() <= 128
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && !account.is_empty()
        && account.len() <= 128
        && account.as_bytes()[0].is_ascii_alphanumeric()
        && account
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

pub struct VerifiedConnection {
    target: NativeTarget,
    protection: Protection,
}
impl VerifiedConnection {
    pub(super) fn current(&self) -> bool {
        self.protection.current()
    }
    pub(super) fn matches(&self, target: &NativeTarget) -> bool {
        &self.target == target && self.current()
    }
}

#[cfg(any(windows, test))]
struct SshObservation {
    target: NativeTarget,
    protection: Protection,
    authenticated: bool,
}

#[cfg(any(windows, test))]
fn verify_connection(target: &NativeTarget, observation: &SshObservation) -> Observation {
    if !matches!(target.operation, NativeRequest::SshConnect { .. })
        || !target.valid()
        || target != &observation.target
        || !observation.authenticated
        || !observation.protection.current()
    {
        return Observation::Unknown;
    }
    Observation::Present(NativeProof::Connected(VerifiedConnection {
        target: target.clone(),
        protection: observation.protection.clone(),
    }))
}

#[cfg(any(windows, test))]
const OPTIONS: &[&str] = &[
    "BatchMode=yes",
    "LogLevel=VERBOSE",
    "StrictHostKeyChecking=yes",
    "GlobalKnownHostsFile=none",
    "UpdateHostKeys=no",
    "VerifyHostKeyDNS=no",
    "HostKeyAlgorithms=ssh-ed25519",
    "PreferredAuthentications=publickey",
    "PasswordAuthentication=no",
    "KbdInteractiveAuthentication=no",
    "IdentityFile=none",
    "ForwardAgent=no",
    "ForwardX11=no",
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "ProxyCommand=none",
    "ControlMaster=no",
    "ControlPath=none",
    "ConnectTimeout=15",
];

#[cfg(any(windows, test))]
fn trusted_record(record: &[u8], host: &str) -> bool {
    let Ok(text) = std::str::from_utf8(record) else {
        return false;
    };
    let Some(key) = text
        .trim_end()
        .strip_prefix(&format!("{host} ssh-ed25519 "))
    else {
        return false;
    };
    key.len() == 68
        && key.starts_with("AAAAC3NzaC1lZDI1NTE5AAAAI")
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/".contains(&c))
}

#[cfg(any(windows, test))]
fn authenticated(log: &[u8], host: &str) -> bool {
    // Only OpenSSH's private -E log is eligible. Banners and stderr are discarded.
    let Ok(text) = std::str::from_utf8(log) else {
        return false;
    };
    text.split_terminator('\n').any(|line| {
        let Some(address) = line
            .trim_end_matches('\r')
            .strip_prefix(&format!("Authenticated to {host} (["))
            .and_then(|v| v.strip_suffix("]:22) using \"publickey\"."))
        else {
            return false;
        };
        address.parse::<std::net::IpAddr>().is_ok()
    }) && log.ends_with(b"\n")
}

#[cfg(windows)]
pub(super) use windows::{Registration, Service};
#[cfg(windows)]
mod windows {
    use super::*;
    use crate::{
        platform::ShellConsentIsolation,
        shell_auth::{
            identity::{
                release::{hash_reader, read_protected},
                IdentityError, VerifiedLocalPeer,
            },
            native::{
                NativeAction, NativeAttempt, NativeLauncher, NativeProbe, NativeService,
                NativeWorker, ProtectedUse,
            },
            NativeStatus, OperatorSession, ReleasedProtectedOperation, TargetLabel,
        },
    };
    use std::{
        fs::File,
        io::Read,
        os::windows::{fs::OpenOptionsExt, process::CommandExt},
        path::PathBuf,
        process::{Child, Command, Stdio},
        sync::Arc,
        time::Duration,
    };
    use tokio_util::sync::CancellationToken;
    const CLIENT: &str = r"C:\Windows\System32\OpenSSH\ssh.exe";
    const UNAVAILABLE: IdentityError = IdentityError::PlatformUnavailable;
    #[derive(Clone)]
    pub(in crate::shell_auth) struct Registration {
        pub(in crate::shell_auth) operation: NativeRequest,
        archive: [u8; 32],
        records: PathBuf,
    }
    impl Registration {
        pub(in crate::shell_auth) fn discover(archive: [u8; 32]) -> Option<Self> {
            let host = option_env!("ALEPH_SSH_HOST")?;
            let account = option_env!("ALEPH_SSH_ACCOUNT")?;
            let records = std::env::current_exe()
                .ok()?
                .with_file_name("ssh_known_hosts");
            if !valid(host, account) || records.to_str()?.contains(['%', '$', '"']) {
                return None;
            }
            let reg = Self {
                archive,
                records,
                operation: NativeRequest::SshConnect {
                    host: TargetLabel::new(host)?,
                    account: TargetLabel::new(account)?,
                },
            };
            reg.check()?;
            Some(reg)
        }
        fn check(&self) -> Option<File> {
            let NativeRequest::SshConnect { host, .. } = &self.operation else {
                return None;
            };
            let record = read_protected(&self.records, 512).ok()?;
            if !trusted_record(&record, host.as_str())
                || std::str::from_utf8(&record).ok()?.trim_end()
                    != option_env!("ALEPH_SSH_KNOWN_HOST")?
            {
                return None;
            }
            let client = File::options().read(true).share_mode(1).open(CLIENT).ok()?;
            let digest = hash_reader(&client)
                .ok()?
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            (digest == option_env!("ALEPH_SSH_CLIENT_SHA256")?).then_some(client)
        }
    }
    #[derive(Clone)]
    struct Action {
        registration: Registration,
        peer: Arc<VerifiedLocalPeer>,
        operator: OperatorSession,
        retired: CancellationToken,
    }
    impl NativeLauncher for Registration {
        fn connect(
            &self,
            service: NativeService,
            peer: Arc<VerifiedLocalPeer>,
            operator: &OperatorSession,
            _: &str,
            retired: CancellationToken,
        ) -> Result<Arc<dyn NativeAction>, IdentityError> {
            if service != NativeService::SshAgent
                || peer.archive_fingerprint() != self.archive
                || peer.session() != operator.session()
                || self.check().is_none()
            {
                return Err(UNAVAILABLE);
            }
            Ok(Arc::new(Action {
                registration: self.clone(),
                peer,
                operator: operator.clone(),
                retired,
            }))
        }
    }
    impl NativeAction for Action {
        fn resolve(&self) -> Result<NativeRequest, IdentityError> {
            self.peer.revalidate()?;
            if self.retired.is_cancelled() {
                return Err(UNAVAILABLE);
            }
            Ok(self.registration.operation.clone())
        }
        fn try_with_operator(
            &self,
            operator: &OperatorSession,
            operation: &NativeRequest,
            release: &mut dyn FnMut() -> bool,
        ) -> bool {
            operator == &self.operator && self.resolve().as_ref() == Ok(operation) && release()
        }
        fn observe(&self, target: &NativeTarget) -> NativeProbe<'_> {
            if self.resolve().as_ref() == Ok(&target.operation)
                && self.registration.check().is_some()
            {
                NativeProbe::Absent
            } else {
                NativeProbe::Unavailable
            }
        }
        fn begin(
            &self,
            attempt: &NativeAttempt,
            isolation: ShellConsentIsolation,
        ) -> Result<NativeWorker, NativeStatus> {
            if attempt.operator != self.operator
                || self.resolve().as_ref() != Ok(&attempt.target.operation)
            {
                return Err(NativeStatus::Unavailable);
            }
            let service = Service {
                action: self.clone(),
                _isolation: isolation,
            };
            Ok(NativeWorker::Protected(Box::new(move || {
                Ok(ProtectedUse::Ssh(service))
            })))
        }
    }
    pub struct Service {
        action: Action,
        _isolation: ShellConsentIsolation,
    }
    pub(super) struct Session(pub(super) Child);
    impl Session {
        pub(super) fn finish_observation(
            self,
            current: impl Fn() -> bool,
            log: &std::path::Path,
            host: &str,
        ) -> Option<bool> {
            self.finish(&current)?;
            let mut bytes = Vec::new();
            File::open(log)
                .ok()?
                .take(65536)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() >= 65536 || !current() {
                return None;
            }
            Some(authenticated(&bytes, host))
        }

        // Windows OpenSSH holds the -E file exclusively until process exit.
        fn finish(mut self, current: impl Fn() -> bool) -> Option<()> {
            let end = std::time::Instant::now() + Duration::from_secs(15);
            loop {
                if !current() {
                    return None;
                }
                if self.0.try_wait().ok()?.is_some() {
                    break;
                }
                if std::time::Instant::now() >= end {
                    self.0.kill().ok()?;
                    self.0.wait().ok()?;
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            current().then_some(())
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn client_command(records: &std::path::Path, log: &std::path::Path) -> Option<Command> {
        let mut command = Command::new(CLIENT);
        command
            .env_clear()
            .env("SystemRoot", r"C:\Windows")
            .env("PROGRAMDATA", r"C:\ProgramData")
            .current_dir(r"C:\Windows\System32\OpenSSH")
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["-F", "none", "-N", "-T", "-n", "-E"])
            .arg(log);
        for option in OPTIONS {
            command.args(["-o", option]);
        }
        command.arg("-o").arg(format!(
            "UserKnownHostsFile=\"{}\"",
            records.to_str()?.replace('\\', "/")
        ));

        Some(command)
    }
    #[cfg(test)]
    #[test]
    fn guided_ssh_loopback_cancel_reaps_client() {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
            time::Instant,
        };
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let records = tempfile::NamedTempFile::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("client.log");
        let mut command = client_command(records.path(), &log).unwrap();
        command.args([
            "-o",
            "IdentityAgent=none",
            "-p",
            &port,
            "-l",
            "fixture",
            "--",
            "127.0.0.1",
        ]);
        let mut session = Session(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            if let Ok((socket, _)) = listener.accept() {
                break socket;
            }
            assert!(
                session.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "isolated client failed to connect"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut version = String::new();
        reader.read_line(&mut version).unwrap();
        assert!(version.starts_with("SSH-2.0-OpenSSH"));
        assert!(session.finish(|| false).is_none());
        let mut byte = [0];
        match reader.read(&mut byte) {
            Ok(0) => (),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => (),
            result => panic!("client did not release the connection: {result:?}"),
        }
        assert!(!authenticated(&std::fs::read(&log).unwrap(), "127.0.0.1"));
    }
    impl Service {
        pub(in crate::shell_auth) fn commit(
            self,
            released: ReleasedProtectedOperation,
            attempt: &NativeAttempt,
        ) -> Option<NativeProof> {
            let reg = &self.action.registration;
            let NativeRequest::SshConnect { host, account } = &reg.operation else {
                return None;
            };
            let current = || {
                attempt.current()
                    && self.action.resolve().as_ref() == Ok(&released.target.operation)
                    && released.protection.current()
            };
            if !current()
                || released.operator != self.action.operator
                || released.target != attempt.target
            {
                return None;
            }
            let _client = reg.check()?;
            let dir = tempfile::tempdir().ok()?;
            let log = dir.path().join("client.log");
            let mut command = client_command(&reg.records, &log)?;
            command.args(["-p", "22", "-l", account.as_str(), "--", host.as_str()]);
            let mut session = None;
            if !released.under_live_authority(
                |effect| current() && effect(),
                || {
                    session = command.spawn().ok().map(Session);
                    session.is_some()
                },
            ) {
                return None;
            }
            let authenticated = session?.finish_observation(current, &log, host.as_str())?;
            let observation = SshObservation {
                target: released.target.clone(),
                protection: released.protection.clone(),
                authenticated,
            };
            match verify_connection(&attempt.target, &observation) {
                Observation::Present(proof) => Some(proof),
                _ => None,
            }
        }
    }
}
#[cfg(test)]
mod tests;
