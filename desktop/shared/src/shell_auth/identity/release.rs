use std::io::{Cursor, Read};
use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use ring::{digest, signature};
use serde::Deserialize;

use super::{IdentityError, PeerRole};

#[cfg(test)]
mod tests;

const APP_CONFIG: &[u8] = include_bytes!("../../../../nsh-shell/nsh.json");
const MAX_MANIFEST: usize = 64 * 1024;
const MAX_ARCHIVE: usize = 1024 * 1024 * 1024;
const MAX_MEMBER: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
struct App {
    id: String,
    name: String,
    version: String,
    updater: Updater,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Updater {
    public_key: String,
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    version: String,
    platforms: Platforms,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Platforms {
    #[serde(rename = "macos-aarch64")]
    macos: Asset,
    #[serde(rename = "linux-x86_64")]
    linux: Asset,
    #[serde(rename = "windows-x86_64")]
    windows: Asset,
}

#[derive(Deserialize)]
struct Asset {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Mac,
    Linux,
    Windows,
}

impl Platform {
    fn current() -> Result<Self, IdentityError> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => Ok(Self::Mac),
            ("linux", "x86_64") => Ok(Self::Linux),
            ("windows", "x86_64") => Ok(Self::Windows),
            _ => Err(IdentityError::PlatformUnavailable),
        }
    }

    fn asset_suffix(self) -> &'static str {
        match self {
            Self::Mac => "macos-aarch64.tar.gz",
            Self::Linux => "linux-x86_64.tar.gz",
            Self::Windows => "windows-x86_64.zip",
        }
    }

    fn asset_name(self, app: &App) -> String {
        format!("{}-{}-{}", app.name, app.version, self.asset_suffix())
    }

    fn members(self, version: &str) -> Vec<(PeerRole, String)> {
        let (executables, resources, suffix) = match self {
            Self::Mac => (
                "Aleph.app/Contents/MacOS",
                "Aleph.app/Contents/Resources",
                "",
            ),
            Self::Linux => ("Aleph", "Aleph", ""),
            Self::Windows => ("Aleph", "Aleph", ".exe"),
        };
        let provider = format!("{resources}/aleph-providers/computer-use/{version}");
        let mut members = vec![
            (
                PeerRole::Core,
                format!("{executables}/aleph-server{suffix}"),
            ),
            (PeerRole::Host, format!("{executables}/Aleph{suffix}")),
            (
                PeerRole::Provider,
                format!("{provider}/aleph-computer-use-provider{suffix}"),
            ),
            (
                PeerRole::Installer,
                format!("{executables}/aleph-install-helper{suffix}"),
            ),
            (
                PeerRole::Payload,
                if self == Self::Windows {
                    "Aleph/Git-64-bit.exe".into()
                } else {
                    format!("{executables}/aleph-release-info-package{suffix}")
                },
            ),
        ];
        if self == Self::Mac {
            members.push((PeerRole::Helper, format!("{provider}/AlephBridge")));
        }
        if self == Self::Linux {
            members.push((PeerRole::Helper, "Aleph/aleph-shell-identity".into()));
        }
        members
    }
}

/// Member identities extracted from the archive authenticated by the embedded updater key.
/// Construction has no path for caller-selected trust roots or precomputed member digests.
pub struct VerifiedRelease {
    archive: [u8; 32],
    members: Vec<Member>,
}

struct Member {
    role: PeerRole,
    path: String,
    digest: [u8; 32],
}

#[cfg(unix)]
fn installation_root(executable: &Path, member: &str) -> Result<&'static Path, IdentityError> {
    #[cfg(target_os = "macos")]
    let roots = super::platform::INSTALL_ROOTS;
    #[cfg(not(target_os = "macos"))]
    let roots = [super::platform::INSTALL_ROOT];
    roots
        .into_iter()
        .map(Path::new)
        .find(|root| root.join(member) == executable)
        .ok_or(IdentityError::InstallUntrusted)
}

impl VerifiedRelease {
    #[cfg(target_os = "macos")]
    pub fn from_macos_installation(role: PeerRole) -> Result<Self, IdentityError> {
        Self::from_unix_installation(role)
    }

    #[cfg(unix)]
    pub fn from_unix_installation(role: PeerRole) -> Result<Self, IdentityError> {
        Self::from_installation(role)
    }

    #[cfg(windows)]
    pub fn from_windows_installation(role: PeerRole) -> Result<Self, IdentityError> {
        Self::from_installation(role)
    }

