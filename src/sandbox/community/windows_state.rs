//! Authenticate the configured state path before creating or reading registry entries.
use super::*;
use crate::security::windows_trust::Trust;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Component, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetVolumeInformationByHandleW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, READ_CONTROL,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

fn check_volume(root: &Path, handle: &File) -> Result<()> {
    const DRIVE_FIXED: u32 = 3;
    let name: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    ensure!(
        unsafe { GetDriveTypeW(name.as_ptr()) } == DRIVE_FIXED,
        "expected local state drive"
    );
    let mut flags = 0;
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    ensure!(
        ok != 0 && flags & FILE_PERSISTENT_ACLS != 0,
        "cannot verify persistent Windows ACLs"
    );
    Ok(())
}

impl CommunityRegistry {
    /// Check without creating a registry. A missing suffix is valid for new users.
    pub fn verify_user_state(&self) -> Result<()> {
        let mut components = self.root.components();
        ensure!(
            matches!(components.next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
                && components.next() == Some(Component::RootDir)
                && components.all(|item| matches!(item, Component::Normal(_))),
            "expected absolute local sandbox state path"
        );
        let chain: Vec<_> = self.root.ancestors().collect();
        ensure!(chain.len() >= 4, "missing sandbox user directory");
        let trust = Trust::for_operator()?;
        for (index, path) in chain.iter().enumerate().rev() {
            let handle = match OpenOptions::new()
                .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
            {
                Ok(handle) => handle,
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound && index + 1 < chain.len() =>
                {
                    break
                }
                Err(error) => return Err(error.into()),
            };
            if index + 1 == chain.len() {
                check_volume(path, &handle)?;
            }
            ensure!(
                handle.metadata()?.is_dir(),
                "invalid sandbox state directory"
            );
            // The last three directories are ALEPH_HOME, data and community-sandbox.
            // Ancestors such as C:\Users may allow unrelated sibling creation.
            trust.validate_user_state(&handle, index >= 3)?;
        }
        Ok(())
    }
}

pub(super) fn check_file(file: &File) -> io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid sandbox state file",
        ));
    }
    Trust::for_operator()?.validate_user_state(file, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn windows_registry_rejects_nonlocal_or_ambiguous_roots_before_access() {
        for data in [
            r"\\host\share\data",
            r"C:\home\..\data",
            r"C:data",
            r"\data",
        ] {
            let registry = CommunityRegistry::at(data.into());
            assert!(registry.verify_user_state().is_err(), "{data}");
        }
    }

    #[test]
    fn windows_registry_checks_existing_state_on_every_read_and_write() {
        let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa");
        fs::create_dir_all(&qa).unwrap();
        for entry in [
            "",
            "data",
            "data/community-sandbox",
            "data/community-sandbox/registry.json",
            "data/community-sandbox/registry.lock",
        ] {
            let dir = tempfile::tempdir_in(&qa).unwrap();
            let home = dir.path().join(".aleph");
            let registry = CommunityRegistry::at(home.join("data"));
            registry.verify_user_state().unwrap();
            assert!(registry.read_passive::<State>().unwrap().is_none());
            assert!(!home.exists());
            registry.lock().unwrap().save().unwrap();
            assert!(registry.read_passive::<State>().unwrap().is_some());
            assert!(Command::new("icacls.exe")
                .arg(if entry.is_empty() {
                    home.clone()
                } else {
                    home.join(entry)
                })
                .args(["/grant", "*S-1-1-0:(M)"])
                .output()
                .unwrap()
                .status
                .success());
            assert!(registry.lock().is_err(), "{entry}");
            if !entry.ends_with(".lock") {
                assert!(registry.read_passive::<State>().is_err(), "{entry}");
                if entry.is_empty() {
                    fs::remove_file(registry.root.join("registry.json")).unwrap();
                    assert!(registry.read_passive::<State>().unwrap().is_none());
                    assert!(registry.lock().is_err());
                }
            }
        }
    }
}
