//! Read-only comparisons for small, private Windows process fixtures.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr, slice,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_SUCCESS},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        GetAce, GetLengthSid, GetSecurityDescriptorControl, ACE_HEADER, ACL,
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSID,
    },
    Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    },
};

type Snapshot = BTreeMap<PathBuf, Object>;

#[derive(Clone, PartialEq)]
struct Object {
    identity: (u64, [u8; 16]),
    owner: Vec<u8>,
    group: Vec<u8>,
    control: u16,
    null_dacl: bool,
    aces: Vec<Vec<u8>>,
    integrity: Vec<Vec<u8>>,
    attributes: u32,
    links: u32,
    reparse: bool,
    // Compare the exact small fixture bytes. Never print their contents.
    content: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq)]
enum Difference {
    Added,
    Removed,
    Identity,
    Ownership,
    Control,
    Entries,
    Integrity,
    Attributes,
    Links,
    Content,
}

fn compare(before: &Snapshot, after: &Snapshot) -> Vec<Difference> {
    use Difference::*;
    let mut changes = Vec::new();
    for path in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        match (before.get(path), after.get(path)) {
            (Some(a), Some(b)) => {
                if a.identity != b.identity || a.reparse != b.reparse {
                    changes.push(Identity);
                }
                if a.owner != b.owner || a.group != b.group {
                    changes.push(Ownership);
                }
                if a.control != b.control || a.null_dacl != b.null_dacl {
                    changes.push(Control);
                }
                if a.aces != b.aces {
                    changes.push(Entries);
                }
                if a.integrity != b.integrity {
                    changes.push(Integrity);
                }
                if a.attributes != b.attributes {
                    changes.push(Attributes);
                }
                if a.links != b.links {
                    changes.push(Links);
                }
                if a.content != b.content {
                    changes.push(Content);
                }
            }
            (None, Some(_)) => changes.push(Added),
            (Some(_), None) => changes.push(Removed),
            (None, None) => unreachable!(),
        }
    }
    changes
}

fn snapshot(root: &Path) -> io::Result<Snapshot> {
    let mut entries = Snapshot::new();
    capture(root, Path::new(""), &mut entries)?;
    Ok(entries)
}

fn capture(root: &Path, relative: &Path, entries: &mut Snapshot) -> io::Result<()> {
    let path = if relative.as_os_str().is_empty() {
        root.to_owned()
    } else {
        root.join(relative)
    };
    // Hold parent handles without delete sharing until all children have been read.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(&path)?;
    let mut object = read_security(&file)?;
    if !object.reparse {
        if object.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            for entry in fs::read_dir(&path)? {
                capture(root, &relative.join(entry?.file_name()), entries)?;
            }
        } else {
            let mut bytes = Vec::new();
            (&mut file).take(65537).read_to_end(&mut bytes)?;
            if bytes.len() > 65536 {
                return Err(io::Error::other("unexpected large fixture"));
            }
            object.content = Some(bytes);
        }
    }
    entries.insert(relative.to_owned(), object);
    Ok(())
}

fn read_security(file: &File) -> io::Result<Object> {
    let mut id = FILE_ID_INFO::default();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut label = ptr::null_mut();
    let mut owner = ptr::null_mut();
    let mut group = ptr::null_mut();
    let mut dacl = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: The file stays open and all out parameters point to live local storage.
    unsafe {
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        let status = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | GROUP_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | LABEL_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut dacl,
            &mut label,
            &mut descriptor,
        );
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
    }
    struct Guard(*mut std::ffi::c_void);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: GetSecurityInfo transferred this single allocation to the guard.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
    let _guard = Guard(descriptor);
    let mut control = 0;
    let mut revision = 0;
    // SAFETY: Windows returned a valid descriptor. All SIDs and ACEs are copied
    // while the descriptor is live, including opaque ACE types in their original order.
    unsafe {
        if GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) == 0 {
            return Err(io::Error::last_os_error());
        }
        let copy_entries = |acl: *mut ACL| -> io::Result<Vec<Vec<u8>>> {
            let mut aces = Vec::new();
            if acl.is_null() {
                return Ok(aces);
            }
            for index in 0..(*acl).AceCount {
                let mut entry = ptr::null_mut();
                if GetAce(acl, index.into(), &mut entry) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let len = (*entry.cast::<ACE_HEADER>()).AceSize;
                aces.push(slice::from_raw_parts(entry.cast::<u8>(), len.into()).to_vec());
            }
            Ok(aces)
        };
        let copy_sid = |sid: PSID| {
            if sid.is_null() {
                Vec::new()
            } else {
                slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize).to_vec()
            }
        };
        Ok(Object {
            identity: (id.VolumeSerialNumber, id.FileId.Identifier),
            owner: copy_sid(owner),
            group: copy_sid(group),
            control,
            null_dacl: dacl.is_null(),
            aces: copy_entries(dacl)?,
            integrity: copy_entries(label)?,
            links: info.nNumberOfLinks,
            attributes: info.dwFileAttributes & !FILE_ATTRIBUTE_REPARSE_POINT,
            reparse: info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            content: None,
        })
    }
}

