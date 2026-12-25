use super::*;

#[cfg(target_os = "macos")]
#[test]
fn shell_auth_macos_requires_a_fixed_root_and_exact_role_path() {
    let member = "Aleph.app/Contents/MacOS/aleph-server";
    for (prefix, allowed) in [
        ("/Applications", true),
        ("/Library/Application Support/Aleph", true),
        ("/Library/Application Support/Aleph/other", false),
        ("/tmp", false),
    ] {
        let path = Path::new(prefix).join(member);
        assert_eq!(installation_root(&path, member).is_ok(), allowed);
        assert!(installation_root(&path, "Aleph.app/Contents/MacOS/Aleph").is_err());
    }
}

#[cfg(windows)]
#[test]
fn shell_auth_identity_rejects_uninstalled_windows_roles() {
    for role in [PeerRole::Core, PeerRole::Host, PeerRole::Provider] {
        assert!(matches!(
            VerifiedRelease::from_windows_installation(role),
            Err(IdentityError::InstallUntrusted)
        ));
    }
}

#[test]
fn shell_auth_identity_pins_the_packaged_version() {
    let app: App = serde_json::from_slice(APP_CONFIG).unwrap();
    assert!(app.accepts_version(&app.version));
    for other in ["0.0.1", "1.2.3", "999.999.999"] {
        if other != app.version {
            assert!(!app.accepts_version(other));
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn enrollment_rejects_same_process_on_both_ends_before_any_exchange() {
    use crate::shell_auth::enrollment::{
        serve_local_enrollment, BindingAction, EnrollmentChannel, EnrollmentPurpose,
        NativeEnrollmentIntent,
    };
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    // The kernel peer check must reject this endpoint before release members are used.
    let release = Arc::new(VerifiedRelease {
        archive: [1; 32],
        members: vec![],
    });
    let (core, mut other) = UnixStream::pair().unwrap();
    let closed = CancellationToken::new();
    let result = EnrollmentChannel::open_core(
        core,
        Arc::clone(&release),
        [2; 32],
        closed.clone(),
        Instant::now() + Duration::from_secs(2),
    );
    assert_eq!(result.err(), Some(IdentityError::EndpointUnverified));
    assert!(closed.is_cancelled());
    assert_eq!(other.read(&mut [0; 1]).unwrap(), 0);

    // Menu review must not renew the transport deadline on selection.
    let (host, mut other) = UnixStream::pair().unwrap();
    let expired = crate::shell_auth::enrollment::HostEnrollment::open(
        host,
        release.clone(),
        [2; 32],
        CancellationToken::new(),
        Instant::now(),
    );
    assert_eq!(expired.err(), Some(IdentityError::Retired));
    assert_eq!(other.read(&mut [0; 1]).unwrap(), 0);

    let (host, mut other) = UnixStream::pair().unwrap();
    let intent = NativeEnrollmentIntent::new(
        BindingAction::Enroll,
        "alice".into(),
        "bob".into(),
        EnrollmentPurpose::Install,
    )
    .unwrap();
    let result = serve_local_enrollment(
        host,
        release,
        [2; 32],
        CancellationToken::new(),
        std::num::NonZeroU64::MIN,
        intent,
        "fixture-credential",
    );
    assert_eq!(result, Err(IdentityError::EndpointUnverified));
    assert_eq!(other.read(&mut [0; 1]).unwrap(), 0);
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn shell_auth_installed_release_refuses_the_uninstalled_test_process() {
    for role in [PeerRole::Host, PeerRole::Core] {
        assert_eq!(
            VerifiedRelease::from_unix_installation(role).err(),
            Some(IdentityError::InstallUntrusted)
        );
    }
}

/// Exercise the production verifier on an official local release without launching it.
#[test]
#[ignore = "requires ALEPH_SHELL_RELEASE_DIR with the signed release for this build"]
fn shell_auth_official_archive_members() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("ALEPH_SHELL_RELEASE_DIR").expect("missing release directory"),
    );
    let read = |file: &str, limit: usize| {
        let path = dir.join(file);
        let meta = path.symlink_metadata().expect("missing release input");
        assert!(meta.is_file() && meta.len() <= limit as u64);
        let mut data = Vec::new();
        std::fs::File::open(path)
            .unwrap()
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(data.len() as u64, meta.len());
        data
    };
    let app: App = serde_json::from_slice(APP_CONFIG).unwrap();
    let platform = Platform::current().unwrap();
    let file = format!("{}-{}-{}", app.name, app.version, platform.asset_suffix());
    let release = VerifiedRelease::verify(
        &read("aleph-update.json", MAX_MANIFEST),
        &read("latest.json.sig", 128),
        &read(&file, MAX_ARCHIVE),
    )
    .expect("official archive verification failed");
    // Official releases must ship both optional install members.
    for (role, _) in platform.members(&app.version) {
        assert!(
            release.members.iter().any(|member| member.role == role),
            "archive lacks {role:?}"
        );
    }
}

#[test]
fn shell_auth_identity_zip_members_are_exact_and_unique() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let members = Platform::Windows.members("1.2.3");
    assert!(members
        .iter()
        .any(|(role, name)| *role == PeerRole::Payload && name == "Aleph/Git-64-bit.exe"));
    assert!(!members
        .iter()
        .any(|(_, name)| name.contains("release-info")));
    let archive = |extra: Option<&str>| {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (_, path) in &members {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(path.as_bytes()).unwrap();
        }
        if let Some(path) = extra {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"substitute").unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let archive_bytes = archive(None);
    let release = VerifiedRelease {
        archive: sha256(&archive_bytes),
        members: read_members(Platform::Windows, "1.2.3", &archive_bytes).unwrap(),
    };
    for (role, path) in &members {
        if matches!(role, PeerRole::Installer | PeerRole::Payload) {
            let installed = Path::new("installation").join(path);
            assert!(release
                .check_member(*role, &installed, path.as_bytes())
                .is_ok());
            assert_eq!(
                release.check_member(*role, &installed, &b"replacement"[..]),
                Err(IdentityError::ImageUnverified)
            );
        }
    }
    let (_, path) = &members[0];
    let installed = Path::new("installation").join(path);
    assert_eq!(
        release
            .check_member(PeerRole::Core, &installed, path.as_bytes())
            .unwrap(),
        Path::new("installation")
    );
    assert_eq!(
        release.check_member(PeerRole::Core, &installed, &b"replacement"[..]),
        Err(IdentityError::ImageUnverified)
    );
    assert_eq!(
        release.check_member(PeerRole::Host, &installed, path.as_bytes()),
        Err(IdentityError::ImageUnverified)
    );
    assert!(read_members(
        Platform::Windows,
        "1.2.3",
        &archive(Some("Aleph/ALEPH.exe"))
    )
    .is_err());
    assert!(read_members(
        Platform::Windows,
        "1.2.3",
        &archive(Some("Aleph/../escape"))
    )
    .is_err());
}

#[test]
fn shell_auth_identity_tar_rejects_aliased_members_and_missing_helper() {
    let members = Platform::Mac.members("1.2.3");
    let archive = |skip_helper: bool, alias_helper: bool| {
        let zip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(zip);
        for (role, path) in &members {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o755);
            if *role == PeerRole::Helper && alias_helper {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                tar.append_link(&mut header, path, "aleph-computer-use-provider")
                    .unwrap();
            } else if *role != PeerRole::Helper || !skip_helper {
                header.set_size(path.len() as u64);
                tar.append_data(&mut header, path, path.as_bytes()).unwrap();
            }
        }
        tar.into_inner().unwrap().finish().unwrap()
    };
    assert_eq!(
        read_members(Platform::Mac, "1.2.3", &archive(false, false))
            .unwrap()
            .len(),
        members.len()
    );
    assert!(read_members(Platform::Mac, "1.2.3", &archive(true, false)).is_err());
    assert!(read_members(Platform::Mac, "1.2.3", &archive(false, true)).is_err());
}

#[test]
fn shell_auth_identity_release_signature_binds_domain_and_every_byte() {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
    let public = STANDARD.encode(key.public_key().as_ref());
    let manifest = b"{\"id\":\"ai.aleph.desktop\"}";
    let signed = [b"nsh-updater-manifest\0".as_slice(), manifest].concat();
    let signature = STANDARD.encode(key.sign(&signed).as_ref());
    assert!(verify_signature(&public, manifest, signature.as_bytes()).is_ok());
    let mut modified = manifest.to_vec();
    modified.push(b' ');
    assert_eq!(
        verify_signature(&public, &modified, signature.as_bytes()),
        Err(IdentityError::ReleaseUnverified)
    );
    let wrong_domain = STANDARD.encode(key.sign(manifest).as_ref());
    assert_eq!(
        verify_signature(&public, manifest, wrong_domain.as_bytes()),
        Err(IdentityError::ReleaseUnverified)
    );
    assert!(VerifiedRelease::verify(manifest, signature.as_bytes(), b"test archive").is_err());
}

#[test]
fn shell_auth_identity_linux_release_without_broker_withholds_its_member_proof() {
    let archive = |broker: bool| {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        for (role, path) in Platform::Linux.members("1.2.3") {
            if role == PeerRole::Helper && !broker {
                continue;
            }
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o755);
            header.set_size(path.len() as u64);
            tar.append_data(&mut header, &path, path.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    };
    let path = Path::new("/opt/Aleph/aleph-shell-identity");
    for included in [false, true] {
        let bytes = archive(included);
        let release = VerifiedRelease {
            archive: sha256(&bytes),
            members: read_members(Platform::Linux, "1.2.3", &bytes).unwrap(),
        };
        assert_eq!(
            release.check_member(PeerRole::Helper, path, &b"Aleph/aleph-shell-identity"[..]),
            if included {
                Ok(Path::new("/opt").into())
            } else {
                Err(IdentityError::ReleaseUnverified)
            }
        );
    }
}
