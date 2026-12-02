use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{guardian_linux::ROLE as GUARDIAN_ROLE, OwnerIdentity};
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const POLL: Duration = Duration::from_millis(30);

#[derive(Clone)]
pub(super) struct Evidence {
    path: PathBuf,
    record: Record,
    owner: OwnerIdentity,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    token: String,
    uid: u32,
    boot_id: String,
    supervisor_pid: u32,
    supervisor_birth: u64,
}

pub(super) struct StateLock {
    dir: PathBuf,
    _file: File,
    owner: OwnerIdentity,
}

impl StateLock {
    pub(super) fn acquire(dir: &Path, owner: OwnerIdentity) -> io::Result<Self> {
        prepare_dir(dir, owner)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(dir.join("owner.lock"))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.uid() != effective_uid() || metadata.mode() & 0o077 != 0
        {
            return Err(io::Error::other(format!(
                "untrusted {} process ownership lock",
                owner.name
            )));
        }
        // flock serializes recovery and holds ownership until worker cleanup settles.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            dir: dir.to_owned(),
            _file: file,
            owner,
        })
    }

    pub(super) fn recover(&self, deadline: Instant) -> io::Result<()> {
        recover(&self.dir, self.owner, deadline)
    }
}

impl Evidence {
    pub(super) fn create(lock: &StateLock) -> io::Result<Self> {
        let dir = &lock.dir;
        let supervisor_pid = std::process::id();
        let record = Record {
            token: hex::encode(rand::random::<[u8; 32]>()),
            uid: effective_uid(),
            boot_id: fs::read_to_string(BOOT_ID)?,
            supervisor_pid,
            supervisor_birth: process_identity(supervisor_pid)?.birth,
        };
        let path = dir.join(format!("{}.json", record.token));
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &record)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&path)?;
        File::open(dir)?.sync_all()?;
        Ok(Self {
            path,
            record,
            owner: lock.owner,
        })
    }

    pub(super) fn token(&self) -> &str {
        &self.record.token
    }

    pub(super) fn record_unconfirmed(&self) -> io::Result<()> {
        let marker = OpenOptions::new()
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.path.with_extension("unconfirmed"))?;
        marker.sync_all()?;
        File::open(self.path.parent().expect("evidence has a parent"))?.sync_all()
    }

    pub(super) fn settle(&self, deadline: Instant) -> io::Result<()> {
        let entry = format!("{}={}", self.owner.token_env, self.record.token);
        let mut empty_scan = false;
        loop {
            if Instant::now() >= deadline {
                return Err(io::Error::other(format!(
                    "{} process ownership cleanup is unconfirmed",
                    self.owner.name
                )));
            }
            let mut found = false;
            for process in fs::read_dir("/proc")? {
                let process = process?;
                let name = process.file_name();
                let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
                    continue;
                };
                if let Some(identity) = matches_owner(
                    pid,
                    self.record.uid,
                    entry.as_bytes(),
                    self.owner.uses_guardians,
                )? {
                    found = true;
                    if identity.guardian {
                        continue;
                    }
                    // The pidfd binds the signal to a single process even if its PID is reused.
                    if let Some(fd) = pidfd(pid)? {
                        if matches_owner(
                            pid,
                            self.record.uid,
                            entry.as_bytes(),
                            self.owner.uses_guardians,
                        )? == Some(identity)
                        {
                            terminate(fd)?;
                        }
                    }
                }
            }
            if !found && empty_scan {
                if self.owner.uses_guardians
                    && (self.path.with_extension("unconfirmed").try_exists()?
                        || !self.pending_guardians()?.is_empty())
                {
                    return Err(io::Error::other("MCP guardian cleanup is unconfirmed"));
                }
                return self.remove();
            }
            empty_scan = !found;
            std::thread::sleep(POLL);
        }
    }

    fn pending_guardians(&self) -> io::Result<Vec<PathBuf>> {
        let parent = self.path.parent().expect("evidence has a parent");
        let prefix = format!("{}.", self.record.token);
        let mut pending = Vec::new();
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let pid = name.to_str().and_then(|name| {
                name.strip_prefix(&prefix)?
                    .strip_suffix(".guardian")?
                    .parse::<u32>()
                    .ok()
            });
            if pid.is_some_and(|pid| pid != 0) {
                pending.push(entry.path());
            }
        }
        Ok(pending)
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        if self.owner.uses_guardians {
            // Same-boot recovery never reaches removal with outstanding markers.
            // After a different boot every process from this generation is gone.
            for marker in self.pending_guardians()? {
                fs::remove_file(marker)?;
            }
            match fs::remove_file(self.path.with_extension("unconfirmed")) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        match fs::remove_file(&self.path) {
            Ok(()) => File::open(self.path.parent().expect("evidence has a parent"))?.sync_all(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn recover(dir: &Path, owner: OwnerIdentity, deadline: Instant) -> io::Result<()> {
    let boot_id = fs::read_to_string(BOOT_ID)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file()
            || metadata.uid() != effective_uid()
            || metadata.mode() & 0o077 != 0
            || metadata.len() > 4096
        {
            return Err(io::Error::other(format!(
                "untrusted {} process ownership evidence",
                owner.name
            )));
        }
        let record: Record = serde_json::from_reader(File::open(&path)?)?;
        let token_is_valid =
            record.token.len() == 64 && record.token.bytes().all(|byte| byte.is_ascii_hexdigit());
        if record.uid != effective_uid()
            || !token_is_valid
            || path.file_stem().and_then(|stem| stem.to_str()) != Some(record.token.as_str())
        {
            return Err(io::Error::other(format!(
                "invalid {} process ownership evidence",
                owner.name
            )));
        }
        let evidence = Evidence {
            path,
            record,
            owner,
        };
        if evidence.record.boot_id != boot_id {
            evidence.remove()?;
            continue;
        }
        match process_identity(evidence.record.supervisor_pid) {
            Ok(identity)
                if identity.birth == evidence.record.supervisor_birth && identity.state != b'Z' =>
            {
                return Err(io::Error::other(format!(
                    "{} process owner is still running",
                    owner.name
                )));
            }
            Ok(_) => {}
            Err(error) if process_vanished(&error) => {}
            Err(error) => return Err(error),
        }
        evidence.settle(deadline)?;
    }
    Ok(())
}

fn prepare_dir(dir: &Path, owner: OwnerIdentity) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if metadata.is_dir() && metadata.uid() == effective_uid() && metadata.mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} process ownership directory must be private",
        owner.name
    )))
}