    #[cfg(any(unix, windows))]
    fn from_installation(role: PeerRole) -> Result<Self, IdentityError> {
        let invalid = IdentityError::ReleaseUnverified;
        let app: App = serde_json::from_slice(APP_CONFIG).map_err(|_| invalid)?;
        let platform = Platform::current()?;
        let executable = std::env::current_exe().map_err(|_| invalid)?;
        let (_, member) = platform
            .members(&app.version)
            .into_iter()
            .find(|(member, _)| *member == role)
            .ok_or(invalid)?;
        #[cfg(unix)]
        let root = installation_root(&executable, &member)?;
        #[cfg(windows)]
        let root = super::windows::trust::program_files()?;
        #[cfg(windows)]
        if root.join(&member) != executable {
            return Err(IdentityError::InstallUntrusted);
        }
        #[cfg(windows)]
        let image = super::windows::trust::trusted_image(&executable)?;
        #[cfg(unix)]
        let image = super::unix::protected_image(&executable)?;
        // The signed archive sits beside the application. Placing it inside the
        // sealed bundle would change the bytes that the manifest authenticates.
        #[cfg(unix)]
        let evidence = root.join(".aleph-shell-release");
        #[cfg(windows)]
        let evidence = root.join("Aleph/.aleph-shell-release");
        let manifest = read_protected(&evidence.join("aleph-update.json"), MAX_MANIFEST)?;
        let signature = read_protected(&evidence.join("latest.json.sig"), 128)?;
        let archive = read_protected(&evidence.join(platform.asset_name(&app)), MAX_ARCHIVE)?;
        let release = Self::verify(&manifest, &signature, &archive)?;
        if release.check_member(role, &executable, image)? != root {
            return Err(IdentityError::InstallUntrusted);
        }
        Ok(release)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn untrusted_fixture() -> Self {
        Self {
            archive: [1; 32],
            members: Vec::new(),
        }
    }

    /// Accept the exact NSH update manifest, its Base64 detached signature, and local archive bytes.
    pub fn verify(
        manifest: &[u8],
        signature: &[u8],
        archive: &[u8],
    ) -> Result<Self, IdentityError> {
        let invalid = IdentityError::ReleaseUnverified;
        if manifest.len() > MAX_MANIFEST || signature.len() > 128 || archive.len() > MAX_ARCHIVE {
            return Err(invalid);
        }
        let app: App = serde_json::from_slice(APP_CONFIG).map_err(|_| invalid)?;
        verify_signature(&app.updater.public_key, manifest, signature)?;
        let platform = Platform::current()?;
        let manifest: Manifest = serde_json::from_slice(manifest).map_err(|_| invalid)?;
        if manifest.id != app.id || !app.accepts_version(&manifest.version) {
            return Err(invalid);
        }
        let asset = match platform {
            Platform::Mac => manifest.platforms.macos,
            Platform::Linux => manifest.platforms.linux,
            Platform::Windows => manifest.platforms.windows,
        };
        let archive_digest = sha256(archive);
        let digest_hex = archive_digest.map(|byte| format!("{byte:02x}")).concat();
        let name = platform.asset_name(&app);
        if asset.url != name || asset.size != archive.len() as u64 || asset.sha256 != digest_hex {
            return Err(invalid);
        }
        Ok(Self {
            archive: archive_digest,
            members: read_members(platform, &manifest.version, archive)?,
        })
    }

    pub(in crate::shell_auth) fn fixed_member(
        &self,
        role: PeerRole,
    ) -> Result<(std::path::PathBuf, [u8; 32]), IdentityError> {
        let invalid = IdentityError::ReleaseUnverified;
        let app: App = serde_json::from_slice(APP_CONFIG).map_err(|_| invalid)?;
        let exe = std::env::current_exe().map_err(|_| invalid)?;
        let (local, _) = Platform::current()?
            .members(&app.version)
            .into_iter()
            .find(|(kind, path)| {
                matches!(kind, PeerRole::Core | PeerRole::Installer) && exe.ends_with(path)
            })
            .ok_or(invalid)?;
        let root = self.check_member(local, &exe, protected_binary(&exe)?)?;
        let member = self
            .members
            .iter()
            .find(|m| m.role == role)
            .ok_or(invalid)?;
        let path = root.join(&member.path);
        self.check_member(role, &path, protected_binary(&path)?)?;
        Ok((path, member.digest))
    }

    pub fn archive_fingerprint(&self) -> [u8; 32] {
        self.archive
    }

    pub(super) fn check_member(
        &self,
        role: PeerRole,
        path: &Path,
        reader: impl Read,
    ) -> Result<std::path::PathBuf, IdentityError> {
        let member = self
            .members
            .iter()
            .find(|member| member.role == role)
            .ok_or(IdentityError::ReleaseUnverified)?;
        let suffix = Path::new(&member.path);
        if !path.ends_with(suffix) || hash_reader(reader)? != member.digest {
            return Err(IdentityError::ImageUnverified);
        }
        let mut root = path;
        for _ in suffix.components() {
            root = root.parent().ok_or(IdentityError::InstallUntrusted)?;
        }
        Ok(root.to_owned())
    }
}

#[cfg(any(unix, windows))]
pub(in crate::shell_auth) fn protected_binary(path: &Path) -> Result<std::fs::File, IdentityError> {
    #[cfg(unix)]
    return super::unix::protected_image(path);
    #[cfg(windows)]
    return super::windows::trust::trusted_image(path);
}

#[cfg(windows)]
pub(in crate::shell_auth) fn git_directory() -> Result<std::path::PathBuf, IdentityError> {
    Ok(super::windows::trust::program_files()?.join("Git"))
}

#[cfg(windows)]
pub(in crate::shell_auth) fn git_image() -> Result<std::fs::File, IdentityError> {
    super::windows::trust::git_image()
}

#[cfg(unix)]
pub(in crate::shell_auth) fn package_version() -> Option<String> {
    Some(serde_json::from_slice::<App>(APP_CONFIG).ok()?.version)
}

pub(in crate::shell_auth) fn read_protected(
    path: &Path,
    limit: usize,
) -> Result<Vec<u8>, IdentityError> {
    let invalid = IdentityError::ReleaseUnverified;
    #[cfg(unix)]
    let file = super::unix::protected_image(path)?;
    #[cfg(windows)]
    let file = super::windows::trust::protected_file(path)?;
    let size = file.metadata().map_err(|_| invalid)?.len();
    if size == 0 || size > limit as u64 {
        return Err(invalid);
    }
    let mut bytes = Vec::new();
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid)?;
    if bytes.len() as u64 != size {
        return Err(invalid);
    }
    Ok(bytes)
}

