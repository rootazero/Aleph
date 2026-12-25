//! The release-selected system installer never takes a caller-supplied executable.
use aleph_desktop::shell_auth::install::fixed::{
    Authentication, Connection, InstallHost, Package, Platform,
};
use std::{sync::Arc, time::Instant};
struct SystemInstaller;
pub fn signed_host() -> Option<Arc<InstallHost>> {
    InstallHost::discover(
        Arc::new(SystemInstaller),
        super::service(&super::EnrollmentPurpose::Install),
    )
}
use std::{
    ffi::{c_char, c_void, CString},
    os::unix::ffi::OsStrExt,
    ptr,
};
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn AuthorizationCreate(
        rights: *const c_void,
        environment: *const c_void,
        flags: u32,
        auth: *mut *mut c_void,
    ) -> i32;
    fn AuthorizationExecuteWithPrivileges(
        auth: *mut c_void,
        tool: *const c_char,
        flags: u32,
        args: *const *const c_char,
        pipe: *mut *mut c_void,
    ) -> i32;
    fn AuthorizationFree(auth: *mut c_void, flags: u32) -> i32;
}
impl Platform for SystemInstaller {
    fn available(&self) -> bool {
        let mut auth = ptr::null_mut();
        if unsafe { AuthorizationCreate(ptr::null(), ptr::null(), 0, &mut auth) } != 0
            || auth.is_null()
        {
            return false;
        }
        unsafe { AuthorizationFree(auth, 0) == 0 }
    }
    fn launch(
        &self,
        package: &Package,
        nonce: &str,
        deadline: Instant,
    ) -> Result<Connection, Authentication> {
        Connection::authorize(package, nonce, deadline, || {
            let path = CString::new(package.helper().as_os_str().as_bytes())
                .map_err(|_| Authentication::Lost)?;
            let arg = CString::new(nonce).map_err(|_| Authentication::Lost)?;
            let mut auth = ptr::null_mut();
            if unsafe { AuthorizationCreate(ptr::null(), ptr::null(), 0, &mut auth) } != 0
                || auth.is_null()
            {
                return Err(Authentication::Lost);
            }
            let status = unsafe {
                AuthorizationExecuteWithPrivileges(
                    auth,
                    path.as_ptr(),
                    0,
                    [arg.as_ptr(), ptr::null()].as_ptr(),
                    ptr::null_mut(),
                )
            };
            unsafe { AuthorizationFree(auth, 1 << 3) };
            // The kernel audit token and live code signature identify this helper.
            match status {
                0 => Ok(Some(0)),
                -60005 | -60006 => Err(Authentication::Refused),
                _ => Err(Authentication::Lost),
            }
        })
    }
}
