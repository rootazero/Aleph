use std::ffi::c_void;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{LocalFree, GENERIC_ALL, GENERIC_WRITE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetAce, GetTokenInformation, IsValidSid, IsWellKnownSid, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
    DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ADD_FILE,
    FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::untrusted;

// LocalFree owns this whole allocation, including security descriptor fields
// and the SID returned by ConvertStringSidToSidW.
struct LocalAllocation(*mut c_void);

// SAFETY: The pointer uniquely owns process-local memory returned by Windows.
// Moving the owner preserves its address, and LocalFree has no thread affinity.
unsafe impl Send for LocalAllocation {}

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub(super) struct Trust {
    // Aligned storage for TOKEN_USER and its SID, which points into the buffer.
    operator: Vec<usize>,
    installer: LocalAllocation,
    operator_install: bool,
}

// SAFETY: `Trust` is only read after `for_server` returns: `allows` compares
// SIDs with the thread-safe IsValidSid/IsWellKnownSid/EqualSid calls and
// `operator_sid` reads the immutable TOKEN_USER bytes that `for_server` filled
// in. Neither field is mutated once the value is shared, so concurrent
// validation of the same trust boundary observes the same bytes. The
// allocations are released only in `Drop`, which requires unique ownership, so
// sharing the trust boundary cannot free memory under a live reader.
unsafe impl Sync for Trust {}

impl Trust {
    pub(super) fn for_server(file: &File) -> io::Result<Self> {
        let mut token = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut length = 0;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &mut length,
            )
        };
        if (length as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::last_os_error());
        }
        let mut operator = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                operator.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let installer_sid: Vec<u16> =
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
                .encode_utf16()
                .chain([0])
                .collect();
        let mut installer = ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(installer_sid.as_ptr(), &mut installer) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut trust = Self {
            operator,
            installer: LocalAllocation(installer),
            operator_install: true,
        };
        let descriptor = Descriptor::read(file)?;
        if !trust.allows(descriptor.owner) {
            return Err(untrusted(
                "server is not owned by the operator or a system administrator",
            ));
        }
        trust.operator_install = unsafe { EqualSid(descriptor.owner, trust.operator_sid()) } != 0;
        Ok(trust)
    }

    fn operator_sid(&self) -> PSID {
        unsafe { (*self.operator.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn allows(&self, sid: PSID) -> bool {
        unsafe {
            !sid.is_null()
                && IsValidSid(sid) != 0
                && (IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                    || EqualSid(sid, self.installer.0) != 0
                    || self.operator_install && EqualSid(sid, self.operator_sid()) != 0)
        }
    }
}

struct Descriptor {
    owner: PSID,
    acl: *mut ACL,
    _allocation: LocalAllocation,
}

impl Descriptor {
    fn read(file: &File) -> io::Result<Self> {
        let mut owner = ptr::null_mut();
        let mut acl = ptr::null_mut();
        let mut descriptor = ptr::null_mut();
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                &mut acl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let allocation = LocalAllocation(descriptor);
        if owner.is_null() || acl.is_null() {
            return Err(untrusted(
                "installation object has no verifiable owner or DACL",
            ));
        }
        Ok(Self {
            owner,
            acl,
            _allocation: allocation,
        })
    }
}

pub(super) fn open(path: &Path, directory: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    if directory {
        options.access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES);
    } else {
        options.read(true);
    }
    options
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub(super) fn validate(
    file: &File,
    metadata: &Metadata,
    ancestor: bool,
    trust: &Trust,
) -> io::Result<()> {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(untrusted("installation entry is a reparse point"));
    }
    let descriptor = Descriptor::read(file)?;
    if !trust.allows(descriptor.owner) {
        return Err(untrusted("installation entry has an untrusted owner"));
    }
    // Creating unrelated siblings under an ancestor cannot rewrite the
    // verified chain. The install anchor and its descendants admit no writes
    // from other principals. Treat unsupported ACE types conservatively.
    let mut write = GENERIC_ALL
        | GENERIC_WRITE
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | FILE_DELETE_CHILD
        | FILE_WRITE_ATTRIBUTES
        | FILE_WRITE_EA;
    if !ancestor {
        write |= FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
    }
    for index in 0..unsafe { (*descriptor.acl).AceCount } {
        let mut ace = ptr::null_mut();
        if unsafe { GetAce(descriptor.acl, index.into(), &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match u32::from(header.AceType) {
            ACCESS_DENIED_ACE_TYPE => {}
            ACCESS_ALLOWED_ACE_TYPE => {
                let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
                let (mask, sid) = unsafe {
                    (
                        (*ace).Mask,
                        ptr::addr_of!((*ace).SidStart).cast_mut().cast(),
                    )
                };
                if mask & write != 0 && !trust.allows(sid) {
                    return Err(untrusted("installation DACL grants mutation rights outside the operator trust boundary"));
                }
            }
            _ => {
                return Err(untrusted(
                    "installation DACL contains an unsupported effective ACE",
                ))
            }
        }
    }
    Ok(())
}

pub(super) type Identity = (u32, u64);

pub(super) fn identity(file: &File, _: &Metadata) -> io::Result<Identity> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

pub(super) fn validate_executable(_: &File) -> io::Result<()> {
    Ok(())
}
