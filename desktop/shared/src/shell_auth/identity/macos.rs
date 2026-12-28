use std::ffi::{c_int, c_void, CStr, OsStr};
use std::fs::File;
use std::mem::{size_of, MaybeUninit};
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, net::UnixStream};
use std::path::{Path, PathBuf};

use core_foundation::base::{CFRelease, CFTypeRef, TCFType};
use core_foundation::boolean::{kCFBooleanTrue, CFBoolean};
use core_foundation::data::CFData;
use core_foundation::dictionary::{
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, CFDictionaryCreate,
    CFDictionaryGetValue,
};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_foundation::url::CFURL;

use super::unix;
use super::{fingerprint, IdentityError, Observation, PeerRole, VerifiedRelease};

pub(super) mod keys;
pub(super) use keys::Key;

const NO_NETWORK: u32 = 1 << 29;
const ALL_ARCHITECTURES: u32 = 1;
const NESTED: u32 = 1 << 3;
const STRICT: u32 = 1 << 4;
const SIGNING_INFO: u32 = 1 << 1;
const AUDIT_PID: usize = 5;
pub(super) const INSTALL_ROOTS: [&str; 2] = ["/Applications", "/Library/Application Support/Aleph"];
const AUDIT_SESSION: usize = 6;
const EUID: usize = 1;
const RUID: usize = 3;

pub(super) struct Endpoint(UnixStream);

pub(crate) fn launch_peer_pid(socket: &UnixStream) -> Result<u32, IdentityError> {
    unix::check_socket(socket)?;
    let token: [u32; 8] = unix::socket_option(socket, libc::SOL_LOCAL, libc::LOCAL_PEERTOKEN)?;
    (token[AUDIT_PID] != 0)
        .then_some(token[AUDIT_PID])
        .ok_or(IdentityError::EndpointUnverified)
}

impl Endpoint {
    pub(super) fn new(socket: &UnixStream) -> Result<Self, IdentityError> {
        unix::check_socket(socket)?;
        Ok(Self(
            socket
                .try_clone()
                .map_err(|_| IdentityError::EndpointUnverified)?,
        ))
    }

    pub(super) fn connected(&self) -> bool {
        unix::check_socket(&self.0).is_ok()
    }

    pub(super) fn observe(
        &self,
        release: &VerifiedRelease,
        local: PeerRole,
        remote: PeerRole,
    ) -> Result<Observation, IdentityError> {
        unix::check_socket(&self.0)?;
        let token: [u32; 8] = unix::socket_option(&self.0, libc::SOL_LOCAL, libc::LOCAL_PEERTOKEN)?;
        let uid = unsafe { libc::getuid() };
        let pid = token[AUDIT_PID] as i32;
        if pid <= 0
            || pid as u32 == std::process::id()
            || uid == 0
            || token[EUID] != uid
            || token[RUID] != uid
            || token[AUDIT_SESSION] == 0
            || uid != unsafe { libc::geteuid() }
        {
            return Err(IdentityError::EndpointUnverified);
        }
        let before = desktop(uid, token[AUDIT_SESSION])?;
        let (local_process, install_root) =
            verified_process(release, local, std::process::id() as i32, uid, None)?;
        let (peer_process, remote_root) =
            verified_process(release, remote, pid, uid, Some(&token))?;
        if install_root != remote_root
            || !INSTALL_ROOTS
                .iter()
                .any(|root| install_root == Path::new(root))
        {
            return Err(IdentityError::InstallUntrusted);
        }
        unix::check_socket(&self.0)?;
        let after = desktop(uid, token[AUDIT_SESSION])?;
        if before != after {
            return Err(IdentityError::DesktopUnavailable);
        }
        Ok(Observation {
            local_process,
            peer_process,
            install_root,
            account: before.0,
            session: before.1,
        })
    }
}

