use std::ffi::{c_void, OsString};
use std::mem::size_of;
use std::os::windows::{
    ffi::OsStringExt,
    io::{AsRawHandle, IntoRawHandle, OwnedHandle},
};
use std::path::PathBuf;

use windows::{
    core::{PCWSTR, PWSTR},
    Wdk::Storage::FileSystem::{
        FilePipeLocalInformation, NtQueryInformationFile, FILE_PIPE_CONNECTED_STATE,
        FILE_PIPE_LOCAL_INFORMATION, FILE_PIPE_REJECT_REMOTE_CLIENTS, FILE_PIPE_SERVER_END,
    },
    Win32::{
        Foundation::{FILETIME, HANDLE, STATUS_SUCCESS, WAIT_TIMEOUT},
        Security::{
            GetLengthSid, GetTokenInformation, IsValidSid, LookupAccountNameW, SidTypeUser,
            TokenSessionId, TokenStatistics, TokenUser, PSID, SID_NAME_USE,
            TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_STATISTICS, TOKEN_USER,
        },
        System::{Pipes::*, RemoteDesktop::*, StationsAndDesktops::*, Threading::*},
    },
};

use super::{fingerprint, IdentityError, LocalEndpoint, Observation, PeerRole, VerifiedRelease};

mod keys;
#[cfg(test)]
mod peer_tests;
pub(super) mod trust;
pub(super) use keys::Key;

const ENDPOINT: IdentityError = IdentityError::EndpointUnverified;
const DESKTOP: IdentityError = IdentityError::DesktopUnavailable;

pub(super) struct Endpoint {
    pipe: OwnedHandle,
    server: bool,
    peer: Handle,
    peer_pid: u32,
}

impl Endpoint {
    pub(super) fn new(endpoint: LocalEndpoint<'_>) -> Result<Self, IdentityError> {
        let (handle, expected_peer, server) = match endpoint {
            LocalEndpoint::Server {
                pipe,
                expected_peer,
            } => (pipe, expected_peer, true),
            LocalEndpoint::Client {
                pipe,
                expected_peer,
            } => (pipe, expected_peer, false),
        };
        let pipe = handle.try_clone_to_owned().map_err(|_| ENDPOINT)?;
        let peer = expected_peer.try_clone_to_owned().map_err(|_| ENDPOINT)?;
        let peer = Handle(HANDLE(peer.into_raw_handle()));
        let peer_pid = unsafe { GetProcessId(peer.0) };
        let pipe_handle = HANDLE(pipe.as_raw_handle());
        if peer_pid == 0
            || pipe_peer(pipe_handle, server)? != peer_pid
            || unsafe { WaitForSingleObject(peer.0, 0) } != WAIT_TIMEOUT
        {
            return Err(ENDPOINT);
        }
        Ok(Self {
            pipe,
            server,
            peer,
            peer_pid,
        })
    }

    pub(super) fn observe(
        &self,
        release: &VerifiedRelease,
        local: PeerRole,
        remote: PeerRole,
    ) -> Result<Observation, IdentityError> {
        let local_pid = std::process::id();
        let local_handle = open_process(local_pid)?;
        let pipe = HANDLE(self.pipe.as_raw_handle());
        if self.peer_pid == local_pid || pipe_peer(pipe, self.server)? != self.peer_pid {
            return Err(ENDPOINT);
        }
        let account = account(&local_handle)?;
        if account != self::account(&self.peer)?
            || pipe_session(pipe, self.server)? != account.session_id
        {
            return Err(DESKTOP);
        }
        let (local_process, install_root) = process(release, local, &local_handle, local_pid)?;
        let (peer_process, remote_root) = process(release, remote, &self.peer, self.peer_pid)?;
        if install_root != remote_root {
            return Err(IdentityError::InstallUntrusted);
        }
        let session = desktop(&account)?;
        if pipe_peer(pipe, self.server)? != self.peer_pid || account != self::account(&self.peer)? {
            return Err(ENDPOINT);
        }
        let account = fingerprint("windows-account", &[&account.sid]);
        Ok(Observation {
            local_process,
            peer_process,
            install_root,
            account,
            session,
        })
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

// Kernel handles refer to process objects and can be queried from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

fn open_process(pid: u32) -> Result<Handle, IdentityError> {
    unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION
                | PROCESS_SYNCHRONIZE
                | PROCESS_ACCESS_RIGHTS(0x20000),
            false,
            pid,
        )
    }
    .map(Handle)
    .map_err(|_| ENDPOINT)
}

