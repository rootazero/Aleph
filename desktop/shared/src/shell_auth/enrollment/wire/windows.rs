use super::IdentityError;
use crate::shell_auth::identity::LocalEndpoint;
use std::mem::size_of_val;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows::{
    core::{HRESULT, PCWSTR},
    Wdk::{
        Storage::FileSystem::{
            FileFsDeviceInformation, FileModeInformation, NtQueryInformationFile,
            NtQueryVolumeInformationFile, FILE_MODE_INFORMATION, FILE_SYNCHRONOUS_IO_ALERT,
            FILE_SYNCHRONOUS_IO_NONALERT,
        },
        System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE},
    },
    Win32::{
        Foundation::{ERROR_IO_PENDING, HANDLE, STATUS_SUCCESS, WAIT_TIMEOUT},
        Storage::FileSystem::{ReadFile, WriteFile},
        System::{
            Ioctl::FILE_DEVICE_NAMED_PIPE,
            Pipes::{
                GetNamedPipeHandleStateW, GetNamedPipeInfo, PIPE_NOWAIT, PIPE_READMODE_MESSAGE,
                PIPE_SERVER_END, PIPE_TYPE_MESSAGE,
            },
            Threading::CreateEventW,
            IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        },
    },
};

const ENDPOINT: IdentityError = IdentityError::EndpointUnverified;

#[cfg(test)]
mod tests;

/// One connected local named-pipe instance and the expected peer process object.
/// The private launcher opens a duplex byte pipe in wait mode with `FILE_FLAG_OVERLAPPED`
/// and creates the server with `PIPE_REJECT_REMOTE_CLIENTS`. It supplies the process handle
/// from launch and gives the exchange exclusive I/O on a single-use instance.
pub struct EnrollmentEndpoint {
    pipe: OwnedHandle,
    expected_peer: OwnedHandle,
}

impl EnrollmentEndpoint {
    // The transport identity check compares this pinned process with the actual pipe peer.
    pub fn launched(pipe: OwnedHandle, pid: u32) -> Result<Self, IdentityError> {
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };
        if pid <= 1 {
            return Err(ENDPOINT);
        }
        let process = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .map_err(|_| ENDPOINT)?;
        let endpoint =
            Self::from_connected_pipe(pipe, unsafe { OwnedHandle::from_raw_handle(process.0) });
        identity_endpoint(&endpoint)?;
        Ok(endpoint)
    }
    pub(super) fn launch_pid(&self) -> Result<u32, IdentityError> {
        let pid = unsafe {
            windows::Win32::System::Threading::GetProcessId(HANDLE(
                self.expected_peer.as_raw_handle(),
            ))
        };
        (pid > 1).then_some(pid).ok_or(ENDPOINT)
    }

    pub fn from_connected_pipe(pipe: OwnedHandle, expected_peer: OwnedHandle) -> Self {
        Self {
            pipe,
            expected_peer,
        }
    }
}

pub(super) fn identity_endpoint(
    stream: &EnrollmentEndpoint,
) -> Result<LocalEndpoint<'_>, IdentityError> {
    let handle = HANDLE(stream.pipe.as_raw_handle());
    let mut kind = Default::default();
    // Refuse message pipes, remote redirectors and synchronous handles before starting I/O.
    unsafe { GetNamedPipeInfo(handle, Some(&mut kind), None, None, None) }.map_err(|_| ENDPOINT)?;
    let mut state = Default::default();
    if kind.0 & PIPE_TYPE_MESSAGE.0 != 0
        || !is_local_overlapped(handle)
        || !unsafe { GetNamedPipeHandleStateW(handle, Some(&mut state), None, None, None, None) }
            .as_bool()
        || state.0 & (PIPE_NOWAIT.0 | PIPE_READMODE_MESSAGE.0) != 0
    {
        return Err(ENDPOINT);
    }
    let pipe = stream.pipe.as_handle();
    let expected_peer = stream.expected_peer.as_handle();
    Ok(if kind.0 & PIPE_SERVER_END.0 != 0 {
        LocalEndpoint::Server {
            pipe,
            expected_peer,
        }
    } else {
        LocalEndpoint::Client {
            pipe,
            expected_peer,
        }
    })
}

