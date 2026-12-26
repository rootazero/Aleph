use std::ffi::{c_void, OsString};
use std::fs::{File, OpenOptions};
use std::mem::size_of;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf};

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{LocalFree, HANDLE, HLOCAL, HWND},
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT, SE_KERNEL_OBJECT},
            GetAce, GetLengthSid, IsValidSid, IsWellKnownSid, WinBuiltinAdministratorsSid,
            WinLocalSystemSid,
            WinTrust::*,
            ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE,
            OWNER_SECURITY_INFORMATION, PSID,
        },
        Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_READ,
        },
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG},
    },
};

use crate::shell_auth::identity::IdentityError;

const INVALID: IdentityError = IdentityError::InstallUntrusted;

pub(super) enum Object {
    Process,
    InstallDirectory,
    AncestorDirectory,
    Image,
}

impl Object {
    fn directory(&self) -> bool {
        matches!(self, Self::InstallDirectory | Self::AncestorDirectory)
    }
}

pub(in crate::shell_auth::identity) fn trusted_image(path: &Path) -> Result<File, IdentityError> {
    open_install_file(path, "Aleph", authenticode)
}

pub(in crate::shell_auth::identity) fn protected_file(path: &Path) -> Result<File, IdentityError> {
    open_install_file(path, "Aleph", |_, _| Ok(()))
}

pub(in crate::shell_auth::identity) fn git_image() -> Result<File, IdentityError> {
    open_install_file(&program_files()?.join(r"Git\cmd\git.exe"), "Git", |_, _| {
        Ok(())
    })
}

fn open_install_file(
    path: &Path,
    directory: &str,
    verify: impl FnOnce(&Path, &File) -> Result<(), IdentityError>,
) -> Result<File, IdentityError> {
    let base = program_files()?;
    let mut relative = path.strip_prefix(&base).map_err(|_| INVALID)?.components();
    if relative.next() != Some(Component::Normal(directory.as_ref()))
        || relative.next().is_none()
        || relative.any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(INVALID);
    }
    let ancestors: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    let mut protected_parents = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors.into_iter().rev() {
        // Standard volume roots can allow creating unrelated child directories.
        // Only paths inside the installation must also deny child creation.
        let kind = if ancestor.starts_with(base.join(directory)) {
            Object::InstallDirectory
        } else {
            Object::AncestorDirectory
        };
        protected_parents.push(open_protected(ancestor, kind)?);
    }
    let file = open_protected(path, Object::Image)?;
    verify(path, &file)?;
    Ok(file)
}

pub(in crate::shell_auth::identity) fn program_files() -> Result<PathBuf, IdentityError> {
    let p = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KNOWN_FOLDER_FLAG(0), None) }
        .map_err(|_| INVALID)?;
    if p.is_null() {
        return Err(INVALID);
    }
    let path = PathBuf::from(OsString::from_wide(unsafe { p.as_wide() }));
    unsafe { CoTaskMemFree(Some(p.0.cast())) };
    Ok(path)
}

fn open_protected(path: &Path, kind: Object) -> Result<File, IdentityError> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .map_err(|_| INVALID)?;
    let attrs = file_info(&file)?.dwFileAttributes;
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || (attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0) != kind.directory()
    {
        return Err(INVALID);
    }
    protected(HANDLE(file.as_raw_handle()), kind)?;
    Ok(file)
}

pub(super) fn file_info(file: &File) -> Result<BY_HANDLE_FILE_INFORMATION, IdentityError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|_| INVALID)?;
    Ok(info)
}

pub(super) fn protected(handle: HANDLE, kind: Object) -> Result<(), IdentityError> {
    let object = if matches!(kind, Object::Process) {
        SE_KERNEL_OBJECT
    } else {
        SE_FILE_OBJECT
    };
    let mut owner = PSID::default();
    let mut acl = std::ptr::null_mut();
    let mut descriptor = Default::default();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            object,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            Some(&mut descriptor),
        )
    };
    let _memory = LocalBuffer(descriptor.0);
    if status.0 != 0 || acl.is_null() || !trusted(owner) {
        return Err(INVALID);
    }
    let ownership = 0x500d_0000; // GENERIC_ALL, GENERIC_WRITE, DELETE, WRITE_DAC and WRITE_OWNER.
    let mutation = ownership
        | match kind {
            Object::Process => 0x2bfb, // Terminate, thread creation, VM access, duplication and process settings.
            Object::InstallDirectory => 0x156, // Child creation, deletion and metadata mutation.
            Object::AncestorDirectory => 0x150, // Child deletion and metadata mutation.
            Object::Image => 0x116,    // File data and metadata mutation.
        };
    let count = unsafe { (*acl).AceCount };
    for index in 0..u32::from(count) {
        let mut ace = std::ptr::null_mut();
        unsafe { GetAce(acl, index, &mut ace) }.map_err(|_| INVALID)?;
        if ace.is_null() {
            return Err(INVALID);
        }
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE.0 != 0 {
            continue;
        }
        match header.AceType {
            0 if usize::from(header.AceSize) >= size_of::<ACCESS_ALLOWED_ACE>() => {
                let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                let sid = PSID(std::ptr::addr_of!(allowed.SidStart).cast_mut().cast());
                if allowed.Mask & mutation != 0 && !trusted(sid) {
                    return Err(INVALID);
                }
            }
            1 => (), // ACCESS_DENIED_ACE_TYPE
            _ => return Err(INVALID),
        }
    }
    Ok(())
}

fn trusted(sid: PSID) -> bool {
    // NT SERVICE\TrustedInstaller. The SID is fixed by Windows, independent of language.
    const INSTALLER: [u8; 32] = [
        1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 181, 137, 251, 56, 25, 132, 194, 203, 92, 108, 35,
        109, 87, 0, 119, 110, 192, 2, 100, 135,
    ];
    if sid.0.is_null() || !unsafe { IsValidSid(sid) }.as_bool() {
        return false;
    }
    if unsafe { IsWellKnownSid(sid, WinLocalSystemSid) }.as_bool()
        || unsafe { IsWellKnownSid(sid, WinBuiltinAdministratorsSid) }.as_bool()
    {
        return true;
    }
    unsafe {
        GetLengthSid(sid) as usize == INSTALLER.len()
            && std::slice::from_raw_parts(sid.0.cast::<u8>(), INSTALLER.len()) == INSTALLER
    }
}

fn authenticode(path: &Path, file: &File) -> Result<(), IdentityError> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut details = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut details,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            | WTD_CACHE_ONLY_URL_RETRIEVAL
            | WTD_DISABLE_MD2_MD4,
        ..Default::default()
    };
    let mut policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut policy,
            std::ptr::addr_of_mut!(data).cast(),
        )
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let closed = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut policy,
            std::ptr::addr_of_mut!(data).cast(),
        )
    };
    if status != 0 || closed != 0 {
        return Err(IdentityError::ImageUnverified);
    }
    Ok(())
}

struct LocalBuffer(*mut c_void);

impl Drop for LocalBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }
}