fn pipe_peer(handle: HANDLE, server: bool) -> Result<u32, IdentityError> {
    let mut info = FILE_PIPE_LOCAL_INFORMATION::default();
    let mut status = Default::default();
    // Local clients return ERROR_PIPE_LOCAL for the computer-name query. Check
    // the kernel's local-only creation flag on the connected instance instead.
    let result = unsafe {
        NtQueryInformationFile(
            handle,
            &mut status,
            (&raw mut info).cast(),
            size_of::<FILE_PIPE_LOCAL_INFORMATION>() as u32,
            FilePipeLocalInformation,
        )
    };
    if result != STATUS_SUCCESS
        || status.Information != size_of::<FILE_PIPE_LOCAL_INFORMATION>()
        || info.NamedPipeType & FILE_PIPE_REJECT_REMOTE_CLIENTS == 0
        || info.NamedPipeState != FILE_PIPE_CONNECTED_STATE
        || info.NamedPipeEnd != if server { FILE_PIPE_SERVER_END } else { 0 }
    {
        return Err(ENDPOINT);
    }
    let (mut local, mut remote) = (0, 0);
    unsafe {
        GetNamedPipeClientProcessId(handle, if server { &mut remote } else { &mut local })
            .map_err(|_| ENDPOINT)?;
        GetNamedPipeServerProcessId(handle, if server { &mut local } else { &mut remote })
            .map_err(|_| ENDPOINT)?;
    }
    if local != std::process::id() || remote == 0 || remote == local {
        return Err(ENDPOINT);
    }
    Ok(remote)
}

fn pipe_session(handle: HANDLE, server: bool) -> Result<u32, IdentityError> {
    let mut session = 0;
    unsafe {
        if server {
            GetNamedPipeClientSessionId(handle, &mut session)
        } else {
            GetNamedPipeServerSessionId(handle, &mut session)
        }
    }
    .map_err(|_| ENDPOINT)?;
    if session == 0 {
        Err(DESKTOP)
    } else {
        Ok(session)
    }
}

fn process(
    release: &VerifiedRelease,
    role: PeerRole,
    handle: &Handle,
    pid: u32,
) -> Result<([u8; 32], PathBuf), IdentityError> {
    let invalid = IdentityError::ImageUnverified;
    if unsafe { WaitForSingleObject(handle.0, 0) } != WAIT_TIMEOUT {
        return Err(ENDPOINT);
    }
    // A process owned or writable by the operator cannot vouch for a loaded image.
    trust::protected(handle.0, trust::Object::Process)?;
    let mut path = vec![0; 32768];
    let mut length = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )
    }
    .map_err(|_| invalid)?;
    let path = PathBuf::from(OsString::from_wide(&path[..length as usize]));
    let file = trust::trusted_image(&path)?;
    let root = release.check_member(role, &path, &file)?;
    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) }
        .map_err(|_| invalid)?;
    let created = filetime(creation);
    let info = trust::file_info(&file)?;
    if created == 0
        || created < filetime(info.ftLastWriteTime)
        || unsafe { WaitForSingleObject(handle.0, 0) } != WAIT_TIMEOUT
    {
        return Err(invalid);
    }
    Ok((
        fingerprint(
            "windows-process",
            &[
                &pid.to_be_bytes(),
                &created.to_be_bytes(),
                &info.dwVolumeSerialNumber.to_be_bytes(),
                &info.nFileIndexHigh.to_be_bytes(),
                &info.nFileIndexLow.to_be_bytes(),
            ],
        ),
        root,
    ))
}