impl App {
    fn accepts_version(&self, version: &str) -> bool {
        version == self.version
            && version.split('.').count() == 3
            && version.split('.').all(|part| {
                !part.is_empty()
                    && part.len() <= 10
                    && part.bytes().all(|byte| byte.is_ascii_digit())
            })
    }
}

fn verify_signature(
    key: &str,
    manifest: &[u8],
    encoded_signature: &[u8],
) -> Result<(), IdentityError> {
    let invalid = IdentityError::ReleaseUnverified;
    let key = STANDARD.decode(key).map_err(|_| invalid)?;
    let encoded_signature = std::str::from_utf8(encoded_signature).map_err(|_| invalid)?;
    let signature = STANDARD
        .decode(encoded_signature.trim_ascii())
        .map_err(|_| invalid)?;
    let mut message = b"nsh-updater-manifest\0".to_vec();
    message.extend_from_slice(manifest);
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(&message, &signature)
        .map_err(|_| invalid)
}

fn read_members(
    platform: Platform,
    version: &str,
    archive: &[u8],
) -> Result<Vec<Member>, IdentityError> {
    let invalid = IdentityError::ReleaseUnverified;
    let expected = platform.members(version);
    let mut members = Vec::new();
    let mut record = |name: &str, regular: bool, size: u64, stream: &mut dyn Read| {
        let canonical = name.strip_suffix('/').unwrap_or(name);
        if canonical.contains(['\\', ':', '\0'])
            || canonical.split('/').any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || (platform == Platform::Windows && part.ends_with([' ', '.']))
            })
        {
            return Err(invalid);
        }
        if let Some((role, path)) = expected
            .iter()
            .find(|(_, path)| path.eq_ignore_ascii_case(canonical))
        {
            if name != path
                || !regular
                || size == 0
                || size > MAX_MEMBER
                || members.iter().any(|member: &Member| member.role == *role)
            {
                return Err(invalid);
            }
            members.push(Member {
                role: *role,
                path: path.clone(),
                digest: hash_reader(stream)?,
            });
        }
        Ok(())
    };
    if platform == Platform::Windows {
        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|_| invalid)?;
        zip.validate_header_consistency().map_err(|_| invalid)?;
        for index in 0..zip.len() {
            let mut file = zip.by_index(index).map_err(|_| invalid)?;
            let name = std::str::from_utf8(file.name_raw())
                .map_err(|_| invalid)?
                .to_owned();
            let regular = file.is_file()
                && !file.is_symlink()
                && file
                    .unix_mode()
                    .is_none_or(|mode| matches!(mode & 0o170_000, 0 | 0o100_000));
            record(&name, regular, file.size(), &mut file)?;
        }
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        for entry in tar.entries().map_err(|_| invalid)? {
            let mut entry = entry.map_err(|_| invalid)?;
            let path = entry.path_bytes();
            let name = std::str::from_utf8(&path).map_err(|_| invalid)?.to_owned();
            record(
                &name,
                entry.header().entry_type().is_file(),
                entry.size(),
                &mut entry,
            )?;
        }
    }
    if expected.iter().any(|(role, _)| {
        !matches!(role, PeerRole::Installer | PeerRole::Payload)
            && (platform != Platform::Linux || *role != PeerRole::Helper)
            && !members.iter().any(|member| member.role == *role)
    }) {
        return Err(invalid);
    }
    Ok(members)
}

pub(in crate::shell_auth) fn hash_reader(reader: impl Read) -> Result<[u8; 32], IdentityError> {
    let mut reader = reader.take(MAX_MEMBER + 1);
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut bytes = [0; 64 * 1024];
    loop {
        let len = reader
            .read(&mut bytes)
            .map_err(|_| IdentityError::ImageUnverified)?;
        if len == 0 {
            break;
        }
        hash.update(&bytes[..len]);
    }
    if reader.limit() == 0 {
        return Err(IdentityError::ImageUnverified);
    }
    Ok(hash.finish().as_ref().try_into().expect("SHA-256 length"))
}

pub(super) fn sha256(bytes: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, bytes)
        .as_ref()
        .try_into()
        .expect("SHA-256 length")
}