fn effective_uid() -> u32 {
    // The effective uid is a property of this process and takes no arguments.
    unsafe { libc::geteuid() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    state: u8,
    birth: u64,
}

fn process_identity(pid: u32) -> io::Result<Identity> {
    let stat = fs::read(format!("/proc/{pid}/stat"))?;
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid_stat)?;
    let mut fields = stat[end + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let state = fields
        .next()
        .and_then(|field| field.first())
        .copied()
        .ok_or_else(invalid_stat)?;
    let birth = fields
        .nth(18)
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(invalid_stat)?;
    Ok(Identity { state, birth })
}

fn invalid_stat() -> io::Error {
    io::Error::other("invalid /proc process identity")
}

#[derive(PartialEq, Eq)]
struct OwnedProcess {
    birth: u64,
    guardian: bool,
}

fn matches_owner(
    pid: u32,
    uid: u32,
    entry: &[u8],
    uses_guardians: bool,
) -> io::Result<Option<OwnedProcess>> {
    let owner = match fs::metadata(format!("/proc/{pid}")) {
        Ok(metadata) => metadata.uid(),
        Err(error) if process_vanished(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    if owner != uid {
        return Ok(None);
    }
    let identity = match process_identity(pid) {
        Ok(identity) if identity.state != b'Z' => identity,
        Ok(_) => return Ok(None),
        Err(error) if process_vanished(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    match fs::read(format!("/proc/{pid}/environ")) {
        Ok(env) if env.split(|byte| *byte == 0).any(|value| value == entry) => {
            Ok(Some(OwnedProcess {
                birth: identity.birth,
                guardian: uses_guardians
                    && env
                        .split(|byte| *byte == 0)
                        .any(|value| value == GUARDIAN_ROLE),
            }))
        }
        Ok(_) => Ok(None),
        Err(error)
            if process_vanished(&error) || error.kind() == io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn pidfd(pid: u32) -> io::Result<Option<OwnedFd>> {
    // pidfd_open returns an owned file descriptor on success.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw >= 0 {
        return Ok(Some(unsafe { OwnedFd::from_raw_fd(raw as i32) }));
    }
    let error = io::Error::last_os_error();
    if process_vanished(&error) {
        return Ok(None);
    }
    Err(error)
}

fn terminate(fd: OwnedFd) -> io::Result<()> {
    // The identity and token were read again after the pidfd was obtained.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if process_vanished(&error) {
        return Ok(());
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_live_processes_do_not_settle_an_outstanding_guardian() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("mcp-owner");
        let owner = super::super::owner("MCP", "ALEPH_MCP_TEST_EVIDENCE", true);
        let lock = StateLock::acquire(&state, owner).unwrap();
        let evidence = Evidence::create(&lock).unwrap();
        let marker = state.join(format!("{}.23.guardian", evidence.token()));
        File::create(&marker).unwrap();
        let deadline = || Instant::now() + Duration::from_secs(3);

        let error = evidence.settle(deadline()).unwrap_err();
        assert!(error
            .to_string()
            .contains("guardian cleanup is unconfirmed"));
        assert!(evidence.path.is_file());
        assert!(marker.is_file());

        fs::remove_file(marker).unwrap();
        evidence.settle(deadline()).unwrap();
        assert!(!evidence.path.exists());
    }
}

fn process_vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}