fn filetime(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

#[derive(PartialEq, Eq)]
struct Account {
    sid: Vec<u8>,
    logon_high: i32,
    logon_low: u32,
    session_id: u32,
}

fn account(process: &Handle) -> Result<Account, IdentityError> {
    let invalid = IdentityError::AccountUnverified;
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) }.map_err(|_| invalid)?;
    let token = Handle(token);
    let user = token_info(&token, TokenUser, size_of::<TOKEN_USER>())?;
    let user_ptr = user.as_ptr();
    let sid = unsafe { (*user_ptr.cast::<TOKEN_USER>()).User.Sid };
    if !unsafe { IsValidSid(sid) }.as_bool() {
        return Err(invalid);
    }
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    if sid_len < 12 || sid_len > 68 {
        return Err(invalid);
    }
    let sid = unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), sid_len) }.to_vec();
    let stats = token_info(&token, TokenStatistics, size_of::<TOKEN_STATISTICS>())?;
    let stats = unsafe { &*stats.as_ptr().cast::<TOKEN_STATISTICS>() };
    let session = token_info(&token, TokenSessionId, size_of::<u32>())?;
    let session_id = unsafe { *session.as_ptr().cast::<u32>() };
    if session_id == 0
        || (stats.AuthenticationId.HighPart == 0 && stats.AuthenticationId.LowPart == 0)
    {
        return Err(invalid);
    }
    Ok(Account {
        sid,
        logon_high: stats.AuthenticationId.HighPart,
        logon_low: stats.AuthenticationId.LowPart,
        session_id,
    })
}

fn token_info(
    token: &Handle,
    class: TOKEN_INFORMATION_CLASS,
    minimum_length: usize,
) -> Result<Vec<usize>, IdentityError> {
    let invalid = IdentityError::AccountUnverified;
    let mut bytes = 0;
    let _ = unsafe { GetTokenInformation(token.0, class, None, 0, &mut bytes) };
    if (bytes as usize) < minimum_length || bytes > 16384 {
        return Err(invalid);
    }
    let mut buffer = vec![0; (bytes as usize).div_ceil(size_of::<usize>())];
    unsafe {
        GetTokenInformation(
            token.0,
            class,
            Some(buffer.as_mut_ptr().cast()),
            bytes,
            &mut bytes,
        )
    }
    .map_err(|_| invalid)?;
    if (bytes as usize) < minimum_length {
        return Err(invalid);
    }
    Ok(buffer)
}

