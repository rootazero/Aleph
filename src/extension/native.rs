//! Prepared package identity for native plugin hosts.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::capability::SourceFormat;
use super::visibility::PluginInstanceKey;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeHostConfig {
    pub executable: PathBuf,
    pub entrypoint: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeHostsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi: Option<NativeHostConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsh: Option<NativeHostConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsh_model: Option<NativeDshModel>,
}

/// Operator-provided model settings for the dedicated DSH profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeDshModel {
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
}

impl NativeHostsConfig {
    pub(crate) fn is_empty(&self) -> bool {
        self.pi.is_none() && self.dsh.is_none() && self.dsh_model.is_none()
    }

    pub(crate) fn for_declaration(
        &self,
        declaration: &NativeDeclaration,
    ) -> Option<&NativeHostConfig> {
        match declaration {
            NativeDeclaration::Pi { .. } => self.pi.as_ref(),
            NativeDeclaration::Dsh { .. } => self.dsh.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NativeApproval {
    pub digest: String,
}

pub(crate) struct PreparedNativeLaunch {
    pub package: PreparedNativePackage,
    pub declaration: NativeDeclaration,
    pub host: PreparedNativeHost,
    pub dsh_model: Option<NativeDshModel>,
    pub approval: NativeApproval,
}

pub(crate) struct PreparedNativeHost {
    pub executable: PathBuf,
    pub entrypoint: PathBuf,
    pub entry_snapshot: PathBuf,
}

impl PreparedNativeHost {
    fn copy(config: NativeHostConfig, state: &Path, digest: &mut Sha256) -> anyhow::Result<Self> {
        let executable = state.join(if cfg!(windows) { "node.exe" } else { "node" });
        let entry_snapshot = state.join("host-entry.mjs");
        for (source, snapshot) in [
            (&config.executable, &executable),
            (&config.entrypoint, &entry_snapshot),
        ] {
            fs::copy(source, snapshot)?;
            let mut file = File::open(snapshot)?;
            let mut artifact = Sha256::new();
            copy_and_hash(&mut file, &mut io::sink(), &mut artifact)?;
            digest.update(artifact.finalize());
        }
        Ok(Self {
            executable,
            entrypoint: config.entrypoint,
            entry_snapshot,
        })
    }
}

impl PreparedNativeLaunch {
    pub(crate) fn prepare(
        instance: &PluginInstanceKey,
        source: &Path,
        hosts: &NativeHostsConfig,
    ) -> anyhow::Result<Self> {
        use super::manifest::adapter::AdapterRegistry;

        anyhow::ensure!(
            fs::symlink_metadata(source)?.is_dir(),
            "Native package root must be a real directory"
        );
        let source = fs::canonicalize(source)?;
        let registry = AdapterRegistry::defaults();
        let output = registry.parse_declarations(&source)?;
        anyhow::ensure!(
            output.plugin_id == instance.plugin_id,
            "Native package identity changed"
        );
        let declaration = output
            .native
            .ok_or_else(|| anyhow::anyhow!("Plugin has no native declaration"))?;
        let host = hosts
            .for_declaration(&declaration)
            .ok_or_else(|| anyhow::anyhow!("Native host is not configured by the operator"))?;
        let host = NativeHostConfig {
            executable: local_file(&host.executable)?,
            entrypoint: local_file(&host.entrypoint)?,
        };
        let dsh_model = match declaration {
            NativeDeclaration::Dsh { .. } => {
                let config = hosts.dsh_model.clone().ok_or_else(|| {
                    anyhow::anyhow!("The native DSH model is not configured by the operator")
                })?;
                let endpoint = url::Url::parse(&config.base_url)?;
                anyhow::ensure!(
                    matches!(endpoint.scheme(), "https" | "http")
                        && endpoint.username().is_empty()
                        && endpoint.password().is_none()
                        && endpoint.fragment().is_none()
                        && endpoint.query().is_none()
                        && !config.model.is_empty()
                        && !config.api_key_env.is_empty()
                        && config
                            .api_key_env
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                    "Invalid operator DSH model configuration"
                );
                Some(config)
            }
            NativeDeclaration::Pi { .. } => None,
        };
        let package =
            PreparedNativePackage::prepare(&source, &declaration).map_err(anyhow::Error::msg)?;
        let snapshot = registry.parse_declarations(package.root())?;
        anyhow::ensure!(
            snapshot.plugin_id == instance.plugin_id
                && snapshot.native.as_ref() == Some(&declaration),
            "Native declaration changed during preparation"
        );

        let mut digest = Sha256::new();
        digest.update(b"Aleph native approval v3\0");
        digest.update(env!("CARGO_PKG_VERSION").as_bytes());
        digest.update(include_bytes!("../gateway/native_plugin/resolve.mjs"));
        digest.update(serde_json::to_vec(&(
            instance.selector(),
            &source,
            &declaration,
            &host,
            package.digest(),
        ))?);
        if let Some(config) = &dsh_model {
            digest.update(include_bytes!(
                "../gateway/native_plugin/dsh_profile/guard.mjs"
            ));
            digest.update(serde_json::to_vec(config)?);
        }
        let host = PreparedNativeHost::copy(host, package.state_dir(), &mut digest)?;
        let approval = NativeApproval {
            digest: hex::encode(digest.finalize()),
        };
        Ok(Self {
            package,
            declaration,
            host,
            dsh_model,
            approval,
        })
    }
}

pub(crate) fn check_active_update(
    installed: &Path,
    previous: Option<&NativeDeclaration>,
    candidate: &Path,
    next: Option<&NativeDeclaration>,
) -> Result<(), String> {
    if let (Some(previous), Some(next)) = (previous, next) {
        if previous == next {
            let installed = PreparedNativePackage::prepare(installed, previous)?;
            let staged = PreparedNativePackage::prepare(candidate, next)?;
            if installed.digest() == staged.digest() {
                return Ok(());
            }
        }
    }
    Err("Disable the native plugin before updating its content".into())
}

fn local_file(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(path.is_absolute(), "Native host paths must be absolute");
    let path = fs::canonicalize(path)?;
    anyhow::ensure!(path.is_file(), "Native host paths must name regular files");
    Ok(path)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "host", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeDeclaration {
    Pi {
        entry: PathBuf,
        commands: Vec<String>,
    },
    Dsh {
        bundle: PathBuf,
        tools: Vec<String>,
    },
}

impl NativeDeclaration {
    pub(crate) fn from_package(
        package: &serde_json::Value,
        format: SourceFormat,
    ) -> anyhow::Result<Option<Self>> {
        let Some(value) = package.get("alephNative") else {
            return Ok(None);
        };
        let declaration: Self = serde_json::from_value(value.clone())?;
        anyhow::ensure!(
            matches!(
                (&declaration, format),
                (Self::Pi { .. }, SourceFormat::Pi)
                    | (Self::Dsh { .. }, SourceFormat::DeepSeekHarness)
            ),
            "alephNative host must match the package format"
        );
        declaration.validate().map_err(anyhow::Error::msg)?;
        Ok(Some(declaration))
    }

    pub(crate) fn entry(&self) -> &Path {
        match self {
            Self::Pi { entry, .. } => entry,
            Self::Dsh { bundle, .. } => bundle,
        }
    }

    pub(crate) fn names(&self) -> &[String] {
        match self {
            Self::Pi { commands, .. } => commands,
            Self::Dsh { tools, .. } => tools,
        }
    }

    pub(crate) fn validate(&self) -> Result<PathBuf, String> {
        let mut relative = PathBuf::new();
        for component in self.entry().components() {
            match component {
                Component::CurDir => {}
                Component::Normal(name) if portable_name(name).is_ok() && name != ".git" => {
                    relative.push(name);
                }
                _ => return Err("Native entry must be a contained package path".into()),
            }
        }
        if relative.as_os_str().is_empty() {
            return Err("Native entry is empty".into());
        }
        let names = self.names();
        let unique: BTreeSet<_> = names.iter().collect();
        if names.is_empty() || names.len() > 64 || names.len() != unique.len() {
            return Err("Native names must contain between 1 and 64 unique entries".into());
        }
        if names.iter().any(|name| {
            name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        }) {
            return Err("Native names must use letters, digits, '-', '_', '.' or ':'".into());
        }
        Ok(relative)
    }
}

/// An owned copy of the package. The launch must retain this value through stop.
pub(crate) struct PreparedNativePackage {
    state: TempDir,
    root: PathBuf,
    entry: PathBuf,
    digest: String,
}

impl PreparedNativePackage {
    pub(crate) fn prepare(source: &Path, declaration: &NativeDeclaration) -> Result<Self, String> {
        let entry = declaration.validate()?;
        let state = tempfile::Builder::new()
            .prefix("aleph-native-")
            .tempdir()
            .map_err(|error| format!("Create native state directory: {error}"))?;
        let root = state.path().join("package");
        fs::create_dir(&root)
            .map_err(|error| format!("Create native package directory: {error}"))?;
        let source_type = fs::symlink_metadata(source)
            .map_err(|error| format!("Inspect native package root: {error}"))?;
        if !source_type.is_dir() {
            return Err("Native package root must be a real directory".into());
        }
        let source_dir = Dir::open_ambient_dir(source, ambient_authority())
            .map_err(|error| format!("Open native package root: {error}"))?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt as _;
            use std::os::unix::fs::MetadataExt as _;

            let opened = source_dir
                .dir_metadata()
                .map_err(|error| format!("Inspect opened native package root: {error}"))?;
            if (source_type.dev(), source_type.ino()) != (opened.dev(), opened.ino()) {
                return Err("Native package root changed during preparation".into());
            }
        }
        let mut digest = Sha256::new();
        digest.update(b"Aleph native package v1\0");
        copy_package(&source_dir, &root, &mut digest, false)
            .map_err(|error| format!("Prepare native package: {error}"))?;
        let entry = root.join(entry);
        if !entry.is_file() {
            return Err("Native entry is missing or is not a regular file".into());
        }
        Ok(Self {
            state,
            root,
            entry,
            digest: hex::encode(digest.finalize()),
        })
    }

    pub(crate) fn state_dir(&self) -> &Path {
        self.state.path()
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn retain(self) -> PathBuf {
        self.state.keep()
    }

    pub(crate) fn entry(&self) -> &Path {
        &self.entry
    }

    pub(crate) fn digest(&self) -> &str {
        &self.digest
    }
}

fn portable_name(name: &std::ffi::OsStr) -> io::Result<&str> {
    name.to_str()
        .filter(|name| !name.contains('\\'))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Native path must use portable UTF-8 names",
            )
        })
}

pub(crate) fn copy_package(
    directory: &Dir,
    output: &Path,
    digest: &mut Sha256,
    sandbox: bool,
) -> io::Result<()> {
    let mut names = directory
        .entries()?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort_unstable();
    for name in names {
        if !sandbox && name == ".git" {
            continue;
        }
        let portable = portable_name(&name)?;
        let entry = directory.symlink_metadata(&name)?;
        digest.update((portable.len() as u64).to_be_bytes());
        digest.update(portable.as_bytes());
        let target = output.join(&name);
        if entry.is_dir() {
            digest.update(b"dir\0");
            let child = directory.open_dir(&name)?;
            fs::create_dir(&target)?;
            copy_package(&child, &target, digest, sandbox)?;
            digest.update(b"end\0");
        } else if entry.is_file() {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let input = directory.open_with(&name, &options)?;
            let opened = input.metadata()?;
            if !opened.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Native input changed type during preparation",
                ));
            }
            let mut file = File::create_new(&target)?;
            #[cfg(unix)]
            if sandbox {
                use cap_std::fs::MetadataExt;
                use std::os::unix::fs::PermissionsExt;
                if opened.nlink() != 1 || opened.mode() & 0o6000 != 0 {
                    return Err(io::Error::other("Unsafe sandbox package file"));
                }
                // Preserve only the owner execute bit, never privilege bits.
                let mode = 0o600 | (opened.mode() & 0o100);
                file.set_permissions(fs::Permissions::from_mode(mode))?;
                digest.update(mode.to_be_bytes());
            }
            let length = opened.len();
            digest.update(b"file\0");
            digest.update(length.to_be_bytes());
            let written =
                copy_and_hash(&mut input.take(length.saturating_add(1)), &mut file, digest)?;
            if written != length {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Native input changed size during preparation",
                ));
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Native package entry '{portable}' must be a regular file or real directory"
                ),
            ));
        }
    }
    Ok(())
}

fn copy_and_hash(
    input: &mut impl Read,
    output: &mut impl Write,
    digest: &mut Sha256,
) -> io::Result<u64> {
    let mut buffer = [0; 65536];
    let mut length = 0;
    loop {
        let bytes = input.read(&mut buffer)?;
        if bytes == 0 {
            return Ok(length);
        }
        let data = &buffer[..bytes];
        output.write_all(data)?;
        digest.update(data);
        length += bytes as u64;
    }
}

#[cfg(test)]
mod tests;