fn desktop(uid: u32, audit_session: u32) -> Result<([u8; 32], [u8; 32]), IdentityError> {
    let invalid = IdentityError::DesktopUnavailable;
    let (mut current, mut attributes) = (0, 0);
    // Require the foreground graphics session and both transport credentials in the same audit session.
    if unsafe { SessionGetInfo(u32::MAX, &mut current, &mut attributes) } != 0
        || current != audit_session
        || attributes & 0x0010 == 0
        || attributes & 0x1001 != 0
    {
        return Err(invalid);
    }
    let session = Owned::get(unsafe { CGSessionCopyCurrentDictionary() }, invalid)?;
    if number(session.field("kCGSSessionUserIDKey")) != Some(uid.into())
        || number(session.field("kCGSSessionAuditIDKey")) != Some(audit_session.into())
        || boolean(session.field("kCGSSessionOnConsoleKey")) != Some(true)
        || boolean(session.field("kCGSSessionLoginDoneKey"))
            .or_else(|| boolean(session.field("kCGSessionLoginDoneKey")))
            != Some(true)
    {
        return Err(invalid);
    }
    // WindowServer omits this flag in the unlocked console session.
    let locked = session.field("CGSSessionScreenIsLocked");
    if !locked.is_null() && boolean(locked) != Some(false) {
        return Err(invalid);
    }
    let console = session.field("CGSSessionUniqueSessionUUID");
    if console.is_null()
        || unsafe { core_foundation::base::CFGetTypeID(console) } != CFString::type_id()
    {
        return Err(invalid);
    }
    let console = unsafe { CFString::wrap_under_get_rule(console.cast()) }.to_string();
    if !uuid_text(&console) {
        return Err(invalid);
    }
    let mut uuid = [0; 16];
    if unsafe { mbr_uid_to_uuid(uid, uuid.as_mut_ptr()) } != 0
        || uuid == [0; 16]
        || uuid.starts_with(&[
            0xff, 0xff, 0xee, 0xee, 0xdd, 0xdd, 0xcc, 0xcc, 0xbb, 0xbb, 0xaa, 0xaa,
        ])
    {
        return Err(IdentityError::AccountUnverified);
    }
    let account = fingerprint("macos-account", &[&uuid]);
    let session = fingerprint(
        "macos-session",
        &[&account, &audit_session.to_be_bytes(), console.as_bytes()],
    );
    Ok((account, session))
}

fn uuid_text(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && value.bytes().any(|b| b != b'0' && b != b'-')
}