fn is_local_overlapped(handle: HANDLE) -> bool {
    let mut device = FILE_FS_DEVICE_INFORMATION::default();
    let mut status = Default::default();
    // Both queries return fixed-size kernel metadata for the still-owned handle.
    let result = unsafe {
        NtQueryVolumeInformationFile(
            handle,
            &mut status,
            (&raw mut device).cast(),
            size_of_val(&device) as u32,
            FileFsDeviceInformation,
        )
    };
    if result != STATUS_SUCCESS
        || device.DeviceType != FILE_DEVICE_NAMED_PIPE
        || device.Characteristics & FILE_REMOTE_DEVICE != 0
    {
        return false;
    }
    let mut mode = FILE_MODE_INFORMATION::default();
    let result = unsafe {
        NtQueryInformationFile(
            handle,
            &mut status,
            (&raw mut mode).cast(),
            size_of_val(&mode) as u32,
            FileModeInformation,
        )
    };
    let synchronous = FILE_SYNCHRONOUS_IO_ALERT.0 | FILE_SYNCHRONOUS_IO_NONALERT.0;
    result == STATUS_SUCCESS && mode.Mode & synchronous == 0
}

pub(super) fn read(
    stream: &EnrollmentEndpoint,
    output: &mut [u8],
    check: impl Fn() -> Result<Duration, IdentityError>,
) -> Result<usize, IdentityError> {
    transfer(stream, check, |pipe, request| {
        // transfer drains pending I/O before the borrowed buffer can be released.
        unsafe { ReadFile(pipe, Some(output), None, Some(request)) }
    })
}

pub(super) fn write(
    stream: &EnrollmentEndpoint,
    input: &[u8],
    check: impl Fn() -> Result<Duration, IdentityError>,
) -> Result<usize, IdentityError> {
    transfer(stream, check, |pipe, request| {
        // transfer drains pending I/O before the borrowed buffer can be released.
        unsafe { WriteFile(pipe, Some(input), None, Some(request)) }
    })
}

fn transfer(
    stream: &EnrollmentEndpoint,
    check: impl Fn() -> Result<Duration, IdentityError>,
    start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
) -> Result<usize, IdentityError> {
    check()?;
    let pipe = HANDLE(stream.pipe.as_raw_handle());
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(|_| ENDPOINT)?;
    // The new event is owned here. Tag just the event in OVERLAPPED to suppress IOCP packets.
    let _event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    let mut request = OVERLAPPED {
        hEvent: HANDLE(event.0.map_addr(|address| address | 1)),
        ..Default::default()
    };
    let mut transferred = 0;
    match start(pipe, &raw mut request) {
        Ok(()) => {
            unsafe { GetOverlappedResult(pipe, &raw const request, &mut transferred, false) }
                .map_err(|_| ENDPOINT)?;
            return Ok(transferred as usize);
        }
        Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {}
        Err(_) => return Err(ENDPOINT),
    }
    let mut pending = PendingIo {
        pipe,
        request: &raw const request,
        active: true,
    };
    loop {
        let timeout = check()?.as_millis().max(1) as u32;
        // Continue waiting on the same request so a partial write is never retried as new data.
        let result = unsafe {
            GetOverlappedResultEx(pipe, pending.request, &mut transferred, timeout, false)
        };
        match result {
            Ok(()) => {
                pending.active = false;
                return Ok(transferred as usize);
            }
            Err(error) if error.code() == HRESULT::from_win32(WAIT_TIMEOUT.0) => {}
            Err(_) => return Err(ENDPOINT),
        }
    }
}

struct PendingIo {
    pipe: HANDLE,
    request: *const OVERLAPPED,
    active: bool,
}

impl Drop for PendingIo {
    fn drop(&mut self) {
        if self.active {
            let mut transferred = 0;
            // Cancellation can race completion. Wait for the kernel to release both the request
            // and the borrowed I/O buffer, including when unwinding out of the retirement check.
            unsafe {
                let _ = CancelIoEx(self.pipe, Some(self.request));
                let _ = GetOverlappedResult(self.pipe, self.request, &mut transferred, true);
            }
        }
    }
}
