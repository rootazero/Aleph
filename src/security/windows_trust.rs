//! Shared Windows owner and effective DACL checks for local files and directories.
use std::ffi::c_void;
use std::fs::{File, Metadata};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{LocalFree, GENERIC_ALL, GENERIC_WRITE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    CopySid, EqualSid, GetAce, GetLengthSid, GetTokenInformation, IsValidSid, IsWellKnownSid,
    TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
    DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn untrusted(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

// LocalFree owns this whole allocation, including security descriptor fields
// and the SID returned by ConvertStringSidToSidW.
struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub(crate) struct Trust {
    // Aligned storage for TOKEN_USER and its SID, which points into the buffer.
    operator: Vec<usize>,
    installer: Vec<u32>,
    operator_install: bool,
}

impl Trust {
    pub(crate) fn for_operator() -> io::Result<Self> {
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
        let installer = LocalAllocation(installer);
        // Keep only the SID bytes in the cross-thread trust policy.
        let length = unsafe { GetLengthSid(installer.0) };
        let mut installer_bytes = vec![0u32; (length as usize).div_ceil(size_of::<u32>())];
        if unsafe { CopySid(length, installer_bytes.as_mut_ptr().cast(), installer.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            operator,
            installer: installer_bytes,
            operator_install: true,
        })
    }

    pub(crate) fn for_server(file: &File) -> io::Result<Self> {
        let mut trust = Self::for_operator()?;
        let descriptor = Descriptor::read(file)?;
        if !trust.allows(descriptor.owner) {
            return Err(untrusted(
                "server is not owned by the operator or a system administrator",
            ));
        }
        trust.operator_install = unsafe { EqualSid(descriptor.owner, trust.operator_sid()) } != 0;
        Ok(trust)
    }

    pub(crate) fn validate_user_state(&self, file: &File, ancestor: bool) -> io::Result<()> {
        validate_entry(file, &file.metadata()?, ancestor, self, !ancestor)
    }

    fn operator_sid(&self) -> PSID {
        unsafe { (*self.operator.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn allows_owner(&self, sid: PSID, require_operator: bool) -> bool {
        self.allows(sid)
            && (!require_operator || unsafe { EqualSid(sid, self.operator_sid()) } != 0)
    }

    fn allows(&self, sid: PSID) -> bool {
        unsafe {
            !sid.is_null()
                && IsValidSid(sid) != 0
                && (IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                    || EqualSid(sid, self.installer.as_ptr().cast_mut().cast()) != 0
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
            return Err(untrusted("object has no verifiable owner or DACL"));
        }
        Ok(Self {
            owner,
            acl,
            _allocation: allocation,
        })
    }
}

pub(crate) fn validate(
    file: &File,
    metadata: &Metadata,
    ancestor: bool,
    trust: &Trust,
) -> io::Result<()> {
    validate_entry(file, metadata, ancestor, trust, false)
}

fn validate_entry(
    file: &File,
    metadata: &Metadata,
    ancestor: bool,
    trust: &Trust,
    require_operator: bool,
) -> io::Result<()> {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(untrusted("entry is a reparse point"));
    }
    let descriptor = Descriptor::read(file)?;
    if !trust.allows_owner(descriptor.owner, require_operator) {
        return Err(untrusted("entry has an untrusted owner"));
    }
    // Creating unrelated siblings under an ancestor cannot rewrite the
    // verified chain. The protected directory and its descendants admit no writes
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
                    return Err(untrusted(
                        "DACL grants mutation rights outside the operator trust boundary",
                    ));
                }
            }
            _ => {
                return Err(untrusted("DACL contains an unsupported effective ACE"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_state_rejects_a_valid_untrusted_owner_sid() {
        let trust = Trust::for_operator().unwrap();
        // BUILTIN\Users is a valid SID but never an operator or a trusted installer.
        let users: Vec<u16> = "S-1-5-32-545".encode_utf16().chain([0]).collect();
        let mut sid = ptr::null_mut();
        assert_ne!(
            unsafe { ConvertStringSidToSidW(users.as_ptr(), &mut sid) },
            0
        );
        let users = LocalAllocation(sid);
        assert_ne!(unsafe { IsValidSid(users.0) }, 0);
        assert!(trust.allows_owner(trust.operator_sid(), true));
        assert!(!trust.allows_owner(users.0, true));
        assert!(!trust.allows_owner(users.0, false));
    }

    #[test]
    fn user_state_requires_the_operator_even_for_an_installation_owner() {
        let trust = Trust::for_operator().unwrap();
        let installer = trust.installer.as_ptr().cast_mut().cast();
        assert!(trust.allows_owner(trust.operator_sid(), true));
        assert!(trust.allows_owner(installer, false));
        assert!(!trust.allows_owner(installer, true));
        assert!(!trust.allows_owner(ptr::null_mut(), false));
    }
}