fn desktop(account: &Account) -> Result<[u8; 32], IdentityError> {
    let mut pointer = std::ptr::null_mut();
    let mut count = 0;
    unsafe { WTSEnumerateSessionsW(None, 0, 1, &mut pointer, &mut count) }.map_err(|_| DESKTOP)?;
    let sessions = WtsBuffer(pointer.cast());
    if pointer.is_null() || count == 0 || count > 1024 {
        return Err(DESKTOP);
    }
    let entries = unsafe { std::slice::from_raw_parts(pointer, count as usize) };
    let mut active = entries
        .iter()
        .filter(|entry| entry.State == WTSActive && entry.SessionId != 0);
    if active.next().map(|entry| entry.SessionId) != Some(account.session_id)
        || active.next().is_some()
    {
        return Err(DESKTOP);
    }
    drop(sessions);
    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    unsafe {
        WTSQuerySessionInformationW(
            None,
            account.session_id,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    }
    .map_err(|_| DESKTOP)?;
    let _memory = WtsBuffer(buffer.0.cast());
    if buffer.is_null() || (bytes as usize) < size_of::<WTSINFOEXW>() {
        return Err(DESKTOP);
    }
    let info = unsafe { &*buffer.0.cast::<WTSINFOEXW>() };
    if info.Level != 1 {
        return Err(DESKTOP);
    }
    let details = unsafe { info.Data.WTSInfoExLevel1 };
    if details.SessionId != account.session_id || details.SessionState != WTSActive
        || details.SessionFlags != 1 // WTS_SESSIONSTATE_UNLOCK on supported Windows releases.
        || details.LogonTime <= 0
        || !session_user(&details, &account.sid)
    {
        return Err(DESKTOP);
    }
    let station = unsafe { GetProcessWindowStation() }.map_err(|_| DESKTOP)?;
    if !object_name(HANDLE(station.0), "WinSta0") {
        return Err(DESKTOP);
    }
    let input = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
        .map_err(|_| DESKTOP)?;
    let default_input = object_name(HANDLE(input.0), "Default");
    let closed = unsafe { CloseDesktop(input) }.is_ok();
    if !default_input || !closed {
        return Err(DESKTOP);
    }
    Ok(fingerprint(
        "windows-session",
        &[
            &account.sid,
            &account.session_id.to_be_bytes(),
            &account.logon_high.to_be_bytes(),
            &account.logon_low.to_be_bytes(),
            &details.LogonTime.to_be_bytes(),
        ],
    ))
}

fn session_user(session: &WTSINFOEX_LEVEL1_W, expected: &[u8]) -> bool {
    fn text(field: &[u16]) -> Option<&[u16]> {
        let length = field.iter().position(|&unit| unit == 0)?;
        (length > 0 && !field[..length].contains(&(b'\\' as u16))).then_some(&field[..length])
    }
    let (Some(domain), Some(user)) = (text(&session.DomainName), text(&session.UserName)) else {
        return false;
    };
    let name: Vec<_> = domain
        .iter()
        .copied()
        .chain([b'\\' as u16])
        .chain(user.iter().copied())
        .chain([0])
        .collect();
    let mut sid = [0usize; 9];
    let mut bytes = size_of::<[usize; 9]>() as u32;
    let mut authority = [0u16; 257];
    let mut length = authority.len() as u32;
    let mut kind = SID_NAME_USE::default();
    let result = unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            Some(PSID(sid.as_mut_ptr().cast())),
            &mut bytes,
            Some(PWSTR(authority.as_mut_ptr())),
            &mut length,
            &mut kind,
        )
    };
    result.is_ok()
        && kind == SidTypeUser
        && bytes as usize == expected.len()
        && unsafe { std::slice::from_raw_parts(sid.as_ptr().cast::<u8>(), expected.len()) }
            == expected
}

fn object_name(handle: HANDLE, expected: &str) -> bool {
    let mut name = [0u16; 64];
    let mut length = 0;
    if unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of::<[u16; 64]>() as u32,
            Some(&mut length),
        )
    }
    .is_err()
    {
        return false;
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16(&name[..end]).is_ok_and(|name| name.eq_ignore_ascii_case(expected))
}

struct WtsBuffer(*mut c_void);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WTSFreeMemory(self.0) };
        }
    }
}

pub(in crate::shell_auth) fn install_peer(
    release: &VerifiedRelease,
    handle: HANDLE,
    child: Option<u32>,
) -> Result<(), IdentityError> {
    let pid = pipe_peer(handle, child.is_some())?;
    if let Some(expected) = child {
        if pid != expected {
            return Err(ENDPOINT);
        }
    } else if process(release, PeerRole::Core, &open_process(pid)?, pid)?.1
        != trust::program_files()?
    {
        return Err(ENDPOINT);
    }
    Ok(())
}

pub(in crate::shell_auth) fn elevated() -> Result<bool, IdentityError> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|_| ENDPOINT)?;
    let flag = token_info(
        &Handle(token),
        windows::Win32::Security::TokenElevation,
        size_of::<u32>(),
    )?;
    Ok(flag[0] != 0)
}