fn verified_process(
    release: &VerifiedRelease,
    role: PeerRole,
    pid: i32,
    uid: u32,
    audit: Option<&[u32; 8]>,
) -> Result<([u8; 32], PathBuf), IdentityError> {
    let invalid = IdentityError::ImageUnverified;
    let before = process(pid, uid)?;
    let live = if let Some(audit) = audit {
        let bytes: Vec<_> = audit.iter().flat_map(|word| word.to_ne_bytes()).collect();
        let token = CFData::from_buffer(&bytes);
        let attributes = dictionary(
            &[(unsafe { kSecGuestAttributeAudit }, token.as_CFTypeRef())],
            invalid,
        )?;
        copy_object(
            |result| unsafe {
                SecCodeCopyGuestWithAttributes(std::ptr::null(), attributes.0, 0, result)
            },
            invalid,
        )?
    } else {
        copy_object(|result| unsafe { SecCodeCopySelf(0, result) }, invalid)?
    };
    let requirement = CFString::new(
        "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists",
    );
    let requirement = copy_object(
        |result| unsafe { SecRequirementCreateWithString(requirement.as_CFTypeRef(), 0, result) },
        invalid,
    )?;
    if unsafe { SecCodeCheckValidity(live.0, 0, requirement.0) } != 0 {
        return Err(invalid);
    }
    let mut bytes = [0; 4096];
    let length = unsafe { libc::proc_pidpath(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if length <= 0 {
        return Err(invalid);
    }
    let path = Path::new(OsStr::from_bytes(
        CStr::from_bytes_until_nul(&bytes)
            .map_err(|_| invalid)?
            .to_bytes(),
    ));
    let file = unix::protected_image(path)?;
    let root = release.check_member(role, path, &file)?;
    let signed_path = if role == PeerRole::Host {
        root.join("Aleph.app")
    } else {
        path.to_owned()
    };
    let url = CFURL::from_path(signed_path, role == PeerRole::Host).ok_or(invalid)?;
    let installed = copy_object(
        |result| unsafe { SecStaticCodeCreateWithPath(url.as_CFTypeRef(), 0, result) },
        invalid,
    )?;
    let flags =
        NO_NETWORK | ALL_ARCHITECTURES | STRICT | if role == PeerRole::Host { NESTED } else { 0 };
    if unsafe { SecStaticCodeCheckValidity(installed.0, flags, requirement.0) } != 0 {
        return Err(invalid);
    }
    let live_static = copy_object(
        |result| unsafe { SecCodeCopyStaticCode(live.0, 0, result) },
        invalid,
    )?;
    let live_info = signing_info(&live_static)?;
    let installed_info = signing_info(&installed)?;
    if !hardened(&live_info) || !hardened(&installed_info) {
        return Err(invalid);
    }
    let cdhash =
        |info: &Owned| data(unsafe { CFDictionaryGetValue(info.0.cast(), kSecCodeInfoUnique) });
    let observed_cdhash = cdhash(&live_info).ok_or(invalid)?;
    if observed_cdhash.is_empty()
        || cdhash(&installed_info).as_ref() != Some(&observed_cdhash)
        || before != process(pid, uid)?
        || unix::image_id(&file)? != unix::image_id(&unix::protected_image(path)?)?
    {
        return Err(invalid);
    }
    Ok((
        fingerprint(
            "macos-process",
            &[
                &pid.to_be_bytes(),
                &before.0.to_be_bytes(),
                &before.1.to_be_bytes(),
                &observed_cdhash,
            ],
        ),
        root,
    ))
}

fn process(pid: i32, uid: u32) -> Result<(u64, u64), IdentityError> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let len = size_of::<libc::proc_bsdinfo>() as i32;
    if unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    } != len
    {
        return Err(IdentityError::EndpointUnverified);
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid as u32
        || info.pbi_ruid != uid
        || info.pbi_uid != uid
        || info.pbi_start_tvsec == 0
        || info.pbi_status == 5
    // SZOMB
    {
        return Err(IdentityError::EndpointUnverified);
    }
    Ok((info.pbi_start_tvsec, info.pbi_start_tvusec))
}

fn signing_info(code: &Owned) -> Result<Owned, IdentityError> {
    copy_object(
        |result| unsafe { SecCodeCopySigningInformation(code.0, SIGNING_INFO, result) },
        IdentityError::ImageUnverified,
    )
}

fn hardened(info: &Owned) -> bool {
    const RUNTIME: i64 = 0x10000;
    let flags = number(unsafe { CFDictionaryGetValue(info.0.cast(), kSecCodeInfoFlags) });
    if !flags.is_some_and(|bits| bits & RUNTIME != 0) {
        return false;
    }
    let entitlements = unsafe { CFDictionaryGetValue(info.0.cast(), kSecCodeInfoEntitlementsDict) };
    if entitlements.is_null() {
        return true;
    }
    use core_foundation::dictionary::CFDictionaryGetTypeID;
    if unsafe { core_foundation::base::CFGetTypeID(entitlements) }
        != unsafe { CFDictionaryGetTypeID() }
    {
        return false;
    }
    [
        "com.apple.security.get-task-allow",
        "com.apple.security.cs.disable-library-validation",
        "com.apple.security.cs.allow-dyld-environment-variables",
        "com.apple.security.cs.allow-unsigned-executable-memory",
        "com.apple.security.cs.disable-executable-page-protection",
    ]
    .iter()
    .all(|key| {
        let key = CFString::new(key);
        let value = unsafe { CFDictionaryGetValue(entitlements.cast(), key.as_CFTypeRef()) };
        value.is_null() || boolean(value) == Some(false)
    })
}

pub(super) fn check_acl(file: &File) -> Result<(), IdentityError> {
    let invalid = IdentityError::InstallUntrusted;
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), 0x100) };
    if acl.is_null() {
        return if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
            Ok(())
        } else {
            Err(invalid)
        };
    }
    let mut entry = std::ptr::null_mut();
    let mut index = 0;
    let result = loop {
        let status = unsafe { acl_get_entry(acl, index, &mut entry) };
        if status != 0 {
            // Darwin returns -1/EINVAL when the entry index is absent.
            break if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
                Ok(())
            } else {
                Err(invalid)
            };
        }
        let mut tag = 0;
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 || tag != 2 {
            break Err(invalid);
        }
        index = -1; // ACL_NEXT_ENTRY
    };
    unsafe { acl_free(acl) };
    result
}

struct Owned(CFTypeRef);