#[test]
fn workspace_detects_junction_without_following_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let sentinel = outside.path().join("sentinel");
    fs::write(&sentinel, b"untouched")?;
    let link = root.path().join("junction");
    let result = super::fixture_powershell()
        .env("TEST_LINK",&link)
        .env("TEST_DEST",outside.path())
        .args(["-NoProfile","-NonInteractive","-Command",
            "$ErrorActionPreference='Stop'; New-Item -Type Junction -Path $env:TEST_LINK -Target $env:TEST_DEST | Out-Null"])
        .output()?;
    assert!(result.status.success(), "junction fixture failed");
    let observed = snapshot(root.path())?;
    assert!(observed[Path::new("junction")].reparse);
    assert_eq!(observed.len(), 2);
    fs::remove_dir(&link)?;
    assert!(
        fs::read(sentinel)? == b"untouched",
        "external sentinel changed"
    );
    Ok(())
}

#[test]
fn workspace_detects_external_hard_link() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let item = root.path().join("item");
    fs::write(&item, b"same bytes")?;
    let before = snapshot(root.path())?;
    let alias = other.path().join("alias");
    fs::hard_link(&item, &alias)?;
    let linked = snapshot(root.path())?;
    fs::remove_file(alias)?;
    assert_eq!(compare(&before, &linked), [Difference::Links]);
    assert!(compare(&before, &snapshot(root.path())?).is_empty());
    Ok(())
}

#[test]
fn workspace_detects_readonly_attribute() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let item = root.path().join("item");
    fs::write(&item, b"same bytes")?;
    let before = snapshot(root.path())?;
    let original = fs::metadata(&item)?.permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&item, readonly)?;
    let changed = snapshot(root.path());
    let metadata = fs::metadata(&item);
    fs::set_permissions(&item, original)?;
    let changed = changed?;
    assert_eq!(
        changed[Path::new("item")].attributes,
        metadata?.file_attributes()
    );
    assert_eq!(compare(&before, &changed), [Difference::Attributes]);
    assert!(compare(&before, &snapshot(root.path())?).is_empty());
    Ok(())
}

#[test]
fn workspace_detects_integrity_label() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let item = root.path().join("private-copy");
    fs::write(&item, b"same bytes")?;
    let set_label = |level: &str| -> io::Result<Snapshot> {
        let status = super::fixture_powershell()
            .env("TEST_COPY", &item)
            .env("TEST_LEVEL", level)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                r#"
                $ErrorActionPreference = 'Stop'
                $tool = Join-Path ([Environment]::SystemDirectory) 'icacls.exe'
                & $tool $env:TEST_COPY /setintegritylevel $env:TEST_LEVEL
                exit $LASTEXITCODE
                "#,
            ])
            .output()?;
        assert!(status.status.success(), "failed to label private fixture");
        snapshot(root.path())
    };
    let before = set_label("M")?;
    let changed = set_label("L")?;
    assert_eq!(compare(&before, &changed), [Difference::Integrity]);
    Ok(())
}

#[test]
fn workspace_detects_flag_only_change() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let before = snapshot(root.path())?;
    let mut flag_only = before.clone();
    flag_only.get_mut(Path::new("")).unwrap().control ^= 0x0400;
    assert!(!compare(&before, &flag_only).is_empty());
    assert!(compare(&before, &snapshot(root.path())?).is_empty());
    Ok(())
}

#[test]
fn workspace_reads_dacl_protection_from_disk() -> io::Result<()> {
    use windows_sys::Win32::Security::SE_DACL_PROTECTED;

    let root = tempfile::tempdir()?;
    let child = Path::new("private-copy");
    fs::create_dir(root.path().join(child))?;
    let before = snapshot(root.path())?;
    assert_eq!(before[child].control & SE_DACL_PROTECTED, 0);
    let result = super::fixture_powershell()
        .env("TEST_COPY", root.path().join(child))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
            $ErrorActionPreference = 'Stop'
            $acl = Get-Acl -LiteralPath $env:TEST_COPY
            $acl.SetAccessRuleProtection($true, $true)
            Set-Acl -LiteralPath $env:TEST_COPY -AclObject $acl
            "#,
        ])
        .output()?;
    assert!(result.status.success(), "failed to protect private DACL");
    let after = snapshot(root.path())?;
    assert_ne!(after[child].control & SE_DACL_PROTECTED, 0);
    assert!(compare(&before, &after).contains(&Difference::Control));
    Ok(())
}

#[test]
fn workspace_detects_inherited_deny() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join(".git"))?;
    std::fs::write(root.path().join(".git/own"), b"known")?;
    let before = snapshot(root.path())?;
    // Use the anonymous logon SID so the fixture owner retains full access.
    let result = super::fixture_powershell()
        .env("TEST_META", root.path().join(".git"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
            $ErrorActionPreference = 'Stop'
            $acl = Get-Acl -LiteralPath $env:TEST_META
            $sid = [Security.Principal.SecurityIdentifier]::new('S-1-5-7')
            $rule = [Security.AccessControl.FileSystemAccessRule]::new(
                $sid, 'WriteData', 'ObjectInherit', 'InheritOnly', 'Deny')
            $acl.AddAccessRule($rule)
            Set-Acl -LiteralPath $env:TEST_META -AclObject $acl
        "#,
        ])
        .output()?;
    assert!(result.status.success(), "inherited deny fixture failed");
    let after = snapshot(root.path())?;
    let child = Path::new(".git/own");
    let deny = after[child]
        .aces
        .iter()
        .find(|ace| {
            ace.len() == 20
                && ace[0] == 1
                && ace[1] & 0x10 != 0
                && ace[4] & 2 != 0
                && ace[8..] == [1, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0]
        })
        .expect("missing inherited deny on child");
    assert!(!before[child].aces.contains(deny));
    let mut child_deny = before.clone();
    child_deny.get_mut(child).unwrap().aces.push(deny.clone());
    assert_eq!(compare(&before, &child_deny), [Difference::Entries]);
    Ok(())
}