impl Owned {
    fn get(ptr: CFTypeRef, invalid: IdentityError) -> Result<Self, IdentityError> {
        if ptr.is_null() {
            Err(invalid)
        } else {
            Ok(Self(ptr))
        }
    }

    fn field(&self, key: &str) -> CFTypeRef {
        unsafe { CFDictionaryGetValue(self.0.cast(), CFString::new(key).as_CFTypeRef()) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn copy_object(
    call: impl FnOnce(*mut CFTypeRef) -> i32,
    invalid: IdentityError,
) -> Result<Owned, IdentityError> {
    let mut object = std::ptr::null();
    if call(&mut object) != 0 {
        return Err(invalid);
    }
    Owned::get(object, invalid)
}

fn dictionary(
    entries: &[(CFTypeRef, CFTypeRef)],
    invalid: IdentityError,
) -> Result<Owned, IdentityError> {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    Owned::get(
        unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                keys.len() as isize,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
            .cast()
        },
        invalid,
    )
}

fn data(ptr: CFTypeRef) -> Option<Vec<u8>> {
    if ptr.is_null() || unsafe { core_foundation::base::CFGetTypeID(ptr) } != CFData::type_id() {
        return None;
    }
    Some(
        unsafe { CFData::wrap_under_get_rule(ptr.cast()) }
            .bytes()
            .to_vec(),
    )
}

fn number(ptr: CFTypeRef) -> Option<i64> {
    if ptr.is_null() || unsafe { core_foundation::base::CFGetTypeID(ptr) } != CFNumber::type_id() {
        return None;
    }
    unsafe { CFNumber::wrap_under_get_rule(ptr.cast()) }.to_i64()
}

fn boolean(ptr: CFTypeRef) -> Option<bool> {
    if ptr.is_null() || unsafe { core_foundation::base::CFGetTypeID(ptr) } != CFBoolean::type_id() {
        return None;
    }
    Some(ptr == unsafe { kCFBooleanTrue }.cast())
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SessionGetInfo(session: u32, result: *mut u32, attributes: *mut u32) -> i32;
    fn SecCodeCopySelf(flags: u32, result: *mut CFTypeRef) -> i32;
    fn SecCodeCopyGuestWithAttributes(
        host: CFTypeRef,
        attributes: CFTypeRef,
        flags: u32,
        result: *mut CFTypeRef,
    ) -> i32;
    fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
    fn SecCodeCopyStaticCode(code: CFTypeRef, flags: u32, result: *mut CFTypeRef) -> i32;
    fn SecStaticCodeCreateWithPath(path: CFTypeRef, flags: u32, result: *mut CFTypeRef) -> i32;
    fn SecStaticCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
    fn SecRequirementCreateWithString(text: CFTypeRef, flags: u32, result: *mut CFTypeRef) -> i32;
    fn SecCodeCopySigningInformation(code: CFTypeRef, flags: u32, result: *mut CFTypeRef) -> i32;
    static kSecGuestAttributeAudit: CFTypeRef;
    static kSecCodeInfoUnique: CFTypeRef;
    static kSecCodeInfoFlags: CFTypeRef;
    static kSecCodeInfoEntitlementsDict: CFTypeRef;
}

unsafe extern "C" {
    fn mbr_uid_to_uuid(uid: u32, uuid: *mut u8) -> i32;
    fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
    fn acl_free(acl: *mut c_void) -> c_int;
}

pub(in crate::shell_auth) fn install_peer(
    release: &VerifiedRelease,
    socket: &UnixStream,
    child: Option<u32>,
) -> Result<(), IdentityError> {
    let token: [u32; 8] = unix::socket_option(socket, libc::SOL_LOCAL, libc::LOCAL_PEERTOKEN)?;
    let role = if child.is_some() {
        PeerRole::Installer
    } else {
        PeerRole::Core
    };
    if child.is_some() != (token[EUID] == 0) {
        return Err(IdentityError::EndpointUnverified);
    }
    let (_, root) = verified_process(
        release,
        role,
        launch_peer_pid(socket)? as i32,
        token[EUID],
        Some(&token),
    )?;
    INSTALL_ROOTS
        .iter()
        .any(|path| root == std::path::Path::new(path))
        .then_some(())
        .ok_or(IdentityError::InstallUntrusted)
}
